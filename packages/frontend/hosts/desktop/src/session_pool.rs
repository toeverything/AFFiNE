//! The windows of the native desktop app and the one store that writes their workspaces.
//!
//! Each window has a shell with workspace sessions of its own. All sessions write through one
//! [`SqliteLocalStore`], so each workspace database has one writer. An update that a window
//! writes also goes to the shell of every other window that shows the same workspace, which
//! merges it into its copy of the document without writing it again. A workspace that one
//! window deleted takes no more reads or writes from the others. Closing one window saves its
//! changes and keeps the databases open for the other windows. The last window or a quit
//! closes them. The pool also holds the cloud of the process, which gives each window its
//! cloud accounts over one replica for each account workspace.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{Arc, Weak as WeakBytes},
};

use affine_client::{ClientResult, search::BlockSearchHit};
use affine_desktop::{
    DesktopShellView, DesktopWorkspace, LOCAL_REGISTRY_WORKSPACE_ID, LocalDocStore,
    LocalWorkspaces, StoredDocs, WorkspaceKind,
    cloud::{DesktopInstanceLock, WorkspaceLinkVisit},
    doc_store::WorkspaceArchivePort,
};
use anyhow::{Context as _, Result};
use futures::channel::oneshot;
use serde_json::Value;
use ui::{App, WeakEntity};

use crate::{
    backup_archive::DesktopWorkspaceArchive,
    cloud::NativeCloud,
    compat_electron_storage::{IMPORTED_NAME, Import},
    deep_link::WorkspaceTarget,
    launch::open_target,
    local_host::{Change, HostClock, SqliteLocalStore},
    search::{BlockSearchService, local_db},
};

const LOCK_FILE: &str = "affine-desktop.lock";

type StoredBlobs = BTreeMap<String, Arc<Vec<u8>>>;
type CachedBlobs = BTreeMap<(String, String), WeakBytes<Vec<u8>>>;

/// The open windows and the store of the local workspaces. It holds the data directory lock.
pub struct WorkspaceSessionPool {
    _lock: DesktopInstanceLock,
    pub(crate) store: Rc<SqliteLocalStore>,
    pub(crate) clock: HostClock,
    pub(crate) electron_dirs: RefCell<Vec<PathBuf>>,
    windows: RefCell<Vec<PoolWindow>>,
    outbox: RefCell<VecDeque<Shared>>,
    delivery_pending: Cell<bool>,
    registry_dirty: Cell<bool>,
    blobs: RefCell<CachedBlobs>,
    deleted_docs: RefCell<BTreeMap<String, BTreeSet<String>>>,
    next_window: Cell<u64>,
    wake: RefCell<Option<Box<dyn Fn()>>>,
    pending_archive_attach: Cell<bool>,
    pub(crate) in_flight_archives: RefCell<BTreeSet<String>>,
    pub(crate) archive_revision: Cell<u64>,
    pub(crate) archive_startup_recovery: Arc<tokio::sync::OnceCell<()>>,
    cloud: RefCell<Option<Rc<NativeCloud>>>,
    /// Block search of the local workspaces. The cloud has its own for the account replicas.
    pub(crate) search: BlockSearchService,
}

#[derive(Clone)]
struct PoolWindow {
    id: u64,
    shell: WeakEntity<DesktopShellView>,
    workspaces: Rc<LocalWorkspaces>,
    pending_link: Rc<RefCell<Option<(WorkspaceTarget, WorkspaceLinkVisit)>>>,
    store: Rc<WindowStore>,
    archive_attached: Cell<bool>,
}

/// A committed change for the other windows.
struct Shared {
    from: Option<u64>,
    workspace: String,
    change: Change,
}

#[derive(Default)]
struct DirtyWorkspace {
    docs: BTreeMap<String, bool>,
    blobs: BTreeMap<String, bool>,
}

impl WorkspaceSessionPool {
    /// Lock `data_dir` and open its store. Import starts after the first window mounts.
    pub fn open(data_dir: &Path, electron_dirs: &[PathBuf], clock: HostClock) -> Result<Rc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create {}", data_dir.display()))?;
        let lock = DesktopInstanceLock::try_acquire(&data_dir.join(LOCK_FILE))
            .with_context(|| format!("another AFFiNE process uses {}", data_dir.display()))?;
        let store = SqliteLocalStore::open(data_dir, clock.clone())?;
        let search = BlockSearchService::new(store.runtime_handle());
        Ok(Rc::new_cyclic(|pool: &Weak<Self>| {
            let pool = pool.clone();
            let mut store = store;
            store.on_change(Box::new(move |from, workspace, change| {
                if let Some(pool) = pool.upgrade() {
                    pool.publish(from, workspace, change);
                }
            }));
            Self {
                _lock: lock,
                store: Rc::new(store),
                clock,
                electron_dirs: RefCell::new(electron_dirs.to_vec()),
                windows: RefCell::default(),
                outbox: RefCell::default(),
                delivery_pending: Cell::default(),
                registry_dirty: Cell::default(),
                blobs: RefCell::default(),
                deleted_docs: RefCell::default(),
                next_window: Cell::new(1),
                wake: RefCell::default(),
                pending_archive_attach: Cell::default(),
                in_flight_archives: RefCell::default(),
                archive_revision: Cell::new(0),
                archive_startup_recovery: Arc::new(tokio::sync::OnceCell::new()),
                cloud: RefCell::default(),
                search,
            }
        }))
    }

    pub(crate) fn publish_import(self: &Rc<Self>, import: Import, cx: &mut App) -> Result<()> {
        self.attach_archive_ports(cx);
        if !import.publish(&self.store)? {
            return Ok(());
        }
        let now_ms = (self.clock)();
        let workspace = DesktopWorkspace {
            id: import.id.clone(),
            name: IMPORTED_NAME.to_owned(),
            kind: WorkspaceKind::Local,
        };
        let registered = self
            .store
            .registry(true)?
            .into_iter()
            .find(|entry| entry["id"] == workspace.id);
        let windows = self.windows.borrow().clone();
        for window in windows {
            if let Ok(Err(error)) = window.shell.update(cx, |shell, cx| {
                shell.append_local_workspace(
                    workspace.clone(),
                    &import.docs,
                    &import.blobs,
                    now_ms,
                    cx,
                )?;
                if let Some(mut entry) = registered.clone()
                    && let Some(shown) = shell
                        .state
                        .store
                        .workspaces
                        .iter()
                        .find(|shown| shown.id == workspace.id)
                {
                    // Record the name this window saw. Keep its baseline for other workspaces.
                    entry["name"] = Value::String(shown.name.clone());
                    window.store.remember_registry_entry(entry);
                }
                let mut pending = window.pending_link.borrow_mut();
                if pending
                    .as_ref()
                    .is_some_and(|(target, _)| target.workspace_id == workspace.id)
                    && let Some((target, visit)) = pending.take()
                    && shell.workspace_link_visit_is_current(&visit)
                {
                    open_target(shell, &target, cx);
                }
                anyhow::Ok(())
            }) {
                eprintln!(
                    "AFFiNE could not show workspace `{}`: {error:#}",
                    workspace.id
                );
            }
        }
        Ok(())
    }

    pub(crate) fn finish_electron_import_links(&self) {
        for window in self.windows.borrow().iter() {
            window.pending_link.borrow_mut().take();
        }
    }

    pub(crate) fn show_import_error(&self, cx: &mut App) {
        let targets: Vec<_> = self
            .windows
            .borrow()
            .iter()
            .map(|window| window.shell.clone())
            .collect();
        for shell in targets {
            let _ = shell.update(cx, |shell, cx| {
                shell.show_local_workspace_read_error(cx);
            });
        }
    }

    /// Call `wake` when a window wrote an update that [`Self::deliver`] must give to the
    /// other windows.
    pub fn set_wake(&self, wake: impl Fn() + 'static) {
        *self.wake.borrow_mut() = Some(Box::new(wake));
    }

    /// The number of open windows.
    pub fn window_count(&self) -> usize {
        self.windows.borrow().len()
    }

    /// The ID and the store of a new window.
    pub(crate) fn window_store(self: &Rc<Self>) -> (u64, Rc<WindowStore>) {
        let id = self.next_window.get();
        self.next_window.set(id + 1);
        let store = WindowStore {
            pool: Rc::downgrade(self),
            window: id,
            dirty: RefCell::default(),
            registry: RefCell::new(self.store.registry(true).unwrap_or_default()),
        };
        (id, Rc::new(store))
    }

    /// Host archive port backed by `<data_dir>/deleted-workspaces` and this session pool.
    pub fn archive_port(self: &Rc<Self>) -> Rc<dyn WorkspaceArchivePort> {
        DesktopWorkspaceArchive::new(Rc::downgrade(self))
    }

    pub(crate) fn attach_archive_ports(self: &Rc<Self>, cx: &mut App) {
        if !self.pending_archive_attach.replace(false) {
            return;
        }
        let windows = self.windows.borrow().clone();
        for window in windows {
            if window.archive_attached.get() {
                continue;
            }
            let port = self.archive_port();
            let attached = window
                .shell
                .update(cx, |shell, cx| {
                    shell.state.store.set_archive_port(port);
                    cx.notify();
                })
                .is_ok();
            if attached {
                window.archive_attached.set(true);
            } else {
                self.pending_archive_attach.set(true);
            }
        }
    }

    pub(crate) fn notify_registry_changed(&self) {
        self.publish(None, LOCAL_REGISTRY_WORKSPACE_ID, Change::Registry);
    }

    pub(crate) fn bump_archive_revision(&self) {
        self.archive_revision
            .set(self.archive_revision.get().wrapping_add(1));
    }

    pub(crate) fn remember_registry_baseline(&self, id: &str, name: &str) {
        let entry = self
            .store
            .registry(true)
            .ok()
            .and_then(|entries| entries.into_iter().find(|item| item["id"] == id))
            .unwrap_or_else(|| serde_json::json!({ "id": id, "name": name, "cloud": false }));
        for window in &*self.windows.borrow() {
            window.store.remember_registry_entry(entry.clone());
        }
    }

    pub(crate) fn add_window(
        &self,
        id: u64,
        shell: WeakEntity<DesktopShellView>,
        workspaces: Rc<LocalWorkspaces>,
        pending_link: Option<(WorkspaceTarget, WorkspaceLinkVisit)>,
        store: Rc<WindowStore>,
    ) {
        self.windows.borrow_mut().push(PoolWindow {
            id,
            shell,
            workspaces,
            pending_link: Rc::new(RefCell::new(pending_link)),
            store,
            archive_attached: Cell::new(false),
        });
        self.pending_archive_attach.set(true);
        if let Some(wake) = &*self.wake.borrow() {
            wake();
        }
    }

    /// Write the changes of every window and move them into the database files, the edits of
    /// the cloud replicas too. A quit asks before it drops a change that either write failed
    /// to keep.
    pub fn save(&self) -> Result<()> {
        for workspaces in self.all_workspaces() {
            workspaces.save();
        }
        let cloud = self.cloud().map(|cloud| cloud.save());
        self.store.flush()?;
        if let Some(saved) = cloud {
            saved?;
        }
        Ok(())
    }

    /// Write the changes of window `id` and move them into the database files. The other
    /// windows keep their databases open.
    pub fn save_window(&self, id: u64) -> Result<()> {
        if let Some(workspaces) = self.workspaces_of(id) {
            workspaces.save();
        }
        self.store.flush()
    }

    /// Forget window `id` after its last save.
    pub fn remove_window(&self, id: u64) {
        self.windows.borrow_mut().retain(|window| window.id != id);
        self.release_block_search(id);
    }

    /// Search the blocks of the workspace that a shell shows as `workspace`: a local workspace
    /// by its ID, a cloud workspace by its shell ID. `None` for a workspace without a database.
    pub(crate) fn search_blocks(
        &self,
        workspace: &str,
        window: u64,
        query: String,
    ) -> Option<oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>>> {
        if self.store.allows(workspace) {
            let db = local_db(self.store.data_dir(), workspace)?;
            return Some(self.search.search(&db, workspace, window, query));
        }
        self.cloud()?.search_blocks(workspace, window, query)
    }

    /// Window `window` left the workspace that it searched.
    pub(crate) fn release_block_search(&self, window: u64) {
        self.search.release_window(window);
        if let Some(cloud) = self.cloud() {
            cloud.release_block_search(window);
        }
    }

    /// Give every window that mounts from now on the cloud accounts of `cloud`.
    pub fn set_cloud(&self, cloud: NativeCloud) {
        self.cloud.replace(Some(Rc::new(cloud)));
    }

    pub(crate) fn cloud(&self) -> Option<Rc<NativeCloud>> {
        self.cloud.borrow().clone()
    }

    /// Write the changes of every window and close the databases, the cloud replicas too.
    pub fn close(&self) -> Result<()> {
        for workspaces in self.all_workspaces() {
            workspaces.save();
        }
        self.search.shut_down();
        let cloud = self.cloud().map(|cloud| cloud.close());
        self.store.close()?;
        if let Some(closed) = cloud {
            closed?;
        }
        Ok(())
    }

    fn publish(&self, from: Option<u64>, workspace: &str, change: Change) {
        if let Change::DeletedDoc(id) = &change {
            self.deleted_docs
                .borrow_mut()
                .entry(workspace.to_owned())
                .or_default()
                .insert(id.clone());
        }
        self.outbox.borrow_mut().push_back(Shared {
            from,
            workspace: workspace.into(),
            change,
        });
        if let Some(wake) = &*self.wake.borrow() {
            wake();
        }
    }

    fn drain_outbox(&self) {
        let changes = self.outbox.take();
        if changes.is_empty() {
            return;
        }
        self.delivery_pending.set(true);
        let windows = self.windows.borrow();
        for Shared {
            from,
            workspace,
            change,
        } in changes
        {
            if matches!(change, Change::Registry) {
                self.registry_dirty.set(true);
                continue;
            }
            if self.store.is_deleted(&workspace) || self.store.is_quarantined(&workspace) {
                continue;
            }
            if let Change::Blob(id) | Change::DeletedBlob(id) = &change {
                self.blobs
                    .borrow_mut()
                    .remove(&(workspace.clone(), id.clone()));
            }
            if matches!(&change, Change::Doc(id) if id == &workspace) {
                self.registry_dirty.set(true);
            }
            for window in windows.iter().filter(|window| from != Some(window.id)) {
                let mut dirty = window.store.dirty.borrow_mut();
                let dirty = dirty.entry(workspace.clone()).or_default();
                match &change {
                    Change::Doc(id) => {
                        dirty.docs.insert(id.clone(), false);
                    }
                    Change::DeletedDoc(id) => {
                        dirty.docs.insert(id.clone(), true);
                    }
                    Change::Blob(id) => {
                        dirty.blobs.insert(id.clone(), false);
                    }
                    Change::DeletedBlob(id) => {
                        dirty.blobs.insert(id.clone(), true);
                    }
                    Change::Registry => {}
                }
            }
        }
    }

    /// Refresh the registry and active workspaces after a committed change.
    pub fn deliver(self: &Rc<Self>, cx: &mut App) {
        self.attach_archive_ports(cx);
        self.drain_outbox();
        if !self.delivery_pending.replace(false) {
            return;
        }
        let windows = self.windows.borrow().clone();
        let registry = self
            .registry_dirty
            .replace(false)
            .then(|| self.store.registry(false).ok())
            .flatten();
        let mut new_workspaces = BTreeMap::new();
        for window in &*windows {
            let _ = window.shell.update(cx, |shell, cx| {
                if let Some(entries) = &registry {
                    self.sync_registry(shell, entries, &mut new_workspaces, cx);
                    *window.store.registry.borrow_mut() = entries.clone();
                    window
                        .store
                        .dirty
                        .borrow_mut()
                        .retain(|id, _| !self.store.is_deleted(id));
                    cx.notify();
                }
                shell.refresh_stored_workspace(cx);
            });
        }
    }

    fn sync_registry(
        &self,
        shell: &mut DesktopShellView,
        entries: &[Value],
        new_workspaces: &mut BTreeMap<String, affine_desktop::StoredDocs>,
        cx: &mut ui::Context<DesktopShellView>,
    ) {
        for entry in entries {
            let (Some(id), Some(name)) = (entry["id"].as_str(), entry["name"].as_str()) else {
                continue;
            };
            if self.store.is_deleted(id) || self.store.is_quarantined(id) {
                continue;
            }
            if shell.rename_stored_workspace(id, name, cx) {
                continue;
            }
            if !self.store.allows(id) {
                continue;
            }
            let docs = new_workspaces
                .entry(id.to_owned())
                .or_insert_with(|| self.store.read_workspace(id).unwrap_or_default());
            if !docs.contains_key(id) {
                continue;
            }
            let blobs = self.store.load_blobs(id);
            let workspace = DesktopWorkspace {
                id: id.into(),
                name: name.into(),
                kind: WorkspaceKind::Local,
            };
            if let Err(error) =
                shell.append_local_workspace(workspace, docs, &blobs, (self.clock)(), cx)
            {
                eprintln!("AFFiNE could not show workspace `{id}`: {error:#}");
            }
        }
        let deleted: Vec<_> = shell
            .state
            .store
            .workspaces
            .iter()
            .filter(|workspace| self.store.is_deleted(&workspace.id))
            .map(|workspace| workspace.id.clone())
            .collect();
        for id in deleted {
            shell.revoke_stored_workspace(&id, cx);
        }
    }

    /// The number of committed changes that wait for distribution.
    pub fn undelivered(&self) -> usize {
        self.outbox.borrow().len()
    }

    pub(crate) fn all_workspaces(&self) -> Vec<Rc<LocalWorkspaces>> {
        let windows = self.windows.borrow();
        windows
            .iter()
            .map(|window| window.workspaces.clone())
            .collect()
    }

    fn workspaces_of(&self, id: u64) -> Option<Rc<LocalWorkspaces>> {
        let windows = self.windows.borrow();
        windows
            .iter()
            .find(|window| window.id == id)
            .map(|window| window.workspaces.clone())
    }
}

/// The [`LocalDocStore`] of one window: the shared store, and the updates for the others.
pub(crate) struct WindowStore {
    pool: Weak<WorkspaceSessionPool>,
    window: u64,
    dirty: RefCell<BTreeMap<String, DirtyWorkspace>>,
    registry: RefCell<Vec<Value>>,
}

impl WindowStore {
    fn remember_registry_entry(&self, entry: Value) {
        let mut baseline = self.registry.borrow_mut();
        baseline.retain(|saved| saved["id"] != entry["id"]);
        baseline.push(entry);
    }

    /// Run `act` on the pool unless the app closed it or the user deleted `workspace`.
    fn live<R: Default>(&self, workspace: &str, act: impl FnOnce(&WorkspaceSessionPool) -> R) -> R {
        match self.pool.upgrade() {
            Some(pool) if !pool.store.is_deleted(workspace) => act(&pool),
            _ => R::default(),
        }
    }
}

impl LocalDocStore for WindowStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        self.live(workspace_id, |pool| {
            if workspace_id == LOCAL_REGISTRY_WORKSPACE_ID {
                if let Ok(incoming) = serde_json::from_slice::<Vec<Value>>(&update) {
                    let previous = self.registry.replace(incoming.clone());
                    if let Ok(mut current) = pool.store.registry(true) {
                        let mut changed = false;
                        for entry in incoming {
                            let Some(id) = entry["id"].as_str() else {
                                continue;
                            };
                            if pool.store.is_deleted(id)
                                || pool.store.is_quarantined(id)
                                || previous.contains(&entry)
                            {
                                continue;
                            }
                            if let Some(existing) = current.iter_mut().find(|item| item["id"] == id)
                            {
                                if *existing != entry {
                                    *existing = entry;
                                    changed = true;
                                }
                            } else {
                                current.push(entry);
                                changed = true;
                            }
                        }
                        if changed && let Ok(update) = serde_json::to_vec(&current) {
                            pool.store.push_update(workspace_id, doc_id, update);
                        }
                    }
                }
                return;
            }
            if !pool
                .deleted_docs
                .borrow()
                .get(workspace_id)
                .is_some_and(|docs| docs.contains(doc_id))
            {
                pool.store
                    .write_doc(Some(self.window), workspace_id, doc_id, Some(update));
            }
        });
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        self.live(workspace_id, |pool| {
            pool.store
                .write_doc(Some(self.window), workspace_id, doc_id, None)
        });
    }

    fn has_stored_workspace(&self, workspace: &str) -> bool {
        self.live(workspace, |pool| {
            pool.store.allows(workspace) && !pool.store.is_quarantined(workspace)
        })
    }

    fn load_stored_workspace(
        &self,
        workspace: &str,
    ) -> Option<(String, StoredDocs, StoredBlobs, i64)> {
        self.live(workspace, |pool| {
            pool.drain_outbox();
            let entry = pool.store.registered_workspace_entry(workspace)?;
            let name = entry["name"].as_str()?.to_owned();
            let docs = pool.store.read_workspace(workspace).ok()?;
            if !docs.contains_key(workspace) {
                return None;
            }
            let blobs = pool.store.blobs(workspace);
            self.dirty.borrow_mut().remove(workspace);
            self.remember_registry_entry(entry);
            Some((name, docs, blobs, (pool.clock)()))
        })
    }

    fn take_stored_changes(
        &self,
        workspace: &str,
        docs: &mut BTreeMap<String, Option<Vec<u8>>>,
        blobs: &mut BTreeMap<String, Option<Arc<Vec<u8>>>>,
    ) {
        self.live(workspace, |pool| {
            pool.drain_outbox();
            let Some(mut dirty) = self.dirty.borrow_mut().remove(workspace) else {
                return;
            };
            dirty.docs.retain(|id, deleted| {
                if *deleted {
                    docs.insert(id.clone(), None);
                    return false;
                }
                match pool.store.read_doc(workspace, id) {
                    Ok(Some(update)) => {
                        docs.insert(id.clone(), Some(update));
                        false
                    }
                    Ok(None) => false,
                    Err(error) => {
                        eprintln!("AFFiNE could not read document `{id}`: {error:#}");
                        true
                    }
                }
            });
            dirty.blobs.retain(|id, deleted| {
                if *deleted {
                    blobs.insert(id.clone(), None);
                    return false;
                }
                let key = (workspace.to_owned(), id.clone());
                let cached = pool.blobs.borrow().get(&key).and_then(WeakBytes::upgrade);
                match cached.map_or_else(
                    || pool.store.read_blob(workspace, id),
                    |bytes| Ok(Some(bytes)),
                ) {
                    Ok(Some(bytes)) => {
                        pool.blobs.borrow_mut().insert(key, Arc::downgrade(&bytes));
                        blobs.insert(id.clone(), Some(bytes));
                        false
                    }
                    Ok(None) => false,
                    Err(error) => {
                        eprintln!("AFFiNE could not read blob `{id}`: {error:#}");
                        true
                    }
                }
            });
            if !dirty.docs.is_empty() || !dirty.blobs.is_empty() {
                self.dirty.borrow_mut().insert(workspace.to_owned(), dirty);
            }
        });
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        self.live(workspace_id, |pool| {
            pool.store.set_route(workspace_id, doc_id)
        });
    }

    fn load_blobs(&self, workspace_id: &str) -> BTreeMap<String, Arc<Vec<u8>>> {
        self.live(workspace_id, |pool| pool.store.blobs(workspace_id))
    }

    /// A deleted workspace takes the blob as written, so the shell does not wait for it.
    fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> Result<()> {
        self.live(workspace_id, |pool| {
            Some(
                pool.store
                    .write_blob(workspace_id, blob_id, bytes)
                    .map(|()| {
                        pool.publish(
                            Some(self.window),
                            workspace_id,
                            Change::Blob(blob_id.to_owned()),
                        );
                    }),
            )
        })
        .unwrap_or(Ok(()))
    }

    fn list_blob_metadata(&self, workspace_id: &str) -> Result<Vec<(String, u64)>> {
        self.live(workspace_id, |pool| {
            Some(pool.store.blobs_meta(workspace_id))
        })
        .unwrap_or_else(|| Ok(Vec::new()))
    }

    fn delete_blob(&self, workspace_id: &str, blob_id: &str) -> Result<()> {
        self.live(workspace_id, |pool| {
            Some(pool.store.delete_blob(workspace_id, blob_id).map(|()| {
                let change = Change::DeletedBlob(blob_id.to_owned());
                pool.publish(Some(self.window), workspace_id, change);
            }))
        })
        .unwrap_or_else(|| Err(anyhow::anyhow!("The workspace is deleted")))
    }

    fn set_tabs(&self, workspace_id: &str, tabs: &str) {
        self.live(workspace_id, |pool| pool.store.set_tabs(workspace_id, tabs));
    }

    fn tabs(&self, workspace_id: &str) -> Option<String> {
        self.live(workspace_id, |pool| pool.store.tabs(workspace_id))
    }

    fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
        self.live(workspace_id, |pool| {
            pool.store.set_explorer_prefs(workspace_id, prefs);
        });
    }

    fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
        self.live(workspace_id, |pool| pool.store.explorer_prefs(workspace_id))
    }

    fn clear_workspace_blobs(&self, workspace_id: &str) {
        self.live(workspace_id, |pool| {
            if pool.store.is_quarantined(workspace_id) {
                return;
            }
            if let Some(db) = local_db(pool.store.data_dir(), workspace_id) {
                pool.search.discard(&db);
            }
            pool.store.clear_workspace_blobs(workspace_id);
            pool.blobs
                .borrow_mut()
                .retain(|(workspace, _), _| workspace != workspace_id);
            pool.deleted_docs.borrow_mut().remove(workspace_id);
            pool.publish(None, LOCAL_REGISTRY_WORKSPACE_ID, Change::Registry);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const NOW_MS: i64 = 1_764_400_000_000;

    fn page(id: &str) -> Vec<u8> {
        blocksuite_playground_doc::session::PageDocSession::new(id, 7)
            .and_then(|doc| doc.encode_update_v1())
            .unwrap()
    }

    #[test]
    fn windows_receive_workspace_names_and_shared_blobs_and_leave_deleted_workspaces() {
        use affine_store::workspace_db::{LOCAL_USER_ID, WorkspaceDb};
        use ui::{AppContext as _, Application, HeadlessPlatform};
        use ui_tokens::ThemeMode;

        let dir = std::env::temp_dir().join(format!("affine-pool-registry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pool = WorkspaceSessionPool::open(&dir, &[], Rc::new(|| NOW_MS)).unwrap();
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let mount = || {
            let boot = pool.boot(None, ThemeMode::Light).unwrap();
            app.update(|cx| cx.new(|cx| boot.mount(cx).0))
        };
        let a = mount();
        let b = mount();
        let c = mount();
        let first = pool.windows.borrow()[0].store.clone();
        let write_registry = |entries: Vec<Value>| {
            first.push_update(
                LOCAL_REGISTRY_WORKSPACE_ID,
                "workspaces",
                serde_json::to_vec(&entries).unwrap(),
            );
            app.update(|cx| pool.deliver(cx));
        };

        let mut db = WorkspaceDb::new("new-space", LOCAL_USER_ID, 11);
        db.initialize_meta().unwrap();
        first.push_update(
            "new-space",
            "new-space",
            db.root().encode_update_v1().unwrap(),
        );
        let mut entries = pool.store.registry(false).unwrap();
        entries.push(serde_json::json!({"id": "new-space", "name": "First name", "cloud": false}));
        write_registry(entries.clone());

        let switch = |shell: &mut DesktopShellView| {
            let index = shell
                .state
                .store
                .workspaces
                .iter()
                .position(|ws| ws.id == "new-space")
                .unwrap();
            assert_eq!(shell.state.store.workspaces[index].name, "First name");
            shell.state.switch_workspace(index);
        };
        app.update(|cx| {
            for shell in [&a, &b, &c] {
                shell.update(cx, |shell, _| switch(shell));
            }
        });
        entries.last_mut().unwrap()["name"] = "New name".into();
        write_registry(entries);
        app.update(|cx| assert_eq!(b.read(cx).state.store.active_workspace().name, "New name"));

        let key = ("new-space".to_owned(), "image".to_owned());
        first.put_blob(&key.0, &key.1, b"image bytes").unwrap();
        assert!(
            matches!(pool.outbox.borrow().back().map(|event| &event.change), Some(Change::Blob(id)) if id == &key.1)
        );
        app.update(|cx| pool.deliver(cx));
        let received = pool.blobs.borrow()[&key].upgrade().unwrap();
        assert_eq!(&**received, b"image bytes");
        assert_eq!(
            Arc::strong_count(&received),
            3,
            "both receivers share one buffer"
        );
        drop(received);
        let editor_blobs = |shell: &ui::Entity<DesktopShellView>, cx: &mut ui::App| {
            shell.read(cx).editor_host().workspace_blob_sizes(&key.0)
        };
        app.update(|cx| assert_eq!(editor_blobs(&b, cx), [(key.1.clone(), 11)]));
        first.delete_blob(&key.0, &key.1).unwrap();
        assert!(
            matches!(pool.outbox.borrow().back().map(|event| &event.change), Some(Change::DeletedBlob(id)) if id == &key.1)
        );
        app.update(|cx| {
            pool.deliver(cx);
            for shell in [&b, &c] {
                assert!(editor_blobs(shell, cx).is_empty());
            }
        });
        assert!(!pool.blobs.borrow().contains_key(&key));
        assert!(first.list_blob_metadata(&key.0).unwrap().is_empty());

        first.clear_workspace_blobs("new-space");
        assert!(pool.store.is_deleted("new-space"));
        let second = pool.windows.borrow()[1].store.clone();
        second.push_update("new-space", "too-late", page("too-late"));
        app.update(|cx| {
            pool.deliver(cx);
            for shell in [&b, &c] {
                let shell = shell.read(cx);
                assert_ne!(shell.state.store.active_workspace().id, "new-space");
                assert!(
                    !shell
                        .state
                        .store
                        .workspaces
                        .iter()
                        .any(|entry| entry.id == "new-space")
                );
            }
        });
        assert!(!pool.store.load().unwrap().contains_key("new-space"));
        pool.close().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_first_registry_write_preserves_peer_renames_after_open_or_import() {
        use affine_store::{
            sqlite::SqliteDocStorage,
            workspace_db::{LOCAL_USER_ID, WorkspaceDb},
        };
        use futures::{StreamExt as _, channel::mpsc};
        use ui::{AppContext as _, Application, HeadlessPlatform};
        use ui_tokens::ThemeMode;

        for import in [false, true] {
            let dir = std::env::temp_dir().join(format!(
                "affine-pool-first-registry-{import}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            let data = dir.join("native");
            let pool = WorkspaceSessionPool::open(&data, &[], Rc::new(|| NOW_MS)).unwrap();
            let app = Application::with_platform(HeadlessPlatform::new(900, 600, 1.0))
                .run_embedded(|_| {});
            let mount = || {
                let boot = pool.boot(None, ThemeMode::Light).unwrap();
                app.update(|cx| cx.new(|cx| boot.mount(cx).0))
            };
            let _a = mount();
            let first = pool.windows.borrow()[0].store.clone();
            let (_b, second, rename_id) = if import {
                let b = mount();
                let second = pool.windows.borrow()[1].store.clone();
                let id = "imported";
                let electron = dir.join("electron");
                let source = electron.join(format!("workspaces/local/{id}/storage.db"));
                fs::create_dir_all(source.parent().unwrap()).unwrap();
                let prepared = pool.store.runtime_handle().block_on(async {
                    let storage = SqliteDocStorage::new(source.to_string_lossy());
                    storage.connect().await.unwrap();
                    storage.set_space_id(id).await.unwrap();
                    let mut db = WorkspaceDb::new(id, LOCAL_USER_ID, 17);
                    db.initialize_meta().unwrap();
                    storage
                        .push_update(id, db.root().encode_update_v1().unwrap(), NOW_MS)
                        .await
                        .unwrap();
                    storage.checkpoint().await.unwrap();
                    storage.close().await;
                    let (send, mut receive) = mpsc::channel(1);
                    crate::compat_electron_storage::prepare_all(
                        data,
                        vec![electron],
                        pool.store.known_workspaces(),
                        NOW_MS,
                        send,
                    )
                    .await;
                    receive.next().await.unwrap().unwrap()
                });
                app.update(|cx| pool.publish_import(prepared, cx).unwrap());
                assert!(app.update(|cx| {
                    b.read(cx)
                        .state
                        .store
                        .workspaces
                        .iter()
                        .any(|ws| ws.id == id)
                }));
                (Some(b), second, id.to_owned())
            } else {
                let (_, second) = pool.window_store();
                let id = pool.store.registry(true).unwrap()[0]["id"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                (None, second, id)
            };
            let old = pool.store.registry(true).unwrap();
            let mut renamed = old.clone();
            renamed
                .iter_mut()
                .find(|entry| entry["id"] == rename_id)
                .unwrap()["name"] = "Renamed by A".into();
            let write = |store: &WindowStore, entries: &[Value]| {
                store.push_update(
                    LOCAL_REGISTRY_WORKSPACE_ID,
                    "workspaces",
                    serde_json::to_vec(entries).unwrap(),
                );
            };
            write(&first, &renamed);
            let mut new = old;
            new.push(serde_json::json!({"id":"created-by-b","name":"Created by B","cloud":false}));
            write(&second, &new);
            let saved = pool.store.registry(true).unwrap();
            assert_eq!(
                saved.iter().find(|entry| entry["id"] == rename_id).unwrap()["name"],
                "Renamed by A"
            );
            assert!(saved.iter().any(|entry| entry["id"] == "created-by-b"));
            pool.close().unwrap();
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_workspace_that_one_window_deleted_takes_no_write_from_another_window() {
        let dir = std::env::temp_dir().join(format!("affine-pool-deleted-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pool = WorkspaceSessionPool::open(&dir, &[], Rc::new(|| NOW_MS)).unwrap();
        let (_, first) = pool.window_store();
        let (_, second) = pool.window_store();
        first.push_update("kept", "p", page("p"));
        first.push_update("gone", "p", page("p"));
        first.set_route("kept", Some("p"));
        pool.save().unwrap();
        let db = dir.join("workspaces/workspace/local/gone.db");
        first.clear_workspace_blobs("gone");
        let bytes = fs::read(&db).unwrap();
        let registry =
            br#"[{"id":"kept","name":"K","cloud":false},{"id":"gone","name":"G","cloud":false}]"#;
        second.push_update(LOCAL_REGISTRY_WORKSPACE_ID, "workspaces", registry.to_vec());
        second.push_update("gone", "q", page("q"));
        second.delete_doc("gone", "p");
        second.put_blob("gone", "blob", b"image").unwrap();
        second.set_route("gone", Some("p"));
        second.set_tabs("gone", "{\"tabs\":1}");
        second.set_explorer_prefs("gone", "{\"prefs\":1}");
        assert!(second.load_blobs("gone").is_empty() && second.tabs("gone").is_none());
        pool.close().unwrap();
        assert_eq!(
            fs::read(&db).unwrap(),
            bytes,
            "a deleted workspace was written"
        );
        drop(pool);

        let reopened = SqliteLocalStore::open(&dir, Rc::new(|| NOW_MS)).unwrap();
        let stored = reopened.load().unwrap();
        assert_eq!(
            stored.keys().map(String::as_str).collect::<Vec<_>>(),
            [LOCAL_REGISTRY_WORKSPACE_ID, "kept"]
        );
        let entries: Value =
            serde_json::from_slice(&stored[LOCAL_REGISTRY_WORKSPACE_ID]["workspaces"][0]).unwrap();
        assert_eq!(
            entries,
            serde_json::json!([{"id": "kept", "name": "K", "cloud": false}])
        );
        assert_eq!(reopened.route(), Some(("kept".into(), Some("p".into()))));
        assert!(reopened.tabs("gone").is_none() && reopened.explorer_prefs("gone").is_none());
        reopened.close().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deleting_a_local_workspace_discards_its_search_index_without_rewriting_it() {
        use affine_client::block_search::sidecar_path;
        use affine_store::workspace_db::root_doc::{PageIdSource, WorkspaceRootDoc};
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use futures::executor::block_on;

        let dir =
            std::env::temp_dir().join(format!("affine-pool-delete-search-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pool = WorkspaceSessionPool::open(&dir, &[], Rc::new(|| NOW_MS)).unwrap();
        let (window_id, first) = pool.window_store();

        let mut root = WorkspaceRootDoc::new("gone", 77);
        root.initialize_meta().unwrap();
        root.create_page(PageIdSource::Explicit("p"), "p", NOW_MS)
            .unwrap();
        let mut doc = blocksuite_playground_doc::session::PageDocSession::new("p", 78).unwrap();
        doc.add_block("page", BlockSpec::Page { title: "p".into() }, None, None, 1)
            .unwrap();
        doc.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        doc.add_block(
            "para",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "secret violet quasar".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        first.push_update("gone", "gone", root.encode_update_v1().unwrap());
        first.push_update("gone", "p", doc.encode_update_v1().unwrap());
        pool.save().unwrap();

        let db = local_db(pool.store.data_dir(), "gone").unwrap();
        let sidecar = sidecar_path(&db);
        let temp = db.with_extension("memidx.tmp");

        let hits = pool
            .search_blocks("gone", window_id, "quasar".into())
            .unwrap();
        let hits = block_on(hits).unwrap().unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_id, "p");

        // Persist an existing `.memidx`, then make a worker active again before deleting.
        pool.release_block_search(window_id);
        pool.search.join_stopped();
        assert!(sidecar.is_file());
        let hits = pool
            .search_blocks("gone", window_id, "quasar".into())
            .unwrap();
        assert_eq!(block_on(hits).unwrap().unwrap().len(), 1);
        fs::write(&temp, b"partial").unwrap();

        first.clear_workspace_blobs("gone");
        assert!(
            !sidecar.exists(),
            "the sidecar stayed after workspace delete"
        );
        assert!(!temp.exists(), "the temporary sidecar stayed after delete");
        assert!(
            pool.search_blocks("gone", window_id, "quasar".into())
                .is_none()
        );

        // Leaving the deleted workspace and closing the pool must not rewrite `.memidx`.
        pool.release_block_search(window_id);
        pool.search.join_stopped();
        pool.close().unwrap();
        assert!(
            !sidecar.exists(),
            "the sidecar returned after release or close"
        );
        assert!(!temp.exists());
        drop(pool);
        fs::remove_dir_all(dir).unwrap();
    }
}

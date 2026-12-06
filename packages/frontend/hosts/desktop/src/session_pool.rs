//! The windows of the native desktop app and the one store that writes their workspaces.
//!
//! Each window has a shell with workspace sessions of its own. All sessions write through one
//! [`SqliteLocalStore`], so each workspace database has one writer. An update that a window
//! writes also goes to the shell of every other window that shows the same workspace, which
//! merges it into its copy of the document without writing it again. A workspace that one
//! window deleted takes no more reads or writes from the others. Closing one window saves its
//! changes and keeps the databases open for the other windows. The last window or a quit
//! closes them.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
};

use affine_desktop::{
    DesktopShellView, DesktopWorkspace, LOCAL_REGISTRY_WORKSPACE_ID, LocalDocStore,
    LocalWorkspaces, WorkspaceKind, cloud::DesktopInstanceLock,
};
use anyhow::{Context as _, Result};
use serde_json::Value;
use ui::{App, WeakEntity};

use crate::{
    compat_electron_storage::{IMPORTED_NAME, Import},
    deep_link::WorkspaceTarget,
    launch::open_target,
    local_host::{HostClock, SqliteLocalStore},
};

const LOCK_FILE: &str = "affine-desktop.lock";

/// The open windows and the store of the local workspaces. It holds the data directory lock.
pub struct WorkspaceSessionPool {
    _lock: DesktopInstanceLock,
    pub(crate) store: Rc<SqliteLocalStore>,
    pub(crate) clock: HostClock,
    pub(crate) electron_dirs: RefCell<Vec<PathBuf>>,
    windows: RefCell<Vec<PoolWindow>>,
    outbox: RefCell<VecDeque<Shared>>,
    next_window: Cell<u64>,
    wake: RefCell<Option<Box<dyn Fn()>>>,
}

struct PoolWindow {
    id: u64,
    shell: WeakEntity<DesktopShellView>,
    workspaces: Rc<LocalWorkspaces>,
    pending_link: Rc<RefCell<Option<WorkspaceTarget>>>,
}

/// A document update that one window wrote, for the other windows.
struct Shared {
    from: u64,
    workspace: String,
    doc: String,
    update: Vec<u8>,
}

impl WorkspaceSessionPool {
    /// Lock `data_dir` and open its store. Import starts after the first window mounts.
    pub fn open(data_dir: &Path, electron_dirs: &[PathBuf], clock: HostClock) -> Result<Rc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create {}", data_dir.display()))?;
        let lock = DesktopInstanceLock::try_acquire(&data_dir.join(LOCK_FILE))
            .with_context(|| format!("another AFFiNE process uses {}", data_dir.display()))?;
        let store = Rc::new(SqliteLocalStore::open(data_dir, clock.clone())?);
        Ok(Rc::new(Self {
            _lock: lock,
            store,
            clock,
            electron_dirs: RefCell::new(electron_dirs.to_vec()),
            windows: RefCell::default(),
            outbox: RefCell::default(),
            next_window: Cell::new(1),
            wake: RefCell::default(),
        }))
    }

    pub(crate) fn publish_import(&self, import: Import, cx: &mut App) -> Result<()> {
        if !import.publish(&self.store)? {
            return Ok(());
        }
        let now_ms = (self.clock)();
        let workspace = DesktopWorkspace {
            id: import.id.clone(),
            name: IMPORTED_NAME.to_owned(),
            kind: WorkspaceKind::Local,
        };
        let targets: Vec<_> = self
            .windows
            .borrow()
            .iter()
            .map(|window| (window.shell.clone(), window.pending_link.clone()))
            .collect();
        for (shell, pending_link) in targets {
            if let Ok(Err(error)) = shell.update(cx, |shell, cx| {
                shell.append_local_workspace(
                    workspace.clone(),
                    &import.docs,
                    &import.blobs,
                    now_ms,
                    cx,
                )?;
                let link = pending_link.borrow().clone();
                if link.as_ref().is_some_and(|target| {
                    target.workspace_id == workspace.id && open_target(shell, target)
                }) {
                    pending_link.borrow_mut().take();
                    shell.sync_editors(cx);
                    cx.notify();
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
    pub(crate) fn window_store(self: &Rc<Self>) -> (u64, Rc<dyn LocalDocStore>) {
        let id = self.next_window.get();
        self.next_window.set(id + 1);
        let store = WindowStore {
            pool: Rc::downgrade(self),
            window: id,
        };
        (id, Rc::new(store))
    }

    pub(crate) fn add_window(
        &self,
        id: u64,
        shell: WeakEntity<DesktopShellView>,
        workspaces: Rc<LocalWorkspaces>,
        pending_link: Option<WorkspaceTarget>,
    ) {
        self.windows.borrow_mut().push(PoolWindow {
            id,
            shell,
            workspaces,
            pending_link: Rc::new(RefCell::new(pending_link)),
        });
    }

    /// Write the changes of every window and move them into the database files.
    pub fn save(&self) -> Result<()> {
        for workspaces in self.all_workspaces() {
            workspaces.save();
        }
        self.store.flush()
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
    }

    /// Write the changes of every window and close the databases.
    pub fn close(&self) -> Result<()> {
        for workspaces in self.all_workspaces() {
            workspaces.save();
        }
        self.store.close()
    }

    /// Give each update that a window wrote to the shell of every other window that shows
    /// its workspace.
    pub fn deliver(&self, cx: &mut App) {
        loop {
            let Some(shared) = self.outbox.borrow_mut().pop_front() else {
                return;
            };
            if self.store.is_quarantined(&shared.workspace) {
                continue;
            }
            let targets: Vec<_> = self
                .windows
                .borrow()
                .iter()
                .filter(|window| window.id != shared.from)
                .map(|window| window.shell.clone())
                .collect();
            for shell in targets {
                let _ = shell.update(cx, |shell, cx| {
                    let store = &mut shell.state.store;
                    if store.active_workspace().id == shared.workspace
                        && store.apply_stored_doc_update(&shared.doc, &shared.update)
                    {
                        shell.sync_editors(cx);
                        cx.notify();
                    }
                });
            }
        }
    }

    /// The number of updates that wait for [`Self::deliver`].
    pub fn undelivered(&self) -> usize {
        self.outbox.borrow().len()
    }

    fn all_workspaces(&self) -> Vec<Rc<LocalWorkspaces>> {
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
struct WindowStore {
    pool: Weak<WorkspaceSessionPool>,
    window: u64,
}

impl WindowStore {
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
                let update = without_deleted(&pool.store, update);
                pool.store.push_update(workspace_id, doc_id, update);
                return;
            }
            if pool.store.is_quarantined(workspace_id) {
                return;
            }
            pool.store.push_update(workspace_id, doc_id, update.clone());
            pool.outbox.borrow_mut().push_back(Shared {
                from: self.window,
                workspace: workspace_id.to_owned(),
                doc: doc_id.to_owned(),
                update,
            });
            if let Some(wake) = &*pool.wake.borrow() {
                wake();
            }
        });
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        self.live(workspace_id, |pool| {
            pool.store.delete_doc(workspace_id, doc_id);
        });
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        self.live(workspace_id, |pool| {
            pool.store.set_route(workspace_id, doc_id)
        });
    }

    fn load_blobs(&self, workspace_id: &str) -> BTreeMap<String, Arc<Vec<u8>>> {
        self.live(workspace_id, |pool| pool.store.load_blobs(workspace_id))
    }

    /// A deleted workspace takes the blob as written, so the shell does not wait for it.
    fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> Result<()> {
        self.live(workspace_id, |pool| {
            Some(pool.store.put_blob(workspace_id, blob_id, bytes))
        })
        .unwrap_or(Ok(()))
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
            pool.outbox
                .borrow_mut()
                .retain(|shared| shared.workspace != workspace_id);
            pool.store.clear_workspace_blobs(workspace_id);
        });
    }
}

/// The workspace registry `update` (a JSON list of `{ id, name, cloud }`) without the
/// workspaces that the user deleted.
fn without_deleted(store: &SqliteLocalStore, update: Vec<u8>) -> Vec<u8> {
    let Ok(Value::Array(mut entries)) = serde_json::from_slice::<Value>(&update) else {
        return update;
    };
    let before = entries.len();
    entries.retain(|entry| !entry["id"].as_str().is_some_and(|id| store.is_deleted(id)));
    if entries.len() == before {
        return update;
    }
    serde_json::to_vec(&entries).unwrap_or(update)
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
        assert_eq!(pool.undelivered(), 1);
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
}

//! Local workspaces of the workbench, kept by a host document store such as the IndexedDB
//! store of Web Desktop.
//!
//! The store holds the AFFiNE documents of each workspace by document ID: the workspace root,
//! the `db$*` tables, the settings and favorite `userdata$*` tables, and one document per page. At startup the shell decodes every workspace
//! into the [`DesktopDocStore`] and into a [`WorkspaceSession`] of its own. An empty workspace
//! gets its showcase content first. The session of the active workspace is the single writer
//! of that workspace. The shell writes the updates and deletions of every session back to the
//! store on the UI scheduler clock, at once when the document list or the open document
//! changes, and whenever the host asks with [`LocalWorkspaces::save`].

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use affine_client::WorkspaceSession;
use affine_store::workspace_db::PendingDocUpdate;
use anyhow::{Context as _, Result, anyhow};

use ui::Context;
use ui_tokens::ThemeMode;

mod append;
mod blobs;
mod deferred;
mod onboarding;
mod persistence;

pub use onboarding::WorkspaceBootstrap;
pub(crate) use onboarding::{
    OnboardingSource, build_empty_local_doc_store, build_onboarding_doc_store,
};

use super::{DesktopAppState, DesktopShellView, registry, topbar::SavedTabs};
use crate::{
    doc_store::{DesktopDocStore, PendingUpdates, SessionWriter, WorkspaceKind},
    split_view::DesktopRoute,
};
use deferred::{DeferredDoc, defer_writes};

/// Stored update frames of each document of a workspace, in write order.
pub type StoredDocs = BTreeMap<String, Vec<Vec<u8>>>;

/// Stored documents of each local workspace, by workspace ID.
pub type StoredWorkspaces = BTreeMap<String, StoredDocs>;

/// Blob payloads keyed by source ID within one workspace.
pub type StoredBlobs = BTreeMap<String, Arc<Vec<u8>>>;

/// Gives every stored blob of one workspace to its argument, one at a time. It runs on a
/// background thread.
#[cfg(not(target_arch = "wasm32"))]
pub type StoredBlobReader =
    Box<dyn FnOnce(&mut dyn FnMut(String, Vec<u8>) -> Result<()>) -> Result<()> + Send>;

/// Host document store of the local workspaces.
pub trait LocalDocStore {
    /// Append a CRDT update to document `doc_id` of workspace `workspace_id`. The store keeps
    /// the updates and deletions in call order until it has written them.
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>);
    /// Remove every update of document `doc_id` of workspace `workspace_id` that came before.
    fn delete_doc(&self, workspace_id: &str, doc_id: &str);
    /// Remember the active workspace and the document that its active pane shows.
    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>);

    /// Remember the active route on hosts that expose group destinations.
    fn set_view_route(&self, workspace_id: &str, route: &DesktopRoute) {
        self.set_route(workspace_id, route.doc_id());
    }

    /// Read the media already stored for this workspace.
    fn load_blobs(&self, _workspace_id: &str) -> StoredBlobs {
        StoredBlobs::new()
    }

    /// A step that reads the stored media of this workspace later on a background thread. A store
    /// with its media on disk reads no stored bytes in this call. The default takes the media of
    /// [`LocalDocStore::load_blobs`].
    #[cfg(not(target_arch = "wasm32"))]
    fn blob_reader(&self, workspace_id: &str) -> Option<StoredBlobReader> {
        let blobs = self.load_blobs(workspace_id);
        Some(Box::new(move |give| {
            (blobs.into_iter()).try_for_each(|(id, bytes)| give(id, bytes.to_vec()))
        }))
    }

    /// Check whether the host has registered a workspace without loading it.
    fn has_stored_workspace(&self, _workspace: &str) -> bool {
        false
    }

    /// Read a workspace that another window added.
    fn load_stored_workspace(
        &self,
        _workspace: &str,
    ) -> Option<(String, StoredDocs, StoredBlobs, i64)> {
        None
    }

    /// Read merged document updates and media changed by other windows. `None` marks a deletion.
    fn take_stored_changes(
        &self,
        _workspace: &str,
        _docs: &mut BTreeMap<String, Option<Vec<u8>>>,
        _blobs: &mut BTreeMap<String, Option<Arc<Vec<u8>>>>,
    ) {
    }

    /// Save a blob or queue it in a host that confirms writes asynchronously.
    /// A host that queues writes keeps them until they commit and saves document
    /// changes for that workspace only after the blob writes commit.
    fn put_blob(&self, _workspace_id: &str, _blob_id: &str, _bytes: &[u8]) -> Result<()> {
        Ok(())
    }

    /// Ask a host with asynchronous writes to retry its pending blob writes.
    fn retry_blob_writes(&self) {}
    /// Remember the app tabs of workspace `workspace_id`, as JSON.
    fn set_tabs(&self, _workspace_id: &str, _tabs: &str) {}
    /// The app tabs that [`LocalDocStore::set_tabs`] remembered for workspace `workspace_id`.
    fn tabs(&self, _workspace_id: &str) -> Option<String> {
        None
    }
    /// Remember the explorer display preferences of workspace `workspace_id`, as JSON.
    fn set_explorer_prefs(&self, _workspace_id: &str, _prefs: &str) {}
    /// The explorer display preferences that [`LocalDocStore::set_explorer_prefs`] remembered
    /// for workspace `workspace_id`.
    fn explorer_prefs(&self, _workspace_id: &str) -> Option<String> {
        None
    }
    /// Remove stored media blobs and workspace-scoped records kept for `workspace_id`.
    fn clear_workspace_blobs(&self, _workspace_id: &str) {}
    /// The key and byte size of each stored blob of workspace `workspace_id`, without the
    /// bytes. The default reads the blobs that [`LocalDocStore::load_blobs`] gives.
    fn list_blob_metadata(&self, workspace_id: &str) -> Result<Vec<(String, u64)>> {
        let blobs = self.load_blobs(workspace_id);
        Ok(blobs
            .iter()
            .map(|(id, bytes)| (id.clone(), bytes.len() as u64))
            .collect())
    }
    /// Delete the blob `blob_id` of workspace `workspace_id` for good.
    fn delete_blob(&self, _workspace_id: &str, _blob_id: &str) -> Result<()> {
        Err(anyhow!("This storage cannot delete files"))
    }
}

pub(super) struct LocalSession {
    pub(super) session: Arc<Mutex<WorkspaceSession>>,
    pub(super) pending: PendingUpdates,
    pub(super) blobs: RefCell<LocalBlobs>,
    pub(super) deleted_elsewhere: RefCell<BTreeSet<String>>,
    // Document writes that wait for the media writes of the workspace, one entry per
    // document in the order of its first write.
    deferred: RefCell<Vec<DeferredDoc>>,
}

impl LocalSession {
    pub(super) fn new(mut session: WorkspaceSession, submitted: StoredBlobs) -> Self {
        session.track_page_edit_dates();
        Self {
            session: Arc::new(Mutex::new(session)),
            pending: PendingUpdates::default(),
            blobs: RefCell::new(LocalBlobs {
                submitted: affine_client::collect_btree_map(
                    submitted
                        .iter()
                        .map(|(source, bytes)| (source.clone(), Arc::downgrade(bytes))),
                ),
                pending: StoredBlobs::new(),
                paused: false,
            }),
            deferred: RefCell::default(),
            deleted_elsewhere: RefCell::default(),
        }
    }
}

pub(super) struct LocalBlobs {
    // The host may still have this data in its write queue. The editor host keeps the
    // current bytes of each source, so a replaced or dropped buffer is freed at once.
    submitted: BTreeMap<String, Weak<Vec<u8>>>,
    pending: StoredBlobs,
    paused: bool,
}

impl LocalBlobs {
    fn submitted(&self, id: &str, bytes: &Arc<Vec<u8>>) -> bool {
        self.submitted
            .get(id)
            .and_then(Weak::upgrade)
            .is_some_and(|submitted| submitted == *bytes)
    }
}

/// The sessions of the local workspaces and the store that keeps them.
pub struct LocalWorkspaces {
    pub(super) store: Rc<dyn LocalDocStore>,
    pub(super) sessions: RefCell<BTreeMap<String, LocalSession>>,
    now_ms: Box<dyn Fn() -> i64>,
}

type PageEditDates = BTreeMap<String, Vec<(String, i64)>>;

fn drain_pending_into_session(
    workspace_id: &str,
    pending: &PendingUpdates,
    now_ms: i64,
    mut apply: impl FnMut(&str, &[u8], i64) -> affine_client::ClientResult<bool>,
) {
    let mut queue = pending.lock().unwrap_or_else(|e| e.into_inner());
    let mut retry_queue = std::collections::VecDeque::new();
    let mut blocked_docs = BTreeSet::new();
    while let Some((doc_id, bytes)) = queue.pop_front() {
        if blocked_docs.contains(&doc_id) {
            retry_queue.push_back((doc_id, bytes));
            continue;
        }
        // Validate Yjs V1 framing BEFORE `merge_local_doc_update` so corrupt bytes for an
        // unloaded document are dropped rather than staged raw into SQLite.
        if y_octo::Update::decode_v1(&bytes).is_err() {
            eprintln!(
                "AFFiNE dropped corrupt local update for workspace `{workspace_id}` doc `{doc_id}`: invalid Yjs V1 update"
            );
            continue;
        }
        match apply(&doc_id, &bytes, now_ms) {
            Ok(_) => {}
            Err(err) if matches!(err, affine_client::ClientError::Serialization(_)) => {
                eprintln!(
                    "AFFiNE dropped unserializable local update for workspace `{workspace_id}` doc `{doc_id}`: {err}"
                );
            }
            Err(err) => {
                eprintln!(
                    "AFFiNE deferred local update for workspace `{workspace_id}` doc `{doc_id}` after recoverable error: {err}"
                );
                blocked_docs.insert(doc_id.clone());
                retry_queue.push_back((doc_id, bytes));
            }
        }
    }
    *queue = retry_queue;
}

impl LocalWorkspaces {
    /// Flush queued changes now, including writes that paused after a failure.
    pub fn save(&self) {
        self.save_batch(true, None);
    }

    pub(super) fn save_queued(&self, flush: bool) -> PageEditDates {
        let mut dates = BTreeMap::new();
        self.save_batch(flush, Some(&mut dates));
        dates
    }

    fn save_batch(&self, flush: bool, mut dates: Option<&mut PageEditDates>) {
        let now_ms = (self.now_ms)();
        let sessions = self.sessions.borrow();
        for (workspace_id, local) in sessions.iter() {
            let (updates, deleted) = {
                let mut session = local.session.lock().unwrap_or_else(|e| e.into_inner());
                drain_pending_into_session(
                    workspace_id,
                    &local.pending,
                    now_ms,
                    |doc_id, bytes, t| session.merge_local_doc_update(doc_id, bytes, t),
                );
                if let Err(err) = session.flush_page_edits(now_ms, flush) {
                    eprintln!(
                        "AFFiNE failed to flush page edit dates for workspace `{workspace_id}`: {err}"
                    );
                }
                if let Some(dates) = dates.as_deref_mut() {
                    let batch = session.take_page_edit_dates();
                    if !batch.is_empty() {
                        dates.insert(workspace_id.clone(), batch);
                    }
                }
                (
                    session.drain_persist_updates(),
                    session.drain_pending_deleted_docs(),
                )
            };

            // A flush or new media can retry a failed media write.
            let paused = {
                let mut blobs = local.blobs.borrow_mut();
                if !blobs.paused || flush {
                    blobs.paused = !self.submit_blobs(workspace_id, &mut blobs);
                }
                blobs.paused
            };
            let mut deferred = local.deferred.borrow_mut();
            if paused {
                defer_writes(&mut deferred, updates, deleted);
                continue;
            }
            if deferred.is_empty() {
                for PendingDocUpdate { doc_id, update } in updates {
                    self.store.push_update(workspace_id, &doc_id, update);
                }
                for doc_id in deleted {
                    self.store.delete_doc(workspace_id, &doc_id);
                }
            } else {
                defer_writes(&mut deferred, updates, deleted);
                for mut doc in deferred.drain(..) {
                    if doc.delete {
                        self.store.delete_doc(workspace_id, &doc.doc_id);
                    }
                    for update in DeferredDoc::drain_updates(&mut doc.updates) {
                        self.store.push_update(workspace_id, &doc.doc_id, update);
                    }
                }
            }
        }
        let retry = flush && !sessions.is_empty();
        drop(sessions);
        if retry {
            self.store.retry_blob_writes();
        }
    }

    fn submit_blobs(&self, workspace_id: &str, blobs: &mut LocalBlobs) -> bool {
        let mut failed = StoredBlobs::new();
        for (id, bytes) in std::mem::take(&mut blobs.pending) {
            if blobs.submitted(&id, &bytes) {
                continue;
            }
            if self.store.put_blob(workspace_id, &id, &bytes).is_ok() {
                blobs.submitted.insert(id, Arc::downgrade(&bytes));
            } else {
                failed.insert(id, bytes);
            }
        }
        blobs.pending = failed;
        blobs.pending.is_empty()
    }

    pub(crate) fn record_blob(&self, workspace_id: &str, blob_id: String, bytes: Arc<Vec<u8>>) {
        if let Some(local) = self.sessions.borrow().get(workspace_id) {
            let mut blobs = local.blobs.borrow_mut();
            let queued = match blobs.pending.get(&blob_id) {
                Some(pending) => *pending == bytes,
                None => blobs.submitted(&blob_id, &bytes),
            };
            if queued {
                return;
            }
            blobs.pending.insert(blob_id, bytes);
            blobs.paused = false;
        }
    }

    pub(super) fn writer(&self, workspace_id: &str) -> Option<SessionWriter> {
        let sessions = self.sessions.borrow();
        let local = sessions.get(workspace_id)?;
        Some(SessionWriter::new(
            workspace_id,
            local.session.clone(),
            local.pending.clone(),
            (self.now_ms)(),
        ))
    }
}

/// The active workspace, its document list revision, and the route at the last save.
type SavedView = (String, u64, DesktopRoute);

pub(super) struct LocalBinding {
    pub(super) workspaces: Rc<LocalWorkspaces>,
    pub(super) bound: Option<String>,
    pub(super) saved: Option<SavedView>,
    /// The workspace and the JSON of its app tabs at the last save.
    pub(super) saved_tabs: Option<(String, String)>,
    pub(super) saved_registry: Option<registry::LocalRegistry>,
    _timer: ui::Task<()>,
}

impl DesktopShellView {
    pub(crate) fn store_local_workspace_avatar(
        &mut self,
        workspace: &str,
        key: &str,
        bytes: Vec<u8>,
    ) -> Result<()> {
        if let Some(local) = self.local.as_ref() {
            local.workspaces.store.put_blob(workspace, key, &bytes)?;
        }
        self.editor_host.seed_workspace_blobs(
            workspace,
            &StoredBlobs::from([(key.to_owned(), Arc::new(bytes))]),
        );
        Ok(())
    }
}

/// Merge the stored frames of one document into one update.
fn merge_frames<T: AsRef<[u8]>>(frames: &[T]) -> Result<Vec<u8>> {
    #[cfg(test)]
    tests::record_merge(frames);
    match frames {
        [single] => Ok(single.as_ref().to_vec()),
        many => y_octo::merge_updates_v1(many)
            .and_then(|update| update.encode_v1())
            .map_err(|err| anyhow!("{err}")),
    }
}

fn open_active_workspace(
    store: &mut DesktopDocStore,
    stored: Option<&StoredDocs>,
    now_ms: i64,
) -> Result<WorkspaceSession> {
    store.open_local_session(stored, now_ms, merge_frames)
}

impl DesktopAppState {
    /// Open every showcase workspace from `stored`. A workspace that `stored` does not hold
    /// gets its showcase content, which its session queues for the store.
    ///
    /// Returns the state on the first workspace with the session of each workspace.
    pub fn open_local(
        stored: &StoredWorkspaces,
        theme: ThemeMode,
        today_date: &str,
        now_ms: i64,
    ) -> Result<(Self, Vec<(String, WorkspaceSession)>)> {
        Self::open_local_with_bootstrap(
            stored,
            theme,
            today_date,
            now_ms,
            WorkspaceBootstrap::Showcase,
            true,
        )
    }

    /// Open local workspaces from `stored`, using `bootstrap` on an empty first-open store.
    pub fn open_local_with_bootstrap(
        stored: &StoredWorkspaces,
        theme: ThemeMode,
        today_date: &str,
        now_ms: i64,
        bootstrap: WorkspaceBootstrap<'_>,
        is_first_open: bool,
    ) -> Result<(Self, Vec<(String, WorkspaceSession)>)> {
        let (mut store, seeded_showcase, seeded_onboarding) =
            registry::init_local_store_with_bootstrap(
                stored,
                today_date,
                now_ms,
                bootstrap,
                is_first_open,
            )?;
        // The old local registry labeled the showcase as cloud without an account.
        for workspace in &mut store.workspaces {
            workspace.kind = WorkspaceKind::Local;
        }
        let mut sessions = Vec::new();
        for index in 0..store.workspaces.len() {
            store.switch_workspace(index);
            let id = store.active_workspace().id.clone();
            let session = open_active_workspace(&mut store, stored.get(&id), now_ms)
                .with_context(|| format!("failed to open workspace `{id}`"))?;
            store.sync_active_workspace_name_from_root();
            sessions.push((id, session));
        }
        store.switch_workspace(0);
        let mut state = Self::from_doc_store_in_memory(store, theme, today_date);
        state.seed_clock_ms(now_ms);
        if seeded_showcase {
            state.add_showcase_draft();
        }
        if let Some(onboarding) = seeded_onboarding {
            state.navigate_active_pane(DesktopRoute::Doc(onboarding.default_doc_id));
            if !onboarding.blobs.is_empty() {
                state
                    .pending_seed_blobs
                    .insert(onboarding.workspace_id, onboarding.blobs);
            }
        }
        Ok((state, sessions))
    }
}

impl DesktopShellView {
    /// How often the shell writes the local workspaces to their store.
    pub const LOCAL_SAVE_INTERVAL: Duration = Duration::from_millis(250);

    /// Write the route of the bound cloud workspace through the store of the local workspaces,
    /// which keeps the link of the page. The next save of a local workspace writes its own route
    /// again. Only a host that restores the last cloud workspace calls it.
    pub(crate) fn save_cloud_route(&mut self, shell_id: &str, route: &crate::DesktopRoute) {
        if let Some(local) = &mut self.local {
            local.workspaces.store.set_view_route(shell_id, route);
            local.saved = None;
        }
    }

    /// Make each session the writer of its workspace and write their updates to `store`.
    /// `now_ms` is the host time at this call. The host calls [`LocalWorkspaces::save`] on
    /// the returned workspaces when it cannot wait for the next save, such as when its page
    /// goes away.
    pub fn bind_local_workspaces(
        &mut self,
        sessions: Vec<(String, WorkspaceSession)>,
        store: Rc<dyn LocalDocStore>,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> Rc<LocalWorkspaces> {
        let blobs = sessions
            .iter()
            .filter(|_| !self.state.store.is_readonly_sqlite())
            .map(|(id, _)| (id.clone(), store.load_blobs(id)))
            .collect();
        self.bind_local_workspaces_with_blobs(sessions, store, blobs, now_ms, cx)
    }

    pub(crate) fn bind_local_workspaces_with_blobs(
        &mut self,
        sessions: Vec<(String, WorkspaceSession)>,
        store: Rc<dyn LocalDocStore>,
        mut initial_blobs: BTreeMap<String, StoredBlobs>,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> Rc<LocalWorkspaces> {
        let clock = cx.background_executor().clone();
        let start = clock.now();
        let readonly = self.state.store.is_readonly_sqlite();
        let workspaces = Rc::new(LocalWorkspaces {
            sessions: RefCell::new(
                sessions
                    .into_iter()
                    .filter(|_| !readonly)
                    .map(|(id, session)| {
                        let submitted = initial_blobs.remove(&id).unwrap_or_default();
                        self.editor_host.seed_workspace_blobs(&id, &submitted);
                        (id, LocalSession::new(session, submitted))
                    })
                    .collect(),
            ),
            store,
            now_ms: {
                let clock = clock.clone();
                Box::new(move || {
                    now_ms.saturating_add(
                        clock.now().saturating_duration_since(start).as_millis() as i64
                    )
                })
            },
        });
        if readonly {
            return workspaces;
        }
        if self.local.is_none()
            && !self.state.split.local_tabs_loaded
            && !self
                .state
                .parked_layouts
                .values()
                .any(|layout| layout.local_tabs_loaded)
        {
            self.state
                .restore_saved_tabs(|id| workspaces.store.tabs(id));
            self.state.split.local_tabs_loaded = true;
            cx.notify();
        }
        self.editor_host.bind_local_media(&workspaces, cx);
        let pending_seed_blobs = std::mem::take(&mut self.state.pending_seed_blobs);
        for (ws_id, blobs) in pending_seed_blobs {
            self.editor_host.seed_workspace_blobs(&ws_id, &blobs);
            for (blob_id, bytes) in blobs {
                workspaces.record_blob(&ws_id, blob_id, bytes);
            }
        }
        self.local = Some(LocalBinding {
            workspaces: workspaces.clone(),
            bound: None,
            saved: None,
            saved_tabs: None,
            saved_registry: None,
            _timer: cx.spawn(async move |view, cx| {
                loop {
                    clock.timer(Self::LOCAL_SAVE_INTERVAL).await;
                    if view
                        .update(cx, |view, cx| view.save_mounted_local_media(cx, false))
                        .is_err()
                    {
                        break;
                    }
                }
            }),
        });
        self.save_local_workspaces();
        self.sync_explorer_prefs(cx);
        workspaces
    }

    /// Take the media and the document edits of the mounted editors, then save.
    pub(crate) fn save_mounted_local_media(&mut self, cx: &mut Context<Self>, flush: bool) {
        self.sync_editors(cx);
        if self.save_local_workspaces_with(flush) {
            cx.notify();
        }
    }

    pub(crate) fn seed_new_local_workspace(&mut self) -> Result<()> {
        self.seed_new_local_workspace_inner(false)
    }

    pub(crate) fn seed_new_local_workspace_created(&mut self) -> Result<()> {
        self.seed_new_local_workspace_inner(true)
    }

    fn seed_new_local_workspace_inner(&mut self, seed_onboarding: bool) -> Result<()> {
        let workspace = self.state.store.active_workspace().id.clone();
        if seed_onboarding {
            onboarding::write_active_workspace_root_name(&mut self.state.store)?;
        }
        let mut seeded_blobs: Option<StoredBlobs> = None;
        let mut seeded_default_doc: Option<String> = None;
        if seed_onboarding && let Some(zip_bytes) = self.onboarding_source.bytes() {
            match onboarding::seed_onboarding_into_active_local_workspace(
                &mut self.state.store,
                zip_bytes,
                self.state.logical_clock_ms,
                affine_client::onboarding::OnboardingIdMode::Random,
            ) {
                Ok((blobs, default_doc_id)) => {
                    seeded_blobs = Some(blobs);
                    seeded_default_doc = Some(default_doc_id);
                }
                Err(err) => {
                    eprintln!(
                        "AFFiNE skipped onboarding seed for local workspace `{workspace}`: {err:#}"
                    );
                }
            }
        }
        if let Some(default_doc_id) = seeded_default_doc {
            self.state
                .navigate_active_pane(DesktopRoute::Doc(default_doc_id));
        }
        let Some(local) = &mut self.local else {
            if let Some(blobs) = seeded_blobs {
                self.editor_host.seed_workspace_blobs(&workspace, &blobs);
            }
            return Ok(());
        };
        let store = &mut self.state.store;
        let session = open_active_workspace(store, None, self.state.logical_clock_ms)?;
        local.workspaces.sessions.borrow_mut().insert(
            workspace.clone(),
            LocalSession::new(session, StoredBlobs::default()),
        );
        if let Some(blobs) = seeded_blobs {
            self.editor_host.seed_workspace_blobs(&workspace, &blobs);
            for (blob_id, bytes) in blobs {
                local.workspaces.record_blob(&workspace, blob_id, bytes);
            }
        }
        local.bound = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::{LOCAL_USER_ID, UserdataTableName, WorkspaceDb};

    use std::cell::{Cell, RefCell};

    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::read::BlockContent;
    use ui::{AppContext as _, Application, Entity, HeadlessPlatform};

    use super::*;
    use crate::showcase::{SHOWCASE_WORKSPACE_ID, SHOWCASE_WORKSPACE_IDS};

    thread_local! {
        static MERGE_WORK: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }

    pub(super) fn record_merge<T: AsRef<[u8]>>(frames: &[T]) {
        let bytes: usize = frames.iter().map(|frame| frame.as_ref().len()).sum();
        let (calls, input_bytes) = MERGE_WORK.get();
        MERGE_WORK.set((calls + 1, input_bytes + bytes));
    }

    fn mounted_editors(shell: &DesktopShellView) -> Vec<Entity<playground::PlaygroundView>> {
        shell
            .state
            .split
            .panes
            .iter()
            .filter_map(|pane| shell.editor_host.pane_entity(pane.id))
            .chain(shell.editor_host.peek_entity())
            .collect()
    }

    const NOW_MS: i64 = 1_764_400_000_000;
    const SCRATCH: &str = SHOWCASE_WORKSPACE_IDS[1];

    #[derive(Default)]
    struct MemoryStore {
        workspaces: RefCell<StoredWorkspaces>,
        route: RefCell<Option<(String, Option<String>)>>,
        blobs: RefCell<BTreeMap<String, StoredBlobs>>,
        blob_dir: Option<std::path::PathBuf>,
        fail_blob: std::cell::Cell<bool>,
        blob_attempts: std::cell::Cell<usize>,
        writes: RefCell<Vec<(&'static str, String)>>,
        tabs: RefCell<BTreeMap<String, String>>,
        explorer_prefs: RefCell<BTreeMap<String, String>>,
    }

    impl LocalDocStore for MemoryStore {
        fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
            self.writes
                .borrow_mut()
                .push(("doc", workspace_id.to_owned()));
            let mut workspaces = self.workspaces.borrow_mut();
            let docs = workspaces.entry(workspace_id.to_owned()).or_default();
            docs.entry(doc_id.to_owned()).or_default().push(update);
        }

        fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
            if let Some(docs) = self.workspaces.borrow_mut().get_mut(workspace_id) {
                docs.remove(doc_id);
            }
        }

        fn load_blobs(&self, workspace_id: &str) -> StoredBlobs {
            if let Some(dir) = &self.blob_dir {
                let dir = dir.join(workspace_id);
                return match std::fs::read_dir(dir) {
                    Ok(entries) => entries
                        .map(|entry| {
                            let entry = entry.unwrap();
                            let bytes = std::fs::read(entry.path()).unwrap();
                            (entry.file_name().into_string().unwrap(), Arc::new(bytes))
                        })
                        .collect(),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        StoredBlobs::new()
                    }
                    Err(error) => panic!("{error}"),
                };
            }
            self.blobs
                .borrow()
                .get(workspace_id)
                .cloned()
                .unwrap_or_default()
        }

        fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> Result<()> {
            self.blob_attempts.set(self.blob_attempts.get() + 1);
            if self.fail_blob.get() && workspace_id == SHOWCASE_WORKSPACE_ID {
                anyhow::bail!("blob write failed");
            }
            self.writes
                .borrow_mut()
                .push(("blob", workspace_id.to_owned()));
            if let Some(dir) = &self.blob_dir {
                let dir = dir.join(workspace_id);
                std::fs::create_dir_all(&dir)?;
                std::fs::write(dir.join(blob_id), bytes)?;
                return Ok(());
            }
            self.blobs
                .borrow_mut()
                .entry(workspace_id.to_owned())
                .or_default()
                .insert(blob_id.to_owned(), Arc::new(bytes.to_vec()));
            Ok(())
        }

        fn clear_workspace_blobs(&self, workspace_id: &str) {
            self.blobs.borrow_mut().remove(workspace_id);
            self.workspaces.borrow_mut().remove(workspace_id);
            self.tabs.borrow_mut().remove(workspace_id);
            self.explorer_prefs.borrow_mut().remove(workspace_id);
            if let Some(dir) = &self.blob_dir {
                let _ = std::fs::remove_dir_all(dir.join(workspace_id));
            }
        }

        fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
            *self.route.borrow_mut() = Some((workspace_id.to_owned(), doc_id.map(str::to_owned)));
        }

        fn set_tabs(&self, workspace_id: &str, tabs: &str) {
            self.tabs
                .borrow_mut()
                .insert(workspace_id.to_owned(), tabs.to_owned());
        }

        fn tabs(&self, workspace_id: &str) -> Option<String> {
            self.tabs.borrow().get(workspace_id).cloned()
        }

        fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
            self.explorer_prefs
                .borrow_mut()
                .insert(workspace_id.to_owned(), prefs.to_owned());
        }

        fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
            self.explorer_prefs.borrow().get(workspace_id).cloned()
        }
    }

    impl MemoryStore {
        fn holds(&self, workspace_id: &str, doc_id: &str) -> bool {
            self.workspaces
                .borrow()
                .get(workspace_id)
                .is_some_and(|docs| docs.contains_key(doc_id))
        }
    }

    fn open(store: &MemoryStore) -> (DesktopAppState, Vec<(String, WorkspaceSession)>) {
        let stored = store.workspaces.borrow().clone();
        DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-01", NOW_MS).unwrap()
    }

    fn doc_ids(docs: Vec<&crate::DesktopDocMeta>) -> Vec<String> {
        let mut ids: Vec<_> = docs.into_iter().map(|d| d.id.clone()).collect();
        ids.sort();
        ids
    }

    /// Tag counts and the document count of each collection.
    fn organized(store: &DesktopDocStore) -> (Vec<(String, u32, usize)>, Vec<(String, usize)>) {
        let collections = store
            .collections
            .iter()
            .map(|c| (c.id.clone(), store.docs_for_collection(&c.id).len()))
            .collect();
        (store.all_tags_with_counts(), collections)
    }

    fn body_texts(store: &DesktopDocStore, doc_id: &str) -> Vec<String> {
        let root = store
            .get_doc(doc_id)
            .unwrap()
            .snapshot()
            .root
            .clone()
            .unwrap();
        root.walk()
            .filter_map(|n| match &n.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn web_sign_out_registers_the_copy_and_binds_its_writer_before_the_first_edit() {
        use crate::cloud::{
            AccountScope, CanonicalOrigin, CloudBinding, web_replica::web_sign_out_copy,
        };
        use affine_client::auth::AccountAccess;

        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let local = Rc::new(MemoryStore::default());
        let (mut state, sessions) = open(&local);
        state.store.workspaces.truncate(1);
        state.store.workspaces[0].kind = crate::WorkspaceKind::Cloud;
        let active = state.store.active_workspace().id.clone();
        let (_, source) = sessions.into_iter().find(|(id, _)| id == &active).unwrap();
        let copy = web_sign_out_copy(&source, Vec::new()).unwrap();
        let copy_id = copy.id.clone();
        for (id, frame) in &copy.docs {
            local.push_update(&copy_id, id, frame.clone());
        }
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.test").unwrap(),
            user_id: "test-user".into(),
        };
        let saved_doc = app.update(|cx| {
            cx.new(|cx| DesktopShellView::new(state, cx))
                .update(cx, |shell, cx| {
                    let writer = shell.bind_local_workspaces(Vec::new(), local.clone(), NOW_MS, cx);
                    shell
                        .cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    shell.cloud.binding = Some(CloudBinding {
                        scope: scope.clone(),
                        remote_id: active.clone(),
                        shell_id: active.clone(),
                        session: Arc::new(Mutex::new(source)),
                        editor_updates: Default::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                    });
                    shell.register_web_sign_out_copies(vec![copy]);
                    assert_eq!(shell.state.store.active_workspace().id, active);
                    let registry =
                        registry::decode_workspace_registry(&local.workspaces.borrow()).unwrap();
                    assert_eq!(
                        registry.iter().map(|ws| &ws.id).collect::<Vec<_>>(),
                        [&copy_id]
                    );

                    shell.cloud.access.insert(scope, AccountAccess::SignedOut);
                    shell.evacuate_cloud_workspace(cx);
                    assert_eq!(shell.state.store.active_workspace().id, copy_id);
                    assert!(shell.state.store.active_writer().is_some());
                    let doc = shell.state.create_new_doc(DocMode::Page);
                    shell
                        .state
                        .store
                        .append_paragraph(&doc, "First edit after sign-out", NOW_MS + 1)
                        .unwrap();
                    writer.save();
                    doc
                })
        });
        let (reopened, _) = open(&local);
        assert!(
            body_texts(&reopened.store, &saved_doc).contains(&"First edit after sign-out".into())
        );
    }

    #[test]
    fn local_store_reopens_the_pinned_tabs_split_views_and_selection_of_each_workspace() {
        use crate::split_view::{DesktopRoute, DocViewMode};

        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let mount = |local: &Rc<MemoryStore>| {
            let (state, sessions) = open(local);
            app.update(|cx| {
                cx.new(|cx| {
                    let mut shell = DesktopShellView::new(state, cx);
                    shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    shell
                })
            })
        };
        let tabs = |shell: &ui::Entity<DesktopShellView>| {
            app.update(|cx| {
                let state = &shell.read(cx).state;
                let split = &state.split;
                let tabs: Vec<_> = split.panes[0]
                    .tabs
                    .iter()
                    .map(|tab| {
                        let views = split.app_tab_split_panes(tab.id).len();
                        (tab.route.clone(), tab.mode, tab.pinned, views)
                    })
                    .collect();
                let workspace = state.store.active_workspace().id.clone();
                (
                    workspace,
                    tabs,
                    split.panes[0].active_tab,
                    split.active_pane,
                )
            })
        };
        let switch = |shell: &ui::Entity<DesktopShellView>, index: usize| {
            app.update(|cx| {
                shell.update(cx, |shell, _| {
                    shell.state.switch_workspace(index);
                    shell.save_local_workspaces();
                })
            });
        };
        let shell = mount(&local);
        // Pin tabs and split one in the second workspace, then return to the first.
        switch(&shell, 1);
        app.update(|cx| {
            shell.update(cx, |shell, _| {
                let scope = shell.state.current_scope();
                let split = &mut shell.state.split;
                let first = split.panes[0].tabs[0].id;
                for (route, mode) in [
                    (DesktopRoute::Tag("rust".into()), DocViewMode::Page),
                    (DesktopRoute::Trash, DocViewMode::Page),
                ] {
                    split.panes[0].push_tab(scope.clone(), route, mode);
                }
                split.sync_app_tab();
                let tag = split.panes[0].tabs[1].id;
                split.set_app_tab_pinned(first, true);
                split.set_app_tab_pinned(tag, true);
                split.open_all_docs_beside_app_tab(scope, split.panes[0].active_tab().id);
                split.focus_pane(1);
                shell.save_local_workspaces();
            });
        });
        let second = tabs(&shell);
        assert_eq!(second.1.iter().filter(|tab| tab.2).count(), 2);
        assert_eq!((second.2, second.3), (2, 1));
        assert_eq!(
            second.1[2],
            (DesktopRoute::Trash, DocViewMode::Page, false, 1)
        );
        let kept = local.tabs(&second.0);
        switch(&shell, 0);
        let first = tabs(&shell);

        // A new shell opens each workspace with its tabs and saves them unchanged.
        let shell = mount(&local);
        assert_eq!(tabs(&shell), first);
        switch(&shell, 1);
        assert_eq!(tabs(&shell), second);
        assert_eq!(local.tabs(&second.0), kept);

        // A route that this version does not know opens All Docs, a document that is gone
        // closes its tab, and the selection then starts at the first tab.
        local.tabs.borrow_mut().insert(
            first.0.clone(),
            r#"{"tabs":[{"pinned":true,"views":[{"kind":"favorites"}]},
                {"views":[{"kind":"doc","id":"doc-missing"}]},
                {"views":[{"kind":"folder","id":"f"},{"kind":"doc","id":"doc-sync"}]}],
                "active_tab":2,"active_pane":1}"#
                .to_owned(),
        );
        assert_eq!(
            tabs(&mount(&local)),
            (
                first.0,
                vec![
                    (DesktopRoute::AllDocs, DocViewMode::Page, true, 0),
                    (DesktopRoute::AllDocs, DocViewMode::Page, false, 1),
                ],
                0,
                0
            )
        );
    }

    #[test]
    fn favorites_of_each_kind_keep_their_order_across_reloads_from_the_user_table() {
        use affine_store::workspace_db::{FavoriteKind, FavoritePosition, FavoriteRef};

        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let (state, sessions) = open(&local);
        let shell = app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                shell
            })
        });
        let expected = app.update(|cx| {
            shell.update(cx, |view, _| {
                let store = &mut view.state.store;
                let tag = store.views().tags[0].definition.id.clone();
                let targets = [
                    FavoriteRef::new(FavoriteKind::Folder, "f-specs"),
                    FavoriteRef::new(FavoriteKind::Collection, store.collections[0].id.as_str()),
                    FavoriteRef::new(FavoriteKind::Tag, tag.as_str()),
                ];
                for target in &targets {
                    assert!(store.toggle_favorite_target(target));
                }
                let arch = FavoriteRef::new(FavoriteKind::Doc, "doc-arch");
                assert!(store.place_favorite(&arch, FavoritePosition::Before(&targets[2])));
                assert!(!store.toggle_favorite("doc-sync"));
                view.save_local_workspaces_if_changed();
                view.state.store.views().favorites.clone()
            })
        });
        assert_eq!(expected.len(), 4);
        assert!(local.holds(SHOWCASE_WORKSPACE_ID, "userdata$__local__$favorite"));

        let (reopened, _) = open(&local);
        assert_eq!(reopened.store.views().favorites, expected);
        assert!(!reopened.store.get_doc("doc-sync").unwrap().meta.is_favorite);

        // Earlier desktop builds used a different local user key.
        let table = local
            .workspaces
            .borrow_mut()
            .get_mut(SHOWCASE_WORKSPACE_ID)
            .unwrap()
            .remove("userdata$__local__$favorite")
            .unwrap();
        local
            .workspaces
            .borrow_mut()
            .get_mut(SHOWCASE_WORKSPACE_ID)
            .unwrap()
            .insert("userdata$local-user$favorite".into(), table);
        let (legacy, sessions) = open(&local);
        assert_eq!(legacy.store.views().favorites, expected);
        assert!(
            legacy
                .store
                .get_doc("userdata$local-user$favorite")
                .is_none()
        );
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(legacy, cx);
                shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                assert!(!shell.state.store.toggle_favorite("doc-arch"));
                shell.save_local_workspaces_if_changed();
                shell
            })
        });
        assert!(local.holds(SHOWCASE_WORKSPACE_ID, "userdata$__local__$favorite"));
        let expected: Vec<_> = expected
            .into_iter()
            .filter(|target| target.id != "doc-arch")
            .collect();
        let (cold, _) = open(&local);
        assert_eq!(cold.store.views().favorites, expected);
    }

    #[test]
    fn local_store_keeps_other_users_favorites_isolated_across_reopen() {
        use affine_store::workspace_db::{FavoriteKind, FavoritePosition, FavoriteRef};

        let local = Rc::new(MemoryStore::default());
        let seed = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let updates = seed.store.encode_local_workspace().unwrap();
        let table = UserdataTableName::Favorite;
        let own_id = table.local_doc_id(LOCAL_USER_ID);
        for update in updates {
            if update.doc_id != own_id {
                local.push_update(SHOWCASE_WORKSPACE_ID, &update.doc_id, update.update);
            }
        }
        let mut alice = WorkspaceDb::new(SHOWCASE_WORKSPACE_ID, "alice", 11);
        let alice_update = alice
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-arch"),
                FavoritePosition::First,
            )
            .unwrap()
            .unwrap();
        let alice_id = table.local_doc_id("alice");
        local.push_update(SHOWCASE_WORKSPACE_ID, &alice_id, alice_update.clone());

        let (state, sessions) = open(&local);
        assert!(state.store.views().favorites.is_empty());
        assert!(!state.store.get_doc("doc-arch").unwrap().meta.is_favorite);
        assert!(state.store.get_doc(&alice_id).is_none());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                assert!(shell.state.store.toggle_favorite("doc-sync"));
                shell.save_local_workspaces_if_changed();
                shell
            })
        });

        assert!(local.holds(SHOWCASE_WORKSPACE_ID, &own_id));
        let (cold, _) = open(&local);
        assert_eq!(
            cold.store.views().favorites,
            [FavoriteRef::new(FavoriteKind::Doc, "doc-sync")]
        );
        assert_eq!(
            local.workspaces.borrow()[SHOWCASE_WORKSPACE_ID][&alice_id],
            [alice_update]
        );
    }

    #[test]
    fn local_store_reopens_created_edited_trashed_deleted_and_organized_docs_of_each_workspace() {
        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let (state, sessions) = open(&local);
        let shell = app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                shell
            })
        });
        for id in SHOWCASE_WORKSPACE_IDS {
            assert!(local.holds(id, id), "binding writes the root of `{id}`");
        }

        let (page, board, folder, scratch, visible, trashed, tags) = app.update(|cx| {
            shell.update(cx, |view, _| {
                let state = &mut view.state;
                let page = state.create_new_doc(DocMode::Page);
                let now = state.logical_clock_ms;
                state
                    .store
                    .append_paragraph(&page, "Body kept across reloads", now)
                    .unwrap();
                assert!(state.store.rename_doc(&page, "Kept Page", now + 1));
                let board = state.create_new_doc(DocMode::Edgeless);
                assert!(state.store.toggle_favorite(&board));
                assert!(state.store.trash_doc("doc-sync", now + 2));
                assert!(state.store.permanently_delete_doc("doc-legacy-draft"));
                let folder = state.create_folder("Kept Folder", None);
                state.store.move_doc_to_folder(&page, Some(&folder));
                state.open_doc_in_active_pane(&page);
                let visible = doc_ids(state.store.visible_docs());
                let trashed = doc_ids(state.store.trashed_docs());
                let organized = organized(&state.store);
                view.save_local_workspaces_if_changed();
                assert!(local.holds(SHOWCASE_WORKSPACE_ID, &board));
                assert!(!local.holds(SHOWCASE_WORKSPACE_ID, "doc-legacy-draft"));

                view.state.switch_workspace(1);
                view.save_local_workspaces_if_changed();
                let state = &mut view.state;
                let scratch = state.create_new_doc(DocMode::Page);
                let now = state.logical_clock_ms;
                assert!(state.store.rename_doc(&scratch, "Scratch Note", now));
                view.save_local_workspaces_if_changed();
                (page, board, folder, scratch, visible, trashed, organized)
            })
        });
        assert_eq!(
            *local.route.borrow(),
            Some((SCRATCH.to_owned(), Some(scratch.clone())))
        );
        assert!(local.holds(SCRATCH, &scratch));

        let (mut reopened, _) = open(&local);
        let store = &reopened.store;
        assert_eq!(doc_ids(store.visible_docs()), visible);
        assert_eq!(doc_ids(store.trashed_docs()), trashed);
        assert_eq!(organized(store), tags);
        assert!(store.get_doc("doc-legacy-draft").is_none());
        assert!(store.get_doc(&scratch).is_none());
        let meta = |id: &str| &store.get_doc(id).unwrap().meta;
        assert_eq!(meta(&page).title, "Kept Page");
        assert!(body_texts(store, &page).contains(&"Body kept across reloads".to_owned()));
        assert_eq!(meta(&board).default_mode, DocMode::Edgeless);
        assert_eq!(meta("doc-board").default_mode, DocMode::Edgeless);
        assert!(meta(&board).is_favorite && meta("doc-arch").is_favorite);
        assert_eq!(
            meta("doc-journal-today").journal_date.as_deref(),
            Some("2026-12-01")
        );
        for (id, parent, data) in [
            (folder.as_str(), None, "Kept Folder"),
            ("f-desktop", Some("f-eng"), "Desktop Shell"),
            ("link-arch-1", Some("f-desktop"), "doc-arch"),
            ("", Some(folder.as_str()), page.as_str()),
        ] {
            assert!(
                store
                    .folder_rows
                    .iter()
                    .any(|r| (id.is_empty() || r.id == id)
                        && r.parent_id.as_deref() == parent
                        && r.data == data),
                "folder row `{id}` -> `{data}`"
            );
        }
        reopened.switch_workspace(1);
        let store = &reopened.store;
        assert_eq!(doc_ids(store.visible_docs()), vec![scratch.clone()]);
        assert_eq!(store.get_doc(&scratch).unwrap().meta.title, "Scratch Note");
    }

    #[cfg(not(target_family = "wasm"))]
    const MEDIA_PNG: &[u8; 196] =
        b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\
        \x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\
        \x89\x00\x00\x00\x72\x74\x45\x58\x74\x43\x6f\x6d\x6d\x65\x6e\x74\
        \x00\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\
        \x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\
        \x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\
        \x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\
        \x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\
        \x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\
        \x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x78\x9b\x17\x97\xf8\x00\
        \x00\x00\x0d\x49\x44\x41\x54\x78\x9c\x63\x90\x9c\x76\xe7\x3f\x00\
        \x04\xe2\x02\x8b\xdb\xa5\xf9\x31\x00\x00\x00\x00\x49\x45\x4e\x44\
        \xae\x42\x60\x82";

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn native_media_pickers_undo_replace_reopen_and_only_confirm_a_completed_save() {
        use std::fs;

        use playground::overlays::{AttachmentToolbarAction, OverlayEvent};

        use crate::editor_host::tests::open_test_shell;

        let root = std::env::temp_dir().join(format!("affine-media-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let local = Rc::new(MemoryStore {
            blob_dir: Some(root.join("blobs")),
            ..Default::default()
        });
        let sample = b"Sample attachment. Local simple test only.\n";
        let pdf = include_bytes!("../../../../../../tests/fixtures/lorem-ipsum.pdf");
        let files = [
            ("attachment", "Sample.txt", sample.as_slice()),
            ("image", "Photo.png", MEDIA_PNG.as_slice()),
            ("pdf", "Test.pdf", pdf.as_slice()),
        ];
        let mount = || {
            let (mut state, sessions) = open(&local);
            state.open_doc_in_active_pane("doc-sync");
            let (platform, app, shell, window) = open_test_shell(state, 1280, 800);
            app.update(|cx| {
                shell
                    .update(cx, |shell, _, cx| {
                        shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                        shell.state.open_doc_in_active_pane("doc-sync");
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            platform.run_until_parked();
            let editor = app.update(|cx| {
                shell
                    .update(cx, |shell, _, _| {
                        shell
                            .editor_host()
                            .pane_entity(shell.state.split.active().id)
                            .unwrap()
                    })
                    .unwrap()
            });
            (platform, app, shell, window, editor)
        };
        let media = |view: &playground::PlaygroundView| {
            view.page_snapshot()
                .unwrap()
                .block("note-sync")
                .unwrap()
                .children
                .iter()
                .filter_map(|block| match &block.content {
                    BlockContent::Attachment {
                        source_id,
                        name,
                        size,
                        mime_type,
                        embed,
                        ..
                    } => {
                        assert_eq!(*size as usize, view.document().blobs[source_id].len());
                        assert_eq!(*embed, name == "Test.pdf");
                        assert_eq!(
                            mime_type,
                            if name == "Test.pdf" {
                                "application/pdf"
                            } else {
                                "text/plain"
                            }
                        );
                        Some((block.id.clone(), name.clone(), source_id.clone()))
                    }
                    BlockContent::Image { source_id, .. } => {
                        Some((block.id.clone(), "Photo.png".to_string(), source_id.clone()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let saved = {
            let (platform, app, shell, window, editor) = mount();
            let dispatch = |event| {
                app.update(|cx| {
                    shell
                        .update(cx, |_, window, cx| {
                            editor.update(cx, |view, cx| view.dispatch_overlay(event, window, cx));
                        })
                        .unwrap();
                });
                window.request_frame();
                platform.run_until_parked();
            };
            let slash = |query: &str| {
                dispatch(OverlayEvent::OpenSlashMenu {
                    block_id: "p-sync".into(),
                    utf16_offset: 0,
                });
                dispatch(OverlayEvent::SetSlashQuery {
                    query: query.into(),
                    in_document: false,
                });
                platform.advance_clock(Duration::from_millis(320));
                window.request_frame();
                platform.run_until_parked();
                app.update(|cx| {
                    shell
                        .update(cx, |_, window, _| {
                            let id = format!("overlay.slash_menu.item.{query}");
                            assert!(window.frame_snapshot().elements.contains_key(&id), "{id}");
                        })
                        .unwrap();
                });
                let request = app.update(|cx| editor.read(cx).media_picker_request_id());
                let previous = request.get();
                dispatch(OverlayEvent::SlashExecute(0));
                assert_ne!(request.get(), previous, "/{query} must open the picker");
            };
            let sample_path = root.join("Sample.txt");
            fs::write(&sample_path, sample).unwrap();
            for case in ["cancel", "readonly", "navigate"] {
                let answer = platform.next_open_dialog();
                slash("attachment");
                match case {
                    "readonly" => app.update(|cx| {
                        editor.update(cx, |view, cx| {
                            view.set_readonly_immediate(true, cx);
                            view.set_readonly_immediate(false, cx);
                        })
                    }),
                    "navigate" => {
                        for id in ["doc-arch", "doc-sync"] {
                            app.update(|cx| {
                                shell
                                    .update(cx, |shell, _, cx| {
                                        shell.state.open_doc_in_active_pane(id);
                                        cx.notify();
                                    })
                                    .unwrap()
                            });
                            window.request_frame();
                            platform.run_until_parked();
                        }
                    }
                    _ => {}
                }
                answer
                    .send(Ok((case != "cancel").then(|| vec![sample_path.clone()])))
                    .unwrap();
                platform.run_until_parked();
                app.update(|cx| {
                    let view = editor.read(cx);
                    assert!(media(view).is_empty(), "{case}");
                    assert!(view.document().blobs.is_empty(), "{case}");
                });
            }
            for (query, name, bytes) in files {
                let path = root.join(name);
                fs::write(&path, bytes).unwrap();
                let answer = platform.next_open_dialog();
                slash(query);
                answer.send(Ok(Some(vec![path]))).unwrap();
                platform.run_until_parked();
                window.request_frame();
                platform.run_until_parked();
                let inserted = app.update(|cx| {
                    let view = editor.read(cx);
                    let blocks = media(view);
                    assert_eq!(blocks[0].1, name);
                    assert_eq!(view.document().blobs[&blocks[0].2].as_slice(), bytes);
                    blocks
                });
                for (redo, expected) in [(false, &inserted[1..]), (true, &inserted[..])] {
                    app.update(|cx| {
                        shell
                            .update(cx, |_, window, cx| {
                                editor.update(cx, |view, cx| {
                                    view.history(redo, window, cx).unwrap();
                                    assert_eq!(media(view), expected, "{query} redo={redo}");
                                });
                            })
                            .unwrap();
                    });
                    window.request_frame();
                    platform.run_until_parked();
                }
            }
            let before = app.update(|cx| media(editor.read(cx)));
            assert_eq!(before.len(), 3);
            let block_id = &before[2].0;
            for (name, bytes) in [
                ("Other.txt", b"other".as_slice()),
                ("Sample.txt", sample.as_slice()),
            ] {
                let path = root.join(name);
                fs::write(&path, bytes).unwrap();
                let answer = platform.next_open_dialog();
                dispatch(OverlayEvent::AttachmentToolbarAction {
                    block_id: block_id.clone(),
                    action: AttachmentToolbarAction::Replace,
                });
                answer.send(Ok(Some(vec![path]))).unwrap();
                platform.run_until_parked();
                app.update(|cx| {
                    let view = editor.read(cx);
                    let blocks = media(view);
                    assert_eq!(blocks.len(), 3);
                    assert_eq!(&blocks[2].0, block_id);
                    assert_eq!(blocks[2].1, name);
                    assert_eq!(view.document().blobs[&blocks[2].2].as_slice(), bytes);
                });
            }
            app.update(|cx| {
                shell
                    .update(cx, |shell, _, cx| shell.save_mounted_local_media(cx, true))
                    .unwrap()
            });
            before
        };
        let backup = {
            let (_, app, shell, _, editor) = mount();
            app.update(|cx| {
                let view = editor.read(cx);
                assert_eq!(media(view), saved);
                for ((_, _, source), (_, _, bytes)) in saved.iter().rev().zip(files) {
                    assert_eq!(view.document().blobs[source].as_slice(), bytes);
                }
                shell
                    .update(cx, |shell, _, _| {
                        let blobs = shell
                            .editor_host()
                            .workspace_blobs_snapshot(SHOWCASE_WORKSPACE_ID);
                        shell
                            .state
                            .store
                            .export_workspace_backup_with_blobs(&blobs, NOW_MS)
                            .unwrap()
                            .bytes
                    })
                    .unwrap()
            })
        };
        let path = root.join("backup.affine");
        fs::write(&path, &backup).unwrap();
        for (route, result) in [
            ("stay", "cancel"),
            ("stay", "error"),
            ("stay", "save"),
            ("hide", "save"),
            ("hide", "error"),
            ("switch", "error"),
            ("switch", "save"),
            ("back", "error"),
            ("unhide", "save"),
        ] {
            let (store, _) = DesktopDocStore::open_sqlite_file(&path).unwrap();
            let mut state =
                DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, "2026-12-01");
            state.open_doc_in_active_pane("doc-sync");
            let (platform, app, shell, window) = open_test_shell(state, 1280, 800);
            window.request_frame();
            platform.run_until_parked();
            let editor = app.update(|cx| {
                shell
                    .update(cx, |shell, _, cx| {
                        let editor = shell
                            .editor_host()
                            .pane_entity(shell.state.split.active().id)
                            .unwrap();
                        let view = editor.read(cx);
                        assert!(view.page_readonly());
                        assert_eq!(media(view), saved);
                        assert_eq!(view.document().blobs.len(), saved.len());
                        assert_eq!(view.document().blobs.last_seq(), 0);
                        editor
                    })
                    .unwrap()
            });
            let toast = || {
                app.update(|cx| {
                    editor
                        .read(cx)
                        .overlays()
                        .context_toast_message()
                        .map(str::to_owned)
                })
            };
            let answer = platform.next_save_dialog();
            app.update(|cx| {
                shell
                    .update(cx, |_, window, cx| {
                        editor.update(cx, |view, cx| {
                            view.dispatch_overlay(
                                OverlayEvent::AttachmentToolbarAction {
                                    block_id: saved[2].0.clone(),
                                    action: AttachmentToolbarAction::Download,
                                },
                                window,
                                cx,
                            );
                        });
                    })
                    .unwrap()
            });
            platform.run_until_parked();
            assert_eq!(toast(), None);
            let navigate = |doc: Option<&str>| {
                app.update(|cx| {
                    shell
                        .update(cx, |shell, _, cx| {
                            if let Some(id) = doc {
                                shell.state.open_doc_in_active_pane(id);
                            } else {
                                shell.state.navigate_active_pane(DesktopRoute::AllDocs);
                            }
                            cx.notify();
                        })
                        .unwrap();
                });
                window.request_frame();
                platform.run_until_parked();
                app.update(|cx| {
                    shell
                        .update(cx, |shell, _, _| {
                            assert_eq!(shell.state.split.active().active_route().doc_id(), doc);
                        })
                        .unwrap();
                });
            };
            match route {
                "hide" | "unhide" => navigate(None),
                "switch" | "back" => navigate(Some("doc-arch")),
                _ => {}
            }
            if matches!(route, "back" | "unhide") {
                navigate(Some("doc-sync"));
            }
            let output = root.join(format!("{route}-{result}.txt"));
            let destination = match result {
                "save" => Some(output.clone()),
                "error" => Some(root.clone()),
                _ => None,
            };
            answer.send(Ok(destination)).unwrap();
            platform.run_until_parked();
            let prompt = app.update(|cx| {
                shell
                    .update(cx, |_, window, _| window.has_active_prompt())
                    .unwrap()
            });
            assert_eq!(
                prompt,
                route == "stay" && result == "error",
                "{route} {result}"
            );
            assert_eq!(
                toast().as_deref(),
                (route == "stay" && result == "save").then_some("File downloaded"),
                "{route} {result}"
            );
            assert_eq!(output.exists(), result == "save");
            if result == "save" {
                assert_eq!(fs::read(output).unwrap(), sample);
            }
        }
        assert_eq!(fs::read(&path).unwrap(), backup);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn peek_image_waits_for_flush_after_a_failed_write_and_reopens_with_workspace_local_bytes() {
        use playground::overlays::{SharedNoteBlockItem, SharedNoteBlockKind};

        use crate::editor_host::tests::open_test_shell;

        const DOC: &str = "doc-arch";
        const IMAGE: &str = "share-image-live";
        let local = Rc::new(MemoryStore::default());
        assert_eq!(image::load_from_memory(MEDIA_PNG).unwrap().width(), 1);
        let (source, scratch) = {
            let (mut state, sessions) = open(&local);
            state.open_doc_in_split(DOC);
            let (platform, app, window, headless) = open_test_shell(state, 1280, 800);
            let (bound, scratch) = app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| {
                        let bound =
                            shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                        shell.state.switch_workspace(1);
                        shell.save_local_workspaces();
                        let scratch = shell.state.create_new_doc(DocMode::Page);
                        shell.state.switch_workspace(0);
                        shell.state.open_peek_view(DOC);
                        shell.save_local_workspaces();
                        cx.notify();
                        (bound, scratch)
                    })
                    .unwrap()
            });
            headless.request_frame();
            platform.run_until_parked();

            local.fail_blob.set(true);
            let source = app.update(|cx| {
                window
                    .update(cx, |shell, window, cx| {
                        let peek = shell.editor_host().peek_entity().unwrap();
                        let source = peek.update(cx, |view, cx| {
                            let items = [SharedNoteBlockItem {
                                queue_id: "image".into(),
                                share_id: "image".into(),
                                spec: SharedNoteBlockKind::Image {
                                    caption: String::new(),
                                    bytes: MEDIA_PNG.to_vec(),
                                },
                            }];
                            assert_eq!(
                                view.append_shared_blocks_preserving_selection(
                                    &items,
                                    NOW_MS.cast_unsigned(),
                                    window,
                                    cx,
                                ),
                                ["image"]
                            );
                            let snapshot = view.page_snapshot().unwrap();
                            let BlockContent::Image { source_id, .. } =
                                &snapshot.block(IMAGE).unwrap().content
                            else {
                                panic!("expected an image");
                            };
                            source_id.clone()
                        });
                        shell.sync_editors(cx);
                        for pane in &shell.state.split.panes {
                            let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                            assert_eq!(
                                editor.read(cx).document().blobs[&source].as_slice(),
                                MEDIA_PNG
                            );
                        }
                        source
                    })
                    .unwrap()
            });
            bound.record_blob(SCRATCH, source.clone(), Arc::new(vec![7]));
            platform.advance_clock(DesktopShellView::LOCAL_SAVE_INTERVAL);
            platform.run_until_parked();
            assert_eq!(
                local.blob_attempts.get(),
                2,
                "one attempt in each workspace"
            );
            for _ in 0..4 {
                platform.advance_clock(DesktopShellView::LOCAL_SAVE_INTERVAL);
                platform.run_until_parked();
            }
            assert_eq!(local.blob_attempts.get(), 2, "no attempts on idle ticks");
            assert!(local.load_blobs(SHOWCASE_WORKSPACE_ID).is_empty());
            let (first, _) = open(&local);
            assert!(
                first
                    .store
                    .get_doc(DOC)
                    .unwrap()
                    .snapshot()
                    .block(IMAGE)
                    .is_none()
            );

            local.writes.borrow_mut().clear();
            local.fail_blob.set(false);
            bound.record_blob(SCRATCH, source.clone(), Arc::new(vec![8]));
            app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| shell.save_mounted_local_media(cx, true))
                    .unwrap();
            });
            let writes = local.writes.borrow();
            let showcase: Vec<_> = writes
                .iter()
                .filter(|(_, workspace)| workspace == SHOWCASE_WORKSPACE_ID)
                .map(|(kind, _)| *kind)
                .collect();
            let Some(("blob", docs)) = showcase.split_first().map(|(first, docs)| (*first, docs))
            else {
                panic!("the blob must commit first: {showcase:?}");
            };
            assert!(!docs.is_empty());
            assert!(docs.iter().all(|kind| *kind == "doc"));
            (source, scratch)
        };

        let (state, sessions) = open(&local);
        let (platform, app, window, headless) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                })
                .unwrap();
        });
        let pump = || {
            headless.request_frame();
            platform.run_until_parked();
        };
        pump();
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let editor = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    let view = editor.read(cx);
                    let snapshot = view.page_snapshot().unwrap();
                    let BlockContent::Image { source_id, .. } =
                        &snapshot.block(IMAGE).unwrap().content
                    else {
                        panic!("expected the saved image");
                    };
                    assert_eq!(source_id, &source);
                    assert_eq!(view.document().blobs[&source].as_slice(), MEDIA_PNG);

                    shell.state.switch_workspace(1);
                    shell.state.open_doc_in_active_pane(&scratch);
                    cx.notify();
                })
                .unwrap();
        });
        pump();
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let editor = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    assert_eq!(editor.read(cx).document().blobs[&source].as_slice(), [8]);
                })
                .unwrap();
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn first_pane_mount_has_all_stored_workspace_media() {
        use crate::{editor_host::tests::open_test_shell, split_view::DocViewMode};

        let local = Rc::new(MemoryStore::default());
        local
            .put_blob(SHOWCASE_WORKSPACE_ID, "first", &[1, 2])
            .unwrap();
        local
            .put_blob(SHOWCASE_WORKSPACE_ID, "second", &[3, 4])
            .unwrap();
        let (state, sessions) = open(&local);
        let (_, app, window, _) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    shell.state.open_doc_in_split("doc-arch");
                    let editor = shell
                        .editor_host
                        .ensure_pane_editor(
                            shell.state.split.active().id,
                            "doc-arch",
                            DocViewMode::Page,
                            ThemeMode::Light,
                            false,
                            0.0,
                            0.0,
                            640.0,
                            800.0,
                            &mut shell.state.store,
                            cx,
                        )
                        .unwrap();
                    let blobs = &editor.read(cx).document().blobs;
                    let stored = local.load_blobs(SHOWCASE_WORKSPACE_ID);
                    assert_eq!(blobs.len(), stored.len());
                    for (source, bytes) in stored {
                        assert!(Arc::ptr_eq(&blobs[&source], &bytes));
                    }
                })
                .unwrap();
        });
        assert_eq!(local.blob_attempts.get(), 2);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn closing_new_split_in_same_turn_saves_media_on_timer_and_cold_reopen() {
        use crate::{editor_host::tests::open_test_shell, split_view::DocViewMode};

        const DOC: &str = "doc-arch";
        const SOURCE: &str = "same-turn-upload";
        const BYTES: &[u8] = &[4, 2, 7];

        let local = Rc::new(MemoryStore::default());
        {
            let (mut state, sessions) = open(&local);
            state.navigate_active_pane(crate::split_view::DesktopRoute::AllDocs);
            let (platform, app, window, _) = open_test_shell(state, 1280, 800);
            app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| {
                        shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    })
                    .unwrap();
            });
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |shell, window, cx| {
                        shell.state.open_doc_in_split(DOC);
                        let pane_index = shell.state.split.active_pane;
                        let pane_id = shell.state.split.active().id;
                        let editor = shell
                            .editor_host
                            .ensure_pane_editor(
                                pane_id,
                                DOC,
                                DocViewMode::Page,
                                ThemeMode::Light,
                                false,
                                0.0,
                                0.0,
                                640.0,
                                800.0,
                                &mut shell.state.store,
                                cx,
                            )
                            .unwrap();
                        editor.update(cx, |editor, cx| {
                            editor.edit_document(cx, |doc| {
                                doc.blobs.insert(SOURCE.into(), Arc::new(BYTES.to_vec()));
                            });
                        });
                        assert!(shell.state.split.close_pane(pane_index));
                        let _ = ui::Render::render(shell, window, cx);
                        assert!(shell.editor_host.pane_entity(pane_id).is_none());
                    })
                    .unwrap();
            });
            assert!(local.load_blobs(SHOWCASE_WORKSPACE_ID).is_empty());
            platform.advance_clock(DesktopShellView::LOCAL_SAVE_INTERVAL);
            platform.run_until_parked();
            assert_eq!(
                local.load_blobs(SHOWCASE_WORKSPACE_ID)[SOURCE].as_slice(),
                BYTES
            );
        }

        let (state, sessions) = open(&local);
        let (_, app, window, _) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    let editor = shell
                        .editor_host
                        .ensure_pane_editor(
                            shell.state.split.active().id,
                            DOC,
                            DocViewMode::Page,
                            ThemeMode::Light,
                            false,
                            0.0,
                            0.0,
                            1280.0,
                            800.0,
                            &mut shell.state.store,
                            cx,
                        )
                        .unwrap();
                    assert_eq!(editor.read(cx).document().blobs[SOURCE].as_slice(), BYTES);
                })
                .unwrap();
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn flush_in_the_turn_of_an_editor_edit_stores_the_edit_for_cold_reopen() {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

        use crate::{editor_host::tests::open_test_shell, split_view::DocViewMode};

        const DOC: &str = "doc-arch";
        const BODY: &str = "Typed right before the page unloads";

        let local = Rc::new(MemoryStore::default());
        let (state, sessions) = open(&local);
        let (_, app, window, _) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    let editor = shell
                        .editor_host
                        .ensure_pane_editor(
                            shell.state.split.active().id,
                            DOC,
                            DocViewMode::Page,
                            ThemeMode::Light,
                            false,
                            0.0,
                            0.0,
                            1280.0,
                            800.0,
                            &mut shell.state.store,
                            cx,
                        )
                        .unwrap();
                    editor.update(cx, |editor, cx| {
                        editor.edit_document(cx, |doc| {
                            let page = doc.workspace.page_mut(DOC).unwrap();
                            let note = page
                                .read_page_snapshot()
                                .unwrap()
                                .root
                                .unwrap()
                                .walk()
                                .find(|node| matches!(node.content, BlockContent::Note { .. }))
                                .unwrap()
                                .id
                                .clone();
                            page.add_block(
                                "flushed-paragraph",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: BODY.into(),
                                },
                                Some(&note),
                                None,
                                9_000_000,
                            )
                            .unwrap();
                        });
                    });
                    // No editor observer has run yet in this turn.
                    shell.save_mounted_local_media(cx, true);
                })
                .unwrap();
        });

        let (reopened, _) = open(&local);
        assert!(body_texts(&reopened.store, DOC).contains(&BODY.to_owned()));
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn same_source_replacement_updates_both_panes_and_survives_cold_reopen() {
        use crate::editor_host::tests::open_test_shell;

        const DOC: &str = "doc-arch";
        const SOURCE: &str = "peer-media";
        const OLD: &[u8] = &[1, 2, 3];
        const FIRST: &[u8] = &[4, 5, 6];
        const LAST: &[u8] = &[3, 2, 1];
        const GAP: Duration = Duration::from_millis(12);

        for (first, second) in [(0, 1), (1, 0)] {
            let local = Rc::new(MemoryStore::default());
            local.put_blob(SHOWCASE_WORKSPACE_ID, SOURCE, OLD).unwrap();
            {
                let (state, sessions) = open(&local);
                let (platform, app, window, headless) = open_test_shell(state, 1280, 800);
                let frame = || {
                    headless.request_frame();
                    platform.run_until_parked();
                };
                app.update(|cx| {
                    window
                        .update(cx, |shell, _, cx| {
                            shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                        })
                        .unwrap();
                });
                frame();
                app.update(|cx| {
                    window
                        .update(cx, |shell, _, cx| {
                            shell.state.open_doc_in_split(DOC);
                            cx.notify();
                        })
                        .unwrap();
                });
                frame();

                for (index, bytes) in [(first, FIRST), (second, LAST)] {
                    app.update(|cx| {
                        window
                            .update(cx, |shell, _, cx| {
                                let pane = &shell.state.split.panes[index];
                                let editor = shell.editor_host.pane_entity(pane.id).unwrap();
                                editor.update(cx, |editor, cx| {
                                    editor.edit_document(cx, |doc| {
                                        doc.blobs.insert(SOURCE.into(), Arc::new(bytes.to_vec()));
                                    });
                                });
                                shell.sync_editors(cx);
                            })
                            .unwrap();
                    });
                    frame();
                    assert_eq!(
                        local.load_blobs(SHOWCASE_WORKSPACE_ID)[SOURCE].as_slice(),
                        OLD
                    );
                    if index == first {
                        platform.advance_clock(GAP);
                    }
                }
                platform.advance_clock(DesktopShellView::LOCAL_SAVE_INTERVAL - GAP);
                platform.run_until_parked();
                assert_eq!(
                    local.load_blobs(SHOWCASE_WORKSPACE_ID)[SOURCE].as_slice(),
                    LAST,
                    "persisted after {first} then {second}"
                );
                assert_eq!(local.blob_attempts.get(), 2, "one seed and one timer write");
                app.update(|cx| {
                    window
                        .update(cx, |shell, window, cx| {
                            for editor in mounted_editors(shell) {
                                assert_eq!(
                                    editor.read(cx).document().blobs[SOURCE].as_slice(),
                                    LAST
                                );
                            }
                            window.remove_window();
                        })
                        .unwrap();
                });
            }

            let (mut state, sessions) = open(&local);
            state.open_doc_in_split(DOC);
            let (platform, app, window, headless) = open_test_shell(state, 1280, 800);
            app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| {
                        shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| {
                        let editors = mounted_editors(shell);
                        assert_eq!(editors.len(), 2);
                        for editor in editors {
                            assert_eq!(editor.read(cx).document().blobs[SOURCE].as_slice(), LAST);
                        }
                    })
                    .unwrap();
            });
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn same_turn_media_writes_use_the_last_writer_in_panes_peek_and_local_storage() {
        use crate::editor_host::tests::open_test_shell;

        const DOC: &str = "doc-arch";
        const SOURCE: &str = "same-turn-peer-media";
        const FIRST: &[u8] = &[1];
        const LAST: &[u8] = &[2];
        const PEEK: usize = 2;

        let root = std::env::temp_dir().join(format!(
            "affine-desktop-same-turn-blobs-{}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        for (first, last) in [(PEEK, 0), (0, PEEK), (0, 1), (1, 0)] {
            let blob_dir = root.join(format!("{first}-{last}"));
            let open_store = || {
                Rc::new(MemoryStore {
                    blob_dir: Some(blob_dir.clone()),
                    ..MemoryStore::default()
                })
            };
            let open_shell = |local: Rc<MemoryStore>| {
                let (mut state, sessions) = open(&local);
                state.open_doc_in_split(DOC);
                state.open_peek_view(DOC);
                let (platform, app, window, headless) = open_test_shell(state, 1280, 800);
                app.update(|cx| {
                    window
                        .update(cx, |shell, _, cx| {
                            shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                        })
                        .unwrap();
                });
                headless.request_frame();
                platform.run_until_parked();
                (platform, app, window)
            };
            let assert_editors = |shell: &DesktopShellView, cx: &ui::App| {
                let editors = mounted_editors(shell);
                assert_eq!(editors.len(), 3);
                for (index, editor) in editors.iter().enumerate() {
                    assert_eq!(
                        editor.read(cx).document().blobs[SOURCE].as_slice(),
                        LAST,
                        "editor {index} after writes from {first} then {last}"
                    );
                }
            };

            {
                let local = open_store();
                let (platform, app, window) = open_shell(local.clone());
                app.update(|cx| {
                    window
                        .update(cx, |shell, _, cx| {
                            let editors = mounted_editors(shell);
                            assert_eq!(editors.len(), 3);
                            for (index, bytes) in [(first, FIRST), (last, LAST)] {
                                editors[index].update(cx, |editor, cx| {
                                    editor.edit_document(cx, |doc| {
                                        doc.blobs.insert(SOURCE.into(), Arc::new(bytes.to_vec()));
                                    });
                                });
                            }
                        })
                        .unwrap();
                });
                platform.advance_clock(DesktopShellView::LOCAL_SAVE_INTERVAL);
                platform.run_until_parked();
                assert_eq!(
                    std::fs::read(blob_dir.join(SHOWCASE_WORKSPACE_ID).join(SOURCE)).unwrap(),
                    LAST,
                    "stored bytes after writes from {first} then {last}"
                );
                assert_eq!(local.blob_attempts.get(), 1);
                app.update(|cx| {
                    window
                        .update(cx, |shell, window, cx| {
                            assert_editors(shell, cx);
                            window.remove_window();
                        })
                        .unwrap();
                });
            }

            let (_, app, window) = open_shell(open_store());
            app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| assert_editors(shell, cx))
                    .unwrap();
            });
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn read_only_sqlite_workspace_never_binds_a_local_writer() {
        let path = std::env::temp_dir().join(format!(
            "affine-desktop-readonly-blobs-{}.affine",
            std::process::id()
        ));
        {
            let storage =
                affine_store::sqlite::SqliteDocStorage::new(path.to_string_lossy().into_owned());
            storage.connect().await.unwrap();
            storage.set_space_id(SHOWCASE_WORKSPACE_ID).await.unwrap();
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
            let root = state
                .store
                .directory
                .db()
                .root()
                .encode_update_v1()
                .unwrap();
            storage
                .push_update(SHOWCASE_WORKSPACE_ID, &root, NOW_MS)
                .await
                .unwrap();
        }
        let original = std::fs::read(&path).unwrap();
        let (store, _) = DesktopDocStore::open_sqlite_file(&path).unwrap();
        assert!(store.is_readonly_sqlite());
        let state =
            DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, "2026-12-01");
        let local = Rc::new(MemoryStore::default());
        let (_, sessions) = open(&local);
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                bound.record_blob(
                    SHOWCASE_WORKSPACE_ID,
                    "image".into(),
                    Arc::new(MEDIA_PNG.to_vec()),
                );
                bound.save();
                shell
            });
        });
        drop(app);
        assert!(local.workspaces.borrow().is_empty());
        assert!(local.blobs.borrow().is_empty());
        assert!(local.route.borrow().is_none());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn cold_url_opens_live_trashed_and_missing_docs_of_its_workspace() {
        use crate::{split_view::DesktopRoute, wasm_entry::WebDesktopMountOptions};

        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let (state, sessions) = open(&local);
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                for id in ["doc-arch", "doc-sync"] {
                    assert!(shell.state.store.trash_doc(id, NOW_MS + 1));
                }
                bound.save();
                shell
            });
        });
        let stored = local.workspaces.borrow();
        // The link of a workspace opens its document, as in `0.27.5`. A trashed document opens
        // read-only. A document that the workspace does not hold shows `DocNotFound`.
        for (workspace, doc) in [
            (SHOWCASE_WORKSPACE_ID, "doc-sync"),
            (SHOWCASE_WORKSPACE_ID, "doc-arch"),
            (SHOWCASE_WORKSPACE_ID, "missing"),
            (SHOWCASE_WORKSPACE_ID, "doc-board"),
            (SCRATCH, "doc-board"),
        ] {
            let options = WebDesktopMountOptions {
                initial_workspace_id: Some(workspace.into()),
                initial_doc_id: Some(doc.into()),
                split_view: true,
                ..Default::default()
            };
            let (state, _) = options.build_state(Some(&stored), NOW_MS + 2).unwrap();
            assert_eq!(state.store.active_workspace().id, workspace);
            for pane in &state.split.panes {
                assert_eq!(pane.active_route(), &DesktopRoute::Doc(doc.into()), "{doc}");
            }
        }
    }

    #[test]
    fn two_first_opens_of_an_empty_store_reopen_with_the_documents_and_counts_of_one_seed() {
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        // Each tab reads the empty store, seeds every workspace, and writes it.
        let first_open = || {
            let local = Rc::new(MemoryStore::default());
            let (state, sessions) = open(&local);
            app.update(|cx| {
                cx.new(|cx| {
                    let mut shell = DesktopShellView::new(state, cx);
                    shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    shell
                })
            });
            local
        };
        let tabs = [first_open(), first_open()];
        let (single, _) = open(&tabs[0]);
        let sidebar = |store: &DesktopDocStore| {
            (
                doc_ids(store.visible_docs()),
                doc_ids(store.favorite_docs()),
                doc_ids(store.journal_docs()),
                doc_ids(store.trashed_docs()),
                organized(store),
                store.folder_rows.len(),
            )
        };
        let seeded = sidebar(&single.store);
        let (tags, collections) = &seeded.4;
        let tag = |name: &str| tags.iter().find(|t| t.0 == name).map(|t| t.2);
        assert_eq!((tag("architecture"), tag("design")), (Some(2), Some(1)));
        assert_eq!(
            *collections,
            [
                ("col-rust-core".to_owned(), 2),
                ("col-whiteboards".to_owned(), 1)
            ]
        );
        assert_eq!((seeded.0.len(), seeded.2.len(), seeded.3.len()), (4, 1, 1));
        for order in [[0, 1], [1, 0]] {
            let both = MemoryStore::default();
            for tab in order.map(|i| &tabs[i]) {
                for (workspace_id, docs) in tab.workspaces.borrow().iter() {
                    for (doc_id, frames) in docs {
                        for frame in frames {
                            both.push_update(workspace_id, doc_id, frame.clone());
                        }
                    }
                }
            }
            let (mut reopened, _) = open(&both);
            assert_eq!(sidebar(&reopened.store), seeded, "{order:?}");
            reopened.switch_workspace(1);
            assert!(reopened.store.visible_docs().is_empty(), "{order:?}");
        }
    }

    #[test]
    fn paused_media_write_holds_merged_doc_edits_until_a_flush_while_another_workspace_saves() {
        const DOC: &str = "doc-arch";
        const EDITS: usize = 512;
        const SAMPLE: usize = 64;
        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let (state, sessions) = open(&local);
        let frames = |workspace: &str, doc: &str| {
            local.workspaces.borrow()[workspace]
                .get(doc)
                .map_or(0, Vec::len)
        };
        let lines: Vec<String> = (0..EDITS).map(|i| format!("Paused line {i}")).collect();
        let image = Arc::new(vec![9; 8]);
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                let stored_frames = frames(SHOWCASE_WORKSPACE_ID, DOC);
                local.fail_blob.set(true);
                bound.record_blob(SHOWCASE_WORKSPACE_ID, "image".into(), image.clone());
                shell.save_local_workspaces();
                assert_eq!(local.blob_attempts.get(), 1);

                let mut first = Duration::ZERO;
                let mut last = Duration::ZERO;
                let mut first_bytes = 0;
                let mut last_bytes = 0;
                for (i, line) in lines.iter().enumerate() {
                    let now = shell.state.logical_clock_ms + i as i64;
                    assert!(shell.state.store.append_paragraph(DOC, line, now).is_some());
                    MERGE_WORK.set((0, 0));
                    let started = ui::clock_now();
                    shell.save_local_workspaces();
                    let elapsed = started.elapsed();
                    let (_, bytes) = MERGE_WORK.get();
                    if i < SAMPLE {
                        first += elapsed;
                        first_bytes += bytes;
                    } else if i >= EDITS - SAMPLE {
                        last += elapsed;
                        last_bytes += bytes;
                    }
                    let sessions = bound.sessions.borrow();
                    let deferred = sessions[SHOWCASE_WORKSPACE_ID].deferred.borrow();
                    let doc = deferred.iter().find(|doc| doc.doc_id == DOC).unwrap();
                    assert!(doc.updates.len() <= 9, "edit {}", i + 1);
                }
                eprintln!(
                    "Paused saves, first and last {SAMPLE}: {} and {} ms, {first_bytes} and {last_bytes} merge input bytes",
                    first.as_millis(),
                    last.as_millis()
                );
                // The final sample includes the carry through all nine levels.
                assert!(first_bytes > 0 && last_bytes <= 5 * first_bytes);
                assert!(shell.state.store.permanently_delete_doc("doc-legacy-draft"));
                shell.save_local_workspaces();
                assert_eq!(local.blob_attempts.get(), 1, "doc edits never retry media");
                assert_eq!(frames(SHOWCASE_WORKSPACE_ID, DOC), stored_frames);
                assert!(local.holds(SHOWCASE_WORKSPACE_ID, "doc-legacy-draft"));
                {
                    let sessions = bound.sessions.borrow();
                    let deferred = sessions[SHOWCASE_WORKSPACE_ID].deferred.borrow();
                    let ids: Vec<_> = deferred.iter().map(|doc| doc.doc_id.as_str()).collect();
                    assert!(ids.contains(&DOC), "{ids:?}");
                    for doc in deferred.iter() {
                        assert_eq!(ids.iter().filter(|id| **id == doc.doc_id).count(), 1);
                        assert!(doc.updates.len() <= 1, "`{}` is merged", doc.doc_id);
                    }
                }

                shell.state.switch_workspace(1);
                shell.save_local_workspaces();
                let scratch = shell.state.create_new_doc(DocMode::Page);
                shell.save_local_workspaces();
                assert!(local.holds(SCRATCH, &scratch), "a healthy workspace saves");
                assert_eq!(local.blob_attempts.get(), 1);

                local.fail_blob.set(false);
                bound.save();
                assert_eq!(local.blob_attempts.get(), 2);
                assert_eq!(local.load_blobs(SHOWCASE_WORKSPACE_ID)["image"], image);
                assert_eq!(frames(SHOWCASE_WORKSPACE_ID, DOC), stored_frames + 1);
                assert!(!local.holds(SHOWCASE_WORKSPACE_ID, "doc-legacy-draft"));
                assert!(
                    bound.sessions.borrow()[SHOWCASE_WORKSPACE_ID]
                        .deferred
                        .borrow()
                        .is_empty()
                );
                shell
            })
        });
        assert_eq!(Arc::strong_count(&image), 1, "submitted media is not held");

        let (reopened, _) = open(&local);
        let texts = body_texts(&reopened.store, DOC);
        assert!(texts.ends_with(&lines));
        assert!(reopened.store.get_doc("doc-legacy-draft").is_none());
    }

    #[test]
    fn host_save_keeps_edit_dates_for_the_next_shell_batch_and_uses_wall_time() {
        let local = Rc::new(MemoryStore::default());
        let (mut state, sessions) = open(&local);
        let time = Rc::new(Cell::new(NOW_MS));
        let clock = time.clone();
        state.set_wall_clock(Rc::new(move || clock.get()));
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                let store = &mut shell.state.store;
                let id = store.open_or_create_journal("1999-01-02", 42);
                let read = || {
                    let sessions = bound.sessions.borrow();
                    let session = sessions[SHOWCASE_WORKSPACE_ID].session.lock().unwrap();
                    let row = session
                        .directory()
                        .lock_directory()
                        .db()
                        .root()
                        .get_page(&id)
                        .unwrap()
                        .unwrap();
                    row.updated_date_ms
                };
                assert_eq!(read(), Some(NOW_MS));
                time.set(NOW_MS + 1);
                assert!(store.rename_doc(&id, "daily", 43));
                assert_eq!(read(), Some(NOW_MS + 1));
                bound.save();
                bound.save();
                let batch = bound.save_queued(false);
                assert_eq!(batch.len(), 1);
                assert_eq!(batch[SHOWCASE_WORKSPACE_ID], [(id, NOW_MS + 1)]);
                assert!(bound.save_queued(true).is_empty());
                shell
            })
        });
    }

    #[test]
    fn healthy_workspace_saves_one_batch_of_256_updates_without_merging() {
        const DOC: &str = "doc-arch";
        const EDITS: usize = 256;
        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let (state, sessions) = open(&local);
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                let stored_frames = local.workspaces.borrow()[SHOWCASE_WORKSPACE_ID][DOC].len();
                for i in 0..EDITS {
                    let now = shell.state.logical_clock_ms + i as i64;
                    assert!(
                        shell
                            .state
                            .store
                            .append_paragraph(DOC, &format!("Healthy line {i}"), now)
                            .is_some()
                    );
                }
                MERGE_WORK.set((0, 0));
                let started = ui::clock_now();
                shell.save_local_workspaces();
                eprintln!(
                    "Healthy save of {EDITS} edits: {} ms",
                    started.elapsed().as_millis()
                );
                assert_eq!(MERGE_WORK.get(), (0, 0));
                assert_eq!(
                    local.workspaces.borrow()[SHOWCASE_WORKSPACE_ID][DOC].len(),
                    stored_frames + EDITS
                );
                assert!(
                    bound.sessions.borrow()[SHOWCASE_WORKSPACE_ID]
                        .deferred
                        .borrow()
                        .is_empty()
                );
                shell
            })
        });
    }

    #[test]
    fn deferred_doc_writes_merge_per_doc_and_keep_deletions_before_later_updates() {
        use y_octo::{Doc, DocOptions};

        let update = |client: u64, text: &str| {
            let doc = Doc::with_options(DocOptions::from_identity(client, String::new()));
            doc.get_or_create_text("content")
                .unwrap()
                .insert(0, text)
                .unwrap();
            doc.encode_update_v1().unwrap()
        };
        let (a1, a2, a3, b1) = (
            update(1, "a1"),
            update(2, "a2"),
            update(3, "a3"),
            update(4, "b1"),
        );
        let a12 = merge_frames(&[a1.clone(), a2.clone()]).unwrap();
        let a123 = merge_frames(&[&a12, &a3]).unwrap();
        let bad = vec![0xff, 0xff, 0xff, 0x80];
        let write = |doc: &str, bytes: &Vec<u8>| PendingDocUpdate {
            doc_id: doc.to_owned(),
            update: bytes.clone(),
        };
        type Batch = (Vec<PendingDocUpdate>, Vec<&'static str>);
        type Expected = (&'static str, bool, Vec<Vec<u8>>);
        let cases: [(&str, Vec<Batch>, Vec<Expected>); 6] = [
            (
                "updates of one doc merge",
                vec![
                    (vec![write("a", &a1)], vec![]),
                    (vec![write("a", &a2)], vec![]),
                ],
                vec![("a", false, vec![a12.clone()])],
            ),
            (
                "flush merges chunks of different sizes",
                vec![(
                    vec![write("a", &a1), write("a", &a2), write("a", &a3)],
                    vec![],
                )],
                vec![("a", false, vec![a123])],
            ),
            (
                "a deletion drops earlier updates and stays before later ones",
                vec![
                    (vec![write("a", &a1), write("b", &b1)], vec![]),
                    (vec![], vec!["a"]),
                    (vec![write("a", &a2)], vec![]),
                ],
                vec![
                    ("a", true, vec![a2.clone()]),
                    ("b", false, vec![b1.clone()]),
                ],
            ),
            (
                "a deletion in the same save follows its updates",
                vec![(vec![write("a", &a1)], vec!["a"])],
                vec![("a", true, vec![])],
            ),
            (
                "updates that do not merge stay in order",
                vec![
                    (vec![write("a", &bad)], vec![]),
                    (vec![write("a", &a1)], vec![]),
                ],
                vec![("a", false, vec![bad.clone(), a1.clone()])],
            ),
            (
                "a bad frame after a merged chunk stays before a later update",
                vec![(
                    vec![
                        write("a", &a1),
                        write("a", &a2),
                        write("a", &bad),
                        write("a", &a3),
                    ],
                    vec![],
                )],
                vec![("a", false, vec![a12, bad.clone(), a3.clone()])],
            ),
        ];
        for (name, batches, expected) in cases {
            let mut deferred = Vec::new();
            for (updates, deleted) in batches {
                defer_writes(
                    &mut deferred,
                    updates,
                    deleted.into_iter().map(str::to_owned).collect(),
                );
            }
            let actual: Vec<_> = deferred
                .into_iter()
                .map(|mut doc| {
                    let updates: Vec<_> = DeferredDoc::drain_updates(&mut doc.updates).collect();
                    (doc.doc_id, doc.delete, updates)
                })
                .collect();
            let expected: Vec<_> = expected
                .into_iter()
                .map(|(id, delete, updates)| (id.to_owned(), delete, updates))
                .collect();
            assert_eq!(actual, expected, "{name}");
        }
    }

    #[test]
    fn local_store_without_workspace_root_fails_to_open() {
        let stored = StoredWorkspaces::from([(
            SHOWCASE_WORKSPACE_ID.to_owned(),
            StoredDocs::from([("doc-arch".to_owned(), vec![vec![0, 0]])]),
        )]);
        let err = DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-01", NOW_MS)
            .err()
            .unwrap();
        assert!(format!("{err:#}").contains(SHOWCASE_WORKSPACE_ID));
    }

    #[test]
    fn deleting_default_workspace_persists_remaining_scratch_across_cold_reopen() {
        use crate::editor_host::tests::open_test_shell;

        let local = Rc::new(MemoryStore::default());
        let (state, sessions) = open(&local);
        let (platform, app, window, _) = open_test_shell(state, 1280, 800);
        let bound = app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    assert_eq!(
                        shell.state.store.active_workspace().id,
                        SHOWCASE_WORKSPACE_ID
                    );
                    assert!(shell.delete_active_workspace(cx));
                    assert_eq!(
                        shell.state.store.active_workspace().id,
                        SHOWCASE_WORKSPACE_IDS[1]
                    );
                    bound
                })
                .unwrap()
        });
        platform.run_until_parked();
        bound.save();

        let (reopened, _) = open(&local);
        assert_eq!(reopened.store.workspaces.len(), 1);
        assert_eq!(
            reopened.store.active_workspace().id,
            SHOWCASE_WORKSPACE_IDS[1]
        );
    }

    #[test]
    fn deleting_all_workspaces_persists_fallback_default_with_new_doc_across_cold_reopen() {
        use crate::editor_host::tests::open_test_shell;
        use blocksuite_playground_doc::read::BlockContent;

        let local = Rc::new(MemoryStore::default());
        let (state, sessions) = open(&local);
        let (platform, app, window, _) = open_test_shell(state, 1280, 800);
        let (bound, fallback_id, doc_id) = app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    assert!(shell.delete_active_workspace(cx));
                    assert!(shell.delete_active_workspace(cx));
                    let fallback_id = shell.state.store.active_workspace().id.clone();
                    assert!(
                        fallback_id.starts_with("ws-local-")
                            && fallback_id != "ws-local-default"
                            && fallback_id != SHOWCASE_WORKSPACE_IDS[1],
                        "fallback ID must not reuse fixed ws-local-default: {fallback_id}"
                    );
                    let doc_id = shell.state.store.create_doc(
                        "Fresh Fallback",
                        affine_store::directory::DocMode::Page,
                        None,
                        NOW_MS + 100,
                    );
                    assert!(
                        shell
                            .state
                            .store
                            .append_paragraph(&doc_id, "Survives cold reopen", NOW_MS + 101)
                            .is_some()
                    );
                    shell.flush_persistence();
                    (bound, fallback_id, doc_id)
                })
                .unwrap()
        });
        platform.run_until_parked();
        bound.save();

        let (mut reopened, _) = open(&local);
        assert_eq!(reopened.store.workspaces.len(), 1);
        assert_eq!(reopened.store.active_workspace().id, fallback_id);
        reopened
            .store
            .ensure_doc_hydrated(&doc_id)
            .expect("hydrate fallback doc");
        let entry = reopened
            .store
            .get_doc(&doc_id)
            .expect("doc exists after reopen");
        let texts: Vec<String> = entry
            .snapshot()
            .root
            .as_ref()
            .into_iter()
            .flat_map(|r| r.children.iter())
            .filter(|n| n.is_page_visible_note())
            .flat_map(|n| n.walk())
            .filter_map(|node| match &node.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Survives cold reopen"),
            "unexpected reopened texts: {texts:?}"
        );
    }

    #[test]
    fn deleting_workspace_with_blobs_clears_media_and_rebuild_backup_has_zero_stale_blobs() {
        use crate::editor_host::tests::open_test_shell;

        let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
        let blob_dir = std::env::temp_dir().join(format!("affine-del-blobs-{nonce:x}"));
        let local = Rc::new(MemoryStore {
            blob_dir: Some(blob_dir.clone()),
            ..MemoryStore::default()
        });
        let stale_bytes = Arc::new(vec![0x89, b'P', b'N', b'G', 9, 8, 7, 6]);
        let seeded_blobs = BTreeMap::from([(
            SHOWCASE_WORKSPACE_ID.to_owned(),
            BTreeMap::from([("stale-attachment".to_owned(), stale_bytes.clone())]),
        )]);
        local
            .put_blob(SHOWCASE_WORKSPACE_ID, "stale-attachment", &stale_bytes)
            .expect("write initial disk blob");

        let (state, sessions) = open(&local);
        let (platform, app, window, _) = open_test_shell(state, 1280, 800);
        let (bound, fallback_id, backup) = app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let bound = shell.bind_local_workspaces_with_blobs(
                        sessions,
                        local.clone(),
                        seeded_blobs,
                        NOW_MS,
                        cx,
                    );
                    assert!(
                        !shell
                            .editor_host
                            .workspace_blobs_snapshot(SHOWCASE_WORKSPACE_ID)
                            .is_empty()
                    );
                    assert!(shell.delete_active_workspace(cx));
                    assert!(shell.delete_active_workspace(cx));

                    assert!(
                        shell
                            .editor_host
                            .workspace_blobs_snapshot(SHOWCASE_WORKSPACE_ID)
                            .is_empty(),
                        "deleted workspace blobs must clear from editor_host memory"
                    );
                    assert!(
                        local.load_blobs(SHOWCASE_WORKSPACE_ID).is_empty(),
                        "deleted workspace blobs must clear from local store"
                    );

                    let fallback_id = shell.state.store.active_workspace().id.clone();
                    assert_ne!(fallback_id, SHOWCASE_WORKSPACE_ID);
                    assert_ne!(fallback_id, SHOWCASE_WORKSPACE_IDS[1]);
                    assert_ne!(fallback_id, "ws-local-default");

                    let backup = shell
                        .export_active_workspace_backup(cx)
                        .expect("export rebuilt workspace backup");
                    (bound, fallback_id, backup)
                })
                .unwrap()
        });
        platform.run_until_parked();
        bound.save();

        let backup_path = std::env::temp_dir().join(format!("affine-rebuilt-{nonce:x}.affine"));
        std::fs::write(&backup_path, &backup.bytes).expect("write backup");
        let (reopened, _) =
            crate::sqlite_loader::open_sqlite_workspace(backup_path.clone()).expect("open backup");
        assert_eq!(reopened.active_workspace().id, fallback_id);
        let reopened_blobs = reopened
            .sqlite_backing
            .as_ref()
            .expect("sqlite backing")
            .load_all_blobs()
            .expect("load backup blobs");
        assert!(
            reopened_blobs.is_empty(),
            "rebuilt workspace backup must contain zero stale blobs, got: {reopened_blobs:?}"
        );

        let _ = std::fs::remove_file(&backup_path);
        let _ = std::fs::remove_dir_all(&blob_dir);
    }

    #[test]
    fn save_batch_recovers_from_corrupt_pending_update_without_wedging() {
        const DOC: &str = "doc-arch";
        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let (state, sessions) = open(&local);
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                {
                    let sessions = bound.sessions.borrow();
                    let pending = &sessions[SHOWCASE_WORKSPACE_ID].pending;
                    pending
                        .lock()
                        .unwrap()
                        .push_back((DOC.to_owned(), vec![0xff, 0xff, 0xff]));
                }
                let now = shell.state.logical_clock_ms + 10;
                assert!(
                    shell
                        .state
                        .store
                        .append_paragraph(DOC, "Recovered after corrupt update", now)
                        .is_some()
                );
                shell.save_local_workspaces();
                assert!(
                    bound.sessions.borrow()[SHOWCASE_WORKSPACE_ID]
                        .pending
                        .lock()
                        .unwrap()
                        .is_empty(),
                    "corrupt pending update must not wedge the local save queue"
                );
                shell
            })
        });
        let (reopened, _) = open(&local);
        let texts = body_texts(&reopened.store, DOC);
        assert!(
            texts
                .iter()
                .any(|line| line == "Recovered after corrupt update"),
            "valid edit after corrupt pending update must persist: {texts:?}"
        );
    }

    #[test]
    fn save_batch_drops_unloaded_corrupt_frame_and_defers_recoverable_errors_without_wedging() {
        const DOC: &str = "doc-arch";
        const UNLOADED_BAD: &str = "unloaded-corrupt-doc";
        let local = Rc::new(MemoryStore::default());
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let (state, sessions) = open(&local);
        app.update(|cx| {
            cx.new(|cx| {
                let mut shell = DesktopShellView::new(state, cx);
                let bound = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                // 1. Corrupt bytes for an UNLOADED doc must be rejected before `merge_local_doc_update`
                // so they are never staged raw into the local store.
                {
                    let sessions = bound.sessions.borrow();
                    let pending = &sessions[SHOWCASE_WORKSPACE_ID].pending;
                    pending
                        .lock()
                        .unwrap()
                        .push_back((UNLOADED_BAD.to_owned(), vec![0xff, 0xff, 0xff]));
                }
                let now = shell.state.logical_clock_ms + 20;
                assert!(
                    shell
                        .state
                        .store
                        .append_paragraph(DOC, "Healthy edit alongside unloaded corrupt frame", now)
                        .is_some()
                );
                shell.save_local_workspaces();
                assert!(
                    !local.holds(SHOWCASE_WORKSPACE_ID, UNLOADED_BAD),
                    "corrupt frame for unloaded doc must never be written to store"
                );
                assert!(
                    bound.sessions.borrow()[SHOWCASE_WORKSPACE_ID]
                        .pending
                        .lock()
                        .unwrap()
                        .is_empty()
                );
                shell
            })
        });
        let (reopened, _) = open(&local);
        let texts = body_texts(&reopened.store, DOC);
        assert!(
            texts
                .iter()
                .any(|line| line == "Healthy edit alongside unloaded corrupt frame"),
            "healthy doc edit must persist and survive cold reopen: {texts:?}"
        );

        // 2. Recoverable error keeps that doc's FIFO updates in `pending` for retry while
        // allowing other healthy docs in the same batch to apply.
        let pending = PendingUpdates::default();
        {
            let mut q = pending.lock().unwrap();
            q.push_back(("doc-a".into(), vec![0, 0]));
            q.push_back(("doc-a".into(), vec![0, 0]));
            q.push_back(("doc-b".into(), vec![0, 0]));
            q.push_back(("doc-bad".into(), vec![0xff, 0xff]));
        }
        let mut applied = Vec::new();
        drain_pending_into_session("ws-test", &pending, NOW_MS, |doc_id, _, _| {
            if doc_id == "doc-a" {
                Err(affine_client::ClientError::DocumentLoading(doc_id.into()))
            } else {
                applied.push(doc_id.to_owned());
                Ok(true)
            }
        });
        assert_eq!(applied, vec!["doc-b".to_owned()]);
        assert_eq!(
            pending.lock().unwrap().len(),
            2,
            "both FIFO updates for doc-a must remain queued for retry"
        );
        // Next round succeeds and drains doc-a.
        drain_pending_into_session("ws-test", &pending, NOW_MS + 1, |doc_id, _, _| {
            applied.push(doc_id.to_owned());
            Ok(true)
        });
        assert!(pending.lock().unwrap().is_empty());
        assert_eq!(applied, vec!["doc-b", "doc-a", "doc-a"]);
    }
}

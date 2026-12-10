//! Workspace mounts of the native mobile hosts.
//!
//! [`HostSyncBridge`] owns the SQLite store of the one workspace that the shell shows. Local
//! and cloud workspaces both run through [`MobileShellView::connect_workspace`]: a local
//! workspace has no document peer, and a cloud workspace gets the peer that the host binds to
//! its account. Nothing else writes the store while it is mounted.
//!
//! A switch commits the edits of the shown workspace, checkpoints and closes its store, drops
//! its cached pages from the shell, and then opens the next store. A mount loads the root
//! document and the `db$*` tables only; each page loads when the shell shows it.
//!
//! The host supplies the async runtime that runs SQLite through [`StoreRuntime`].

#[cfg(feature = "block-search")]
mod block_search;
mod deep_link;
mod lifecycle;
mod links;
mod restore;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use affine_client::{
    ClientError, ClientResult, DEFAULT_CLOUD_SERVER_ID, DirectKind, HostBridge, HostKind, Origin,
    Scope, SqliteSyncHost, SqliteWorkspaceStore, WsHandle, remote::DocumentPeer,
};
use affine_store::AccountScope;
use ui::Context;

pub use deep_link::{DeepLink, parse_deep_link};
pub use links::open_reader_link;
use links::{evict_pages, linked_workspace, select_key};

use crate::{
    MobileShellView, MobileWorkspaceBridge,
    state::{DocMode, MobileRoute, WorkspaceData, WorkspaceSummary, workspace_account_scope},
};

/// The user ID and server URL of a local workspace session, as `0.27.5` stores them.
const LOCAL_SESSION_USER: &str = "local";
const LOCAL_SESSION_URL: &str = "https://app.affine.pro";
/// Directory of local workspace databases under `workspaces/workspace/`.
const LOCAL_PEER_DIR: &str = "local";

/// The async runtime of the host that runs SQLite.
pub trait StoreRuntime {
    /// Open or create `<base_dir>/workspaces/workspace/<peer>/<space_id>.db`.
    fn open_store(
        &self,
        base_dir: &Path,
        peer: &str,
        space_id: &str,
    ) -> ClientResult<SqliteWorkspaceStore>;

    /// Bind `store` and `transport` to this runtime.
    fn sync_host(
        &self,
        store: Arc<SqliteWorkspaceStore>,
        transport: Arc<Mutex<dyn HostBridge + Send>>,
        url: String,
    ) -> SqliteSyncHost;
}

/// A cloud workspace that the bridge mounts: the account, the workspace ID, and the server ID
/// of the account, which names the directory of its databases under `workspaces/workspace/`.
pub struct CloudTarget<'a> {
    pub scope: &'a AccountScope,
    pub space_id: &'a str,
    pub server_id: &'a str,
}

/// The document peer and the transport that the host binds to one cloud workspace.
pub struct CloudBinding {
    pub peer: Box<dyn DocumentPeer>,
    pub transport: Arc<Mutex<dyn HostBridge + Send>>,
    /// Sync endpoint of the server.
    pub url: String,
    /// Runs after the shell left the workspace and its store closed.
    pub release: Option<Box<dyn FnOnce()>>,
}

/// Binds a cloud workspace for a mount. `None` keeps it unmounted.
pub type CloudBinder = Box<dyn FnMut(&CloudTarget<'_>) -> Option<CloudBinding>>;

/// A local workspace that the host lists in the shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalWorkspace {
    pub space_id: String,
    pub name: String,
}

/// Identity of a mounted workspace: two accounts can hold the same workspace ID.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct WorkspaceKey {
    /// `None` for a local workspace.
    pub account: Option<AccountScope>,
    pub space_id: String,
}

impl WorkspaceKey {
    pub fn of(ws: &WorkspaceData) -> Self {
        Self {
            account: workspace_account_scope(ws),
            space_id: ws.scope.workspace_id.clone(),
        }
    }
}

/// Transport of a workspace whose session opens no socket: a local workspace, or a cloud
/// workspace whose peer the host connects.
pub struct NoSocket;

impl HostBridge for NoSocket {
    fn host_kind(&self) -> HostKind {
        HostKind::Native
    }

    fn ws_connect(&mut self, _: &str, _: &[(String, String)]) -> ClientResult<WsHandle> {
        Err(ClientError::Store(
            "this workspace session opens no socket".into(),
        ))
    }

    fn ws_send(&mut self, _: WsHandle, _: &str) -> ClientResult<()> {
        Err(ClientError::Store(
            "this workspace session opens no socket".into(),
        ))
    }

    fn ws_send_binary(&mut self, _: WsHandle, _: &[u8]) -> ClientResult<()> {
        Err(ClientError::Store(
            "this workspace session opens no socket".into(),
        ))
    }

    fn ws_close(&mut self, _: WsHandle) -> ClientResult<()> {
        Ok(())
    }

    fn read_credential(&self, _: &str) -> ClientResult<Option<String>> {
        Ok(None)
    }

    fn installation_id(&self) -> String {
        String::new()
    }

    fn kv_get(&self, _: &str) -> Option<String> {
        None
    }

    fn kv_set(&mut self, _: &str, _: &str) {}

    fn kv_remove(&mut self, _: &str) {}

    fn announce_accessibility(&mut self, _: &str) {}
}

struct Mounted {
    key: WorkspaceKey,
    store: Arc<SqliteWorkspaceStore>,
    sync: SqliteSyncHost,
    /// Pages that loaded from SQLite into the session.
    hydrated: HashSet<String>,
    /// Shown page whose last load failed, so the shell does not retry it on every frame.
    failed: Option<String>,
    release: Option<Box<dyn FnOnce()>>,
}

/// The one owner of the SQLite store of the workspace that the shell shows.
pub struct HostSyncBridge {
    runtime: Box<dyn StoreRuntime>,
    base_dir: PathBuf,
    binder: Option<CloudBinder>,
    mounted: Option<Mounted>,
    /// A selection that the bridge could not mount. Frames do not retry it; a new selection of
    /// it does.
    unavailable: Option<WorkspaceKey>,
    /// The selection that the last reconcile saw, to tell a new selection from a frame.
    last_selected: Option<WorkspaceKey>,
    /// A switch that waits for the sync tick of the shown workspace to end.
    pending_switch: Option<WorkspaceKey>,
    /// The workspace of the last session, until the shell lists it.
    restore: Option<WorkspaceKey>,
    /// The document of a link and its view mode, opened once its workspace is mounted.
    pending_doc: Option<(WorkspaceKey, String, Option<DocMode>)>,
    /// Sync ticks that finished without an error.
    ticks: Arc<Mutex<u64>>,
    #[cfg(feature = "block-search")]
    search: block_search::MountSearch,
}

impl HostSyncBridge {
    pub fn new(runtime: Box<dyn StoreRuntime>, base_dir: &Path) -> Self {
        Self {
            runtime,
            base_dir: base_dir.to_path_buf(),
            binder: None,
            mounted: None,
            unavailable: None,
            last_selected: None,
            pending_switch: None,
            restore: restore::read(base_dir),
            pending_doc: None,
            ticks: Arc::default(),
            #[cfg(feature = "block-search")]
            search: block_search::MountSearch::default(),
        }
    }

    /// Give the bridge the document peers of cloud workspaces.
    pub fn set_cloud_binder(&mut self, binder: CloudBinder) {
        self.binder = Some(binder);
        self.unavailable = None;
    }

    pub fn mounted(&self) -> Option<&WorkspaceKey> {
        self.mounted.as_ref().map(|m| &m.key)
    }

    /// Path of the mounted database.
    pub fn mounted_db_path(&self) -> Option<PathBuf> {
        self.mounted
            .as_ref()
            .map(|m| PathBuf::from(m.store.storage().path()))
    }

    /// Free the block index of the mounted workspace, for a memory warning of the system. The
    /// next block search builds it again from its file and the database.
    #[cfg(feature = "block-search")]
    pub fn release_block_search_memory(&self) {
        self.search.unload();
    }

    /// Whether the block index of the mounted workspace is in memory.
    #[cfg(feature = "block-search")]
    pub fn block_search_loaded(&self) -> bool {
        self.search.is_loaded()
    }

    /// Stop block search workers for `db` and delete its `<id>.memidx` sidecar.
    #[cfg(feature = "block-search")]
    pub fn discard_block_search(&self, db: &Path) {
        self.search.discard(db);
    }

    /// Sync ticks of mounted workspaces that finished without an error.
    pub fn completed_ticks(&self) -> u64 {
        *self.ticks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Mount the workspace that the shell selected. Returns `true` when the mount changed.
    ///
    /// While the shown workspace has a sync tick in flight, the shell selects it again and the
    /// switch waits: a later call completes it once the tick ended, unless another selection
    /// replaced it. A selection that cannot mount (a cloud workspace without a binder, or a store
    /// that does not open) keeps or mounts again the shown workspace; frames do not retry it,
    /// and a new selection of it does.
    pub fn reconcile(
        &mut self,
        shell: &mut MobileShellView,
        now_ms: i64,
        cx: &mut Context<MobileShellView>,
    ) -> bool {
        #[cfg(feature = "block-search")]
        self.search
            .sync_discards(&self.base_dir, &mut shell.state.block_search);
        self.select_restored(shell, now_ms);
        if let Some(deferred) = shell.take_deferred_switch() {
            self.pending_switch = Some(deferred);
        }
        let selected = WorkspaceKey::of(shell.state.active_workspace());
        let shown = self.mounted.as_ref().map(|m| m.key.clone());
        let fresh = self.last_selected.replace(selected.clone()).as_ref() != Some(&selected);
        if fresh && shown.as_ref() != Some(&selected) {
            // A new choice replaces a waiting switch and retries a store that failed to open.
            self.pending_switch = None;
            if self.unavailable.as_ref() == Some(&selected) {
                self.unavailable = None;
            }
        }
        let mut desired = match &self.pending_switch {
            Some(target) if shown.as_ref() == Some(&selected) => target.clone(),
            _ => selected,
        };
        let connected = shell.connection.is_some();
        if shown.as_ref() == Some(&desired) && connected {
            self.pending_switch = None;
            return false;
        }
        if shown.is_some() && shown.as_ref() != Some(&desired) {
            // The person picked another workspace: that choice replaces a pending restore.
            self.restore = None;
        }
        let unmountable = self.unavailable.as_ref() == Some(&desired)
            || (desired.account.is_some() && self.binder.is_none());
        if unmountable {
            self.pending_switch = None;
            self.unavailable = Some(desired);
            let Some(shown) = shown.clone() else {
                return false;
            };
            select_key(shell, &shown, now_ms);
            self.last_selected = Some(shown.clone());
            if connected {
                return true;
            }
            desired = shown;
        }
        // A waiting switch selects its workspace now: the shell connects only the selected one.
        select_key(shell, &desired, now_ms);
        if self.detach(shell, now_ms, true).is_err() {
            if let Some(shown) = &shown {
                if shown != &desired {
                    self.pending_switch = Some(desired);
                }
                select_key(shell, shown, now_ms);
            }
            return true;
        }
        self.pending_switch = None;
        if self.open(shell, desired.clone(), now_ms, cx).is_err() {
            self.unavailable = Some(desired);
            if let Some(shown) = shown.filter(|_| !unmountable) {
                select_key(shell, &shown, now_ms);
                self.last_selected = Some(shown.clone());
                let _ = self.open(shell, shown, now_ms, cx);
            }
            return true;
        }
        self.open_pending_doc(shell);
        true
    }

    /// Deliver a picker result through the store owner of the shown workspace.
    pub fn ingest_media(
        &mut self,
        shell: &mut MobileShellView,
        request: u32,
        input: affine_client::PickedMediaInput,
        now_ms: i64,
        cx: &mut Context<MobileShellView>,
    ) -> bool {
        if self
            .mounted
            .as_ref()
            .is_none_or(|mounted| mounted.key != WorkspaceKey::of(shell.state.active_workspace()))
        {
            return false;
        }
        shell.ingest_native_media(request, input, now_ms, cx)
    }

    /// Load the page that the shell shows from SQLite before it renders. A page loads once; a
    /// page whose load failed loads again when the shell shows it the next time. Returns `true`
    /// when a page loaded.
    pub fn hydrate_shown_page(&mut self, shell: &mut MobileShellView, now_ms: i64) -> bool {
        let Some(mounted) = self.mounted.as_mut() else {
            return false;
        };
        // Load only into the mounted workspace while the shell shows it.
        if mounted.key != WorkspaceKey::of(shell.state.active_workspace()) {
            return false;
        }
        let shown = match &shell.state.route {
            MobileRoute::Page(doc_id) => Some(doc_id.clone()),
            _ => None,
        };
        if mounted.failed.is_some() && mounted.failed != shown {
            mounted.failed = None;
        }
        let Some(doc_id) = shown else {
            return false;
        };
        if mounted.failed.is_some() || mounted.hydrated.contains(&doc_id) {
            return false;
        }
        match shell.hydrate_connected_doc(&doc_id, now_ms) {
            Ok(loaded) => {
                mounted.hydrated.insert(doc_id);
                loaded
            }
            Err(_) => {
                mounted.failed = Some(doc_id);
                false
            }
        }
    }

    /// Commit the shell's edits to the mounted store now. Returns the number of written rows.
    pub fn flush(&mut self, shell: &mut MobileShellView, now_ms: i64) -> ClientResult<usize> {
        if self.mounted.is_none() {
            return Err(ClientError::Store("no workspace is mounted".into()));
        }
        shell.flush_connected_workspace(now_ms)
    }

    /// Run a write on a listed local workspace. If the shell holds the store, commit
    /// its edits and close it before the write. Mount that store again after the write.
    pub fn write_detached<R>(
        &mut self,
        shell: &mut MobileShellView,
        space_id: &str,
        now_ms: i64,
        cx: &mut Context<MobileShellView>,
        write: impl FnOnce(&Path) -> R,
    ) -> ClientResult<R> {
        let path = self
            .local_db_path(shell, space_id)
            .ok_or_else(|| ClientError::Store("the local workspace is unavailable".into()))?;
        if shell.state.is_workspace_write_fenced(space_id) {
            return Err(ClientError::Store(
                "the local workspace is read-only".into(),
            ));
        }
        let key = self.mounted_key()?;
        if key.account.is_some() || key.space_id != space_id {
            return Ok(write(&path));
        }
        self.detach(shell, now_ms, false)?;
        let written = write(&path);
        self.open(shell, key, now_ms, cx)?;
        Ok(written)
    }

    /// Resolve the store path of a listed local workspace.
    pub fn local_db_path(&self, shell: &MobileShellView, space_id: &str) -> Option<PathBuf> {
        if !shell.state.workspace_store.iter().any(|workspace| {
            !workspace.summary.is_cloud && workspace.scope.workspace_id == space_id
        }) {
            return None;
        }
        affine_store::sqlite::resolve_workspace_db_path(
            &self.base_dir,
            "workspace",
            LOCAL_PEER_DIR,
            space_id,
        )
        .ok()
    }

    /// Open a shell link. A workspace link selects a listed workspace and opens the document
    /// once it is mounted. Returns `false` for a link that names nothing the shell can show.
    pub fn open_deep_link(
        &mut self,
        shell: &mut MobileShellView,
        link: DeepLink,
        now_ms: i64,
        cx: &mut Context<MobileShellView>,
    ) -> bool {
        link.report_opened(&shell.state);
        let DeepLink::Workspace {
            origin,
            workspace_id,
            doc_id,
            mode,
        } = &link
        else {
            return open_reader_link(shell, link, cx);
        };
        let Some(idx) = linked_workspace(&shell.state, origin.as_ref(), workspace_id) else {
            return open_reader_link(shell, link, cx);
        };
        let key = WorkspaceKey::of(&shell.state.workspace_store[idx]);
        shell.state.select_workspace(idx, now_ms as f64);
        self.pending_doc = Some((key, doc_id.clone(), *mode));
        self.reconcile(shell, now_ms, cx);
        self.open_pending_doc(shell);
        cx.notify();
        true
    }
}

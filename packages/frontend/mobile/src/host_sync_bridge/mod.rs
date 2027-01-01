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
mod first_workspace;
mod lifecycle;
mod links;
mod restore;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use affine_client::{
    ClientError, ClientResult, DEFAULT_CLOUD_SERVER_ID, DirectKind, HostBridge, HostKind,
    LiveDocReader, Origin, Scope, SqliteSyncHost, SqliteWorkspaceStore, WsHandle,
    doc_sync::SyncWake,
    remote::{BlobPort, DocumentPeer},
};
use affine_store::AccountScope;
use ui::Context;

pub use deep_link::{DeepLink, parse_deep_link};
pub use first_workspace::{FIRST_WORKSPACE_NAME, seed_first_workspace};
#[cfg(test)]
pub(crate) use lifecycle::preseed_pending_cloud_root;
pub use links::open_reader_link;
use links::{evict_pages, linked_workspace, select_key};

use crate::{
    MobileShellView, MobileWorkspaceBridge,
    state::{DocMode, WorkspaceData, WorkspaceSummary, workspace_account_scope},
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
    /// Signals when the bound peer has events for this workspace session.
    pub wake: &'a SyncWake,
}

/// The document peer and the transport that the host binds to one cloud workspace.
pub struct CloudBinding {
    pub peer: Box<dyn DocumentPeer>,
    pub transport: Arc<Mutex<dyn HostBridge + Send>>,
    /// Sync endpoint of the server.
    pub url: String,
    /// Makes a scoped blob port for each sync pass.
    pub blob_ports: Option<CloudBlobPorts>,
    /// Runs after the shell left the workspace and its store closed.
    pub release: Option<Box<dyn FnOnce()>>,
}

/// Binds a cloud workspace for a mount. `None` keeps it unmounted.
pub type CloudBinder = Box<dyn FnMut(&CloudTarget<'_>) -> Option<CloudBinding>>;

pub type CloudBlobPorts = Box<dyn Fn() -> Box<dyn BlobPort>>;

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
    /// Read the last successful mount. The result alone never authorizes a write.
    pub fn last_mount(base_dir: &Path) -> Option<Self> {
        restore::read(base_dir)
    }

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
    /// Reads the pages of the store while a sync tick holds the session.
    reader: LiveDocReader,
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
    /// The Android host can receive its cloud catalog before it has any local workspace.
    local_catalog_pending: bool,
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
            local_catalog_pending: false,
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

    /// Keep the temporary local view in memory until the host lists local workspaces.
    pub fn defer_local_mount(&mut self) {
        self.local_catalog_pending = true;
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
        self.select_restored(shell);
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
        if desired.account.is_none() && (self.local_catalog_pending || desired.space_id.is_empty())
        {
            if let Some(shown) = &shown {
                if self.detach(shell, now_ms, true).is_err() {
                    select_key(shell, shown);
                }
                return true;
            }
            return false;
        }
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
            select_key(shell, &shown);
            self.last_selected = Some(shown.clone());
            if connected {
                return true;
            }
            desired = shown;
        }
        // A waiting switch selects its workspace now: the shell connects only the selected one.
        select_key(shell, &desired);
        if self.detach(shell, now_ms, true).is_err() {
            if let Some(shown) = &shown {
                if shown != &desired {
                    self.pending_switch = Some(desired);
                }
                select_key(shell, shown);
            }
            return true;
        }
        self.pending_switch = None;
        if self.open(shell, desired.clone(), now_ms, cx).is_err() {
            self.unavailable = Some(desired);
            if let Some(shown) = shown.filter(|_| !unmountable) {
                select_key(shell, &shown);
                self.last_selected = Some(shown.clone());
                let _ = self.open(shell, shown, now_ms, cx);
            }
            return true;
        }
        self.open_pending_doc(shell);
        true
    }

    /// Deliver a picker result through the store owner of the shown workspace, or directly to a
    /// contributed media pick request without touching the workspace store.
    pub fn ingest_media(
        &mut self,
        shell: &mut MobileShellView,
        request: u32,
        input: affine_client::PickedMediaInput,
        now_ms: i64,
        cx: &mut Context<MobileShellView>,
    ) -> bool {
        if shell.is_contributed_media_request(request) {
            return shell.ingest_native_media(request, input, now_ms, cx);
        }
        if self
            .mounted
            .as_ref()
            .is_none_or(|mounted| mounted.key != WorkspaceKey::of(shell.state.active_workspace()))
        {
            shell.consume_orphaned_media_request(request);
            return false;
        }
        shell.ingest_native_media(request, input, now_ms, cx)
    }

    /// Ask for the page that the shell shows. The call waits for no SQLite read and for no sync
    /// tick: the page shows in a later frame, and a page whose load failed loads again when the
    /// shell shows it the next time. Returns `true` when the session held the page and its
    /// content shows now.
    pub fn hydrate_shown_page(&mut self, shell: &mut MobileShellView, _now_ms: i64) -> bool {
        self.mounted
            .as_ref()
            .is_some_and(|mounted| mounted.key == WorkspaceKey::of(shell.state.active_workspace()))
            && shell.show_connected_page()
    }

    /// Commit the shell's edits to the mounted store now. Returns the number of written rows.
    pub fn flush(&mut self, shell: &mut MobileShellView, now_ms: i64) -> ClientResult<usize> {
        if self.mounted.is_none() {
            return Err(ClientError::Store("no workspace is mounted".into()));
        }
        shell.flush_connected_workspace(now_ms)
    }

    /// Whether a commit or a page load of the mounted workspace runs. The store stays attached
    /// until it ends, so [`Self::write_detached`] fails for the mounted workspace.
    pub fn has_pending_work(&self, shell: &MobileShellView) -> bool {
        shell
            .connection
            .as_ref()
            .is_some_and(|connection| connection.has_pending_work())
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
        if self.local_catalog_pending || space_id.is_empty() {
            return None;
        }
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
        shell.state.select_workspace(idx, shell.state.last_now_ms);
        self.pending_doc = Some((key, doc_id.clone(), *mode));
        self.reconcile(shell, now_ms, cx);
        self.open_pending_doc(shell);
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        rc::Rc,
    };

    use affine_client::{
        AccountAccess, PickedMediaInput,
        remote::{PeerInput, PeerTransportAction, PushUpdate, RemoteResult},
    };
    use affine_store::{
        CanonicalOrigin, DocAddress, PeerSyncEvent, PeerSyncState,
        sqlite::{SqliteDocStorage, resolve_workspace_db_path},
        workspace_db::{
            PendingDocUpdate,
            root_doc::{PageIdSource, WorkspaceRootDoc},
        },
    };
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{Application, HeadlessPlatform, Window, WindowOptions, div, prelude::*, px};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        Locale,
        contributions::{
            ContributedPresentation, ContributedSheet, MediaPickKind, SheetHandle,
            WindowContributions,
        },
        register_mobile_fonts, seed_showcase_state,
    };

    struct PickerSheet;

    impl Render for PickerSheet {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().h(px(200.0))
        }
    }

    struct TestRuntime(Arc<tokio::runtime::Runtime>);

    impl StoreRuntime for TestRuntime {
        fn open_store(
            &self,
            base_dir: &Path,
            peer: &str,
            space_id: &str,
        ) -> ClientResult<SqliteWorkspaceStore> {
            self.0.block_on(SqliteWorkspaceStore::open(
                base_dir,
                "workspace",
                peer,
                space_id,
            ))
        }

        fn sync_host(
            &self,
            store: Arc<SqliteWorkspaceStore>,
            transport: Arc<Mutex<dyn HostBridge + Send>>,
            url: String,
        ) -> SqliteSyncHost {
            SqliteSyncHost::new(store, transport, url, self.0.handle().clone())
        }
    }

    #[derive(Default)]
    struct NoopDocumentPeer {
        offline: bool,
        hold_tick: Option<(std::sync::mpsc::Sender<i64>, std::sync::mpsc::Receiver<()>)>,
    }

    impl DocumentPeer for NoopDocumentPeer {
        fn state(&self) -> PeerSyncState {
            if self.offline {
                PeerSyncState::Offline
            } else {
                PeerSyncState::Ready
            }
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn diff(
            &mut self,
            _address: DocAddress,
            _state_vector_v1: Vec<u8>,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn push(&mut self, _update: PushUpdate, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn subscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn discard(&mut self, _address: &DocAddress) {}
        fn request_inventory(&mut self, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(
            &mut self,
            _address: DocAddress,
            _update_v1: Vec<u8>,
            _now_ms: i64,
        ) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            Vec::new()
        }
        fn on_input(&mut self, input: PeerInput<'_>, now_ms: i64) -> RemoteResult<()> {
            if matches!(input, PeerInput::Tick)
                && let Some((entered, release)) = self.hold_tick.take()
            {
                entered.send(now_ms).unwrap();
                let _ = release.recv();
            }
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    #[test]
    fn cloud_blobs_wait_for_retry_after_and_reopen_from_sqlite_without_another_download() {
        use affine_client::{
            remote::{
                AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind, RemoteError,
                RemoteFuture,
            },
            space_sync::BlobSyncAccess,
        };
        use affine_store::{DocRoute, WorkspaceResource, blob::compute_blob_key};
        use std::cell::Cell;

        use crate::workspace_bridge::CloudBlobSync;

        const SPACE: &str = "blob-workspace";
        const USER: &str = "blob-user";
        const SERVER: &str = "cloud";
        const ORIGIN: &str = "https://example.com";
        const REMOTE: &[u8] = b"remote file";
        const LOCAL: &[u8] = b"local file";
        const FIRST: i64 = 1_000;
        const DUE: i64 = 5_000;

        #[derive(Clone, Default)]
        struct Port {
            uploads: Rc<Cell<usize>>,
            downloads: Rc<Cell<usize>>,
        }

        impl BlobPort for Port {
            fn upload<'a>(
                &'a mut self,
                scope: &'a AccountScope,
                workspace_id: &'a str,
                key: &'a str,
                mime: &'a str,
                bytes: Vec<u8>,
            ) -> RemoteFuture<'a, BlobReceipt> {
                assert_eq!((scope.user_id.as_str(), workspace_id), (USER, SPACE));
                assert_eq!(scope.origin.as_str(), ORIGIN);
                assert_eq!(key, compute_blob_key(LOCAL));
                assert_eq!(
                    (mime, bytes.as_slice()),
                    ("application/octet-stream", LOCAL)
                );
                let sent = self.uploads.get();
                self.uploads.set(sent + 1);
                Box::pin(async move {
                    if sent == 0 {
                        return Err(RemoteError::RateLimited {
                            retry_after_ms: Some(4_000),
                        });
                    }
                    Ok(BlobReceipt {
                        scope: scope.clone(),
                        workspace_id: workspace_id.into(),
                        key: key.into(),
                        kind: BlobReceiptKind::Uploaded,
                    })
                })
            }

            fn download<'a>(
                &'a mut self,
                source: &'a AuthorizedBlobSource,
                key: &'a str,
            ) -> RemoteFuture<'a, Vec<u8>> {
                let AuthorizedBlobSource::Current(address) = source else {
                    panic!("live page");
                };
                assert_eq!(address.scope.user_id, USER);
                assert_eq!(address.scope.origin.as_str(), ORIGIN);
                assert_eq!(
                    address.route,
                    DocRoute::Workspace {
                        id: SPACE.into(),
                        resource: WorkspaceResource::Page("visible".into()),
                    }
                );
                assert_eq!(key, compute_blob_key(REMOTE));
                self.downloads.set(self.downloads.get() + 1);
                Box::pin(async { Ok(REMOTE.to_vec()) })
            }

            fn delete<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a str,
            ) -> RemoteFuture<'a, BlobReceipt> {
                panic!("the workspace deletes no files")
            }
        }

        let dir = std::env::temp_dir().join(affine_client::random_uuid_v4().unwrap());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let port = Port::default();
        let key = compute_blob_key(REMOTE);
        let local_key = compute_blob_key(LOCAL);
        for cold in [false, true] {
            let store = Arc::new(
                runtime
                    .block_on(SqliteWorkspaceStore::open(&dir, "workspace", SERVER, SPACE))
                    .unwrap(),
            );
            let mut session = runtime
                .block_on(store.load_workspace_session(
                    USER,
                    23,
                    HostKind::Native,
                    SERVER,
                    ORIGIN,
                    FIRST,
                ))
                .unwrap();
            session
                .bind_document_peer(Box::new(NoopDocumentPeer::default()))
                .unwrap();
            for (doc, key) in [
                ("visible", key.clone()),
                ("hidden", compute_blob_key(b"hidden file")),
            ] {
                let mut page = PageDocSession::new(doc, 24).unwrap();
                page.add_block("page", BlockSpec::Page { title: doc.into() }, None, None, 1)
                    .unwrap();
                page.add_block(
                    "note",
                    BlockSpec::Note { xywh: None },
                    Some("page"),
                    None,
                    1,
                )
                .unwrap();
                page.add_block(
                    "image",
                    BlockSpec::Image {
                        source_id: key,
                        caption: String::new(),
                        width: 1.0,
                        height: 1.0,
                        xywh: None,
                    },
                    Some("note"),
                    None,
                    1,
                )
                .unwrap();
                session.register_loaded_doc(doc, page);
            }
            let mut bridge = MobileWorkspaceBridge::new(session);
            bridge.enable_blob_sync();
            let mut workspace = WorkspaceData::empty(
                Scope::new(USER, ORIGIN, SPACE),
                WorkspaceSummary {
                    id: SPACE.into(),
                    name: SPACE.into(),
                    doc_count: 2,
                    is_cloud: true,
                },
                Locale::En,
            );
            if !cold {
                workspace.put_local_blob(&local_key, "application/octet-stream", LOCAL.to_vec());
                bridge.queue_local_blobs(&workspace);
            }
            runtime
                .block_on(bridge.on_sync_tick(&store, &mut NoSocket, ORIGIN, FIRST))
                .unwrap();
            let wake = SyncWake::default();
            let mut waiter = wake.waiter();
            let mut sync = CloudBlobSync::new(
                Box::new({
                    let port = port.clone();
                    move || Box::new(port.clone())
                }),
                wake,
                SqliteSyncHost::new(
                    store.clone(),
                    Arc::new(Mutex::new(NoSocket)),
                    ORIGIN.into(),
                    runtime.handle().clone(),
                ),
            );
            let access = BlobSyncAccess::ReadWrite;
            let mut pass = |time| sync.poll(&mut bridge, access, None, time).unwrap();
            assert!(!pass(FIRST));
            assert!(!pass(DUE - 1));
            assert_eq!(port.uploads.get(), if cold { 2 } else { 1 });
            assert_eq!(pass(DUE), !cold);
            assert_eq!(port.uploads.get(), 2);
            assert_eq!(port.downloads.get(), usize::from(cold));
            if !sync
                .poll(&mut bridge, access, Some("visible"), DUE)
                .unwrap()
            {
                let woke = runtime
                    .block_on(async {
                        tokio::time::timeout(
                            std::time::Duration::from_secs(2),
                            waiter.wait_or(std::future::pending()),
                        )
                        .await
                    })
                    .unwrap();
                assert!(woke);
                assert!(
                    sync.poll(&mut bridge, access, Some("visible"), DUE)
                        .unwrap()
                );
            }
            runtime
                .block_on(bridge.commit_to_store(&store, DUE))
                .unwrap();
            let got = sync.project(&mut bridge, &mut workspace, Some("visible"));
            assert_eq!(got, [(key.clone(), Arc::new(REMOTE.to_vec()))]);
            assert_eq!(port.downloads.get(), 1);
            assert_eq!(
                runtime
                    .block_on(store.get_blob(&key))
                    .unwrap()
                    .unwrap()
                    .data,
                REMOTE
            );
            let peer = affine_store::sqlite::resolve_peer_key(
                Some(&AccountScope {
                    origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
                    user_id: USER.into(),
                }),
                None,
                SERVER,
            );
            assert!(
                runtime
                    .block_on(store.pending_blob_uploads(&peer))
                    .unwrap()
                    .is_empty()
            );
            runtime.block_on(store.checkpoint()).unwrap();
            runtime.block_on(store.close());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    const BLOB_SPACE: &str = "blob-wake-workspace";
    const BLOB_PAGE: &str = "cached-page";
    const BLOB_USER: &str = "blob-wake-user";
    const BLOB_SERVER: &str = "blob-wake-server";
    const BLOB_ORIGIN: &str = "https://example.com";
    const BLOB_TIME: i64 = 1_000;

    #[derive(Clone, Default)]
    struct BlobTestPort {
        uploads: Rc<Cell<usize>>,
        downloads: Rc<Cell<usize>>,
        download_responses: Rc<RefCell<VecDeque<RemoteResult<Vec<u8>>>>>,
        reply:
            Rc<RefCell<Option<tokio::sync::oneshot::Receiver<affine_client::remote::RemoteError>>>>,
    }

    impl BlobPort for BlobTestPort {
        fn upload<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Vec<u8>,
        ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::BlobReceipt> {
            self.uploads.set(self.uploads.get() + 1);
            let reply = self.reply.take();
            Box::pin(async move {
                Err(match reply {
                    Some(reply) => reply.await.unwrap(),
                    None => affine_client::remote::RemoteError::TransientNetwork,
                })
            })
        }

        fn download<'a>(
            &'a mut self,
            _: &'a affine_client::remote::AuthorizedBlobSource,
            _: &'a str,
        ) -> affine_client::remote::RemoteFuture<'a, Vec<u8>> {
            self.downloads.set(self.downloads.get() + 1);
            let result = self
                .download_responses
                .borrow_mut()
                .pop_front()
                .unwrap_or(Err(affine_client::remote::RemoteError::TransientNetwork));
            Box::pin(async move { result })
        }

        fn delete<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
        ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::BlobReceipt> {
            panic!("no deletes")
        }
    }

    struct BlobMount {
        platform: Rc<HeadlessPlatform>,
        app: ui::ApplicationHandle,
        window: ui::WindowHandle<MobileShellView>,
        completed: Rc<Cell<usize>>,
    }

    impl BlobMount {
        fn update<T>(
            &self,
            run: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.window.update(cx, |shell, _, cx| run(shell, cx)))
                .unwrap()
        }

        fn wait_for(&self, runtime: &tokio::runtime::Runtime, check: impl Fn() -> bool) {
            runtime.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(4), async {
                    loop {
                        self.platform.run_until_parked();
                        if check() {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("the sync task did not reach the expected state");
            });
        }
    }

    fn seed_blob_mount(
        runtime: &tokio::runtime::Runtime,
        dir: &Path,
        uploads: u8,
        cached: Option<&[u8]>,
    ) {
        use affine_store::{blob::compute_blob_key, sqlite::SetBlob};
        let db = resolve_workspace_db_path(dir, "workspace", BLOB_SERVER, BLOB_SPACE).unwrap();
        let key = cached.map(compute_blob_key);
        seed_page_database(runtime.handle(), &db, BLOB_SPACE, BLOB_PAGE, key.as_deref());
        runtime.block_on(async {
            let store = SqliteWorkspaceStore::open(dir, "workspace", BLOB_SERVER, BLOB_SPACE)
                .await
                .unwrap();
            for n in 0..uploads {
                let data = vec![n, 1, 2];
                store
                    .storage()
                    .set_blob(SetBlob {
                        key: compute_blob_key(&data),
                        data,
                        mime: "application/octet-stream".into(),
                    })
                    .await
                    .unwrap();
            }
            if let (Some(key), Some(bytes)) = (key, cached) {
                let scope = AccountScope {
                    origin: CanonicalOrigin::parse(BLOB_ORIGIN).unwrap(),
                    user_id: BLOB_USER.into(),
                };
                let peer = affine_store::sqlite::resolve_peer_key(Some(&scope), None, BLOB_SERVER);
                store
                    .storage()
                    .set_blob(SetBlob {
                        key: key.clone(),
                        data: bytes.to_vec(),
                        mime: "image/png".into(),
                    })
                    .await
                    .unwrap();
                store
                    .mark_blob_uploaded(&peer, &key, BLOB_TIME)
                    .await
                    .unwrap();
            }
            store.close().await;
        });
    }

    fn mount_blob_test(
        runtime: &tokio::runtime::Runtime,
        dir: &Path,
        peer: NoopDocumentPeer,
        port: BlobTestPort,
        pending_edit: bool,
    ) -> BlobMount {
        let store = Arc::new(
            runtime
                .block_on(SqliteWorkspaceStore::open(
                    dir,
                    "workspace",
                    BLOB_SERVER,
                    BLOB_SPACE,
                ))
                .unwrap(),
        );
        let mut session = runtime
            .block_on(store.load_workspace_session(
                BLOB_USER,
                101,
                HostKind::Native,
                BLOB_SERVER,
                BLOB_ORIGIN,
                BLOB_TIME,
            ))
            .unwrap();
        session.bind_document_peer(Box::new(peer)).unwrap();
        if pending_edit {
            let (_, updates) = session
                .create_document(
                    "Local edit",
                    affine_client::EditorDocMode::Page,
                    Some("local-edit"),
                    BLOB_TIME,
                )
                .unwrap();
            session.enqueue_pending_persist_updates(updates);
        }
        let mut bridge = MobileWorkspaceBridge::new(session);
        bridge.enable_blob_sync();
        runtime
            .block_on(bridge.restore_blob_uploads(&store, BLOB_TIME))
            .unwrap();
        let host = SqliteSyncHost::new(
            store,
            Arc::new(Mutex::new(NoSocket)),
            BLOB_ORIGIN.into(),
            runtime.handle().clone(),
        );
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(BLOB_ORIGIN).unwrap(),
            user_id: BLOB_USER.into(),
        };
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-10");
        state.workspace_store = vec![WorkspaceData::empty(
            Scope::new(BLOB_USER, BLOB_ORIGIN, BLOB_SPACE),
            WorkspaceSummary {
                id: BLOB_SPACE.into(),
                name: "Cloud".into(),
                doc_count: 1,
                is_cloud: true,
            },
            Locale::En,
        )];
        state.active_workspace_idx = 0;
        state.register_signed_in_account(scope, "lin@example.com", "Cloud", 0.0);
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let window = Rc::new(RefCell::new(None));
        let slot = window.clone();
        let completed = Rc::new(Cell::new(0));
        let counter = completed.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let mounted = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(state, cx);
                        shell
                            .connect_host_workspace(
                                bridge,
                                host,
                                BLOB_TIME,
                                (
                                    SyncWake::default(),
                                    Some(Box::new(move || Box::new(port.clone()))),
                                ),
                                move |result| {
                                    result.unwrap();
                                    counter.set(counter.get() + 1);
                                },
                                cx,
                            )
                            .unwrap();
                        shell
                    })
                })
                .unwrap();
            *slot.borrow_mut() = Some(mounted);
        });
        let window = window.borrow_mut().take().unwrap();
        let mount = BlobMount {
            platform,
            app,
            window,
            completed,
        };
        mount.platform.run_until_parked();
        mount
    }

    #[test]
    fn offline_page_wake_reads_a_cached_blob_despite_31_pending_uploads_and_keeps_explicit_flush() {
        let dir = std::env::temp_dir().join(affine_client::random_uuid_v4().unwrap());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let bytes = sample_png_input().bytes;
        let key = affine_store::blob::compute_blob_key(&bytes);
        seed_blob_mount(&runtime, &dir, 31, Some(&bytes));
        let port = BlobTestPort::default();
        let mount = mount_blob_test(
            &runtime,
            &dir,
            NoopDocumentPeer {
                offline: true,
                ..Default::default()
            },
            port.clone(),
            true,
        );
        mount.update(|shell, cx| {
            shell.state.open_document(BLOB_PAGE, 0.0);
            shell.hydrate_connected_doc(BLOB_PAGE, BLOB_TIME).unwrap();
            cx.notify();
        });
        mount.platform.run_until_parked();
        mount
            .platform
            .advance_clock(std::time::Duration::from_millis(16));
        mount.wait_for(&runtime, || {
            mount.update(|shell, _| {
                shell
                    .state
                    .active_workspace()
                    .local_blobs()
                    .get(&key)
                    .is_some_and(|blob| *blob.bytes == bytes)
            })
        });
        mount.platform.windows()[0].request_frame();
        assert_eq!(
            mount.update(|shell, cx| {
                shell
                    .page_editor()
                    .and_then(|editor| editor.read(cx).document().blobs.get(&key))
                    .cloned()
            }),
            Some(Arc::new(bytes))
        );
        assert!(
            port.uploads.get() > 0,
            "the unavailable runtime refused a queued upload"
        );
        assert_eq!(port.downloads.get(), 0);
        assert_eq!(
            mount.completed.get(),
            0,
            "the blob wake did not run a document tick"
        );
        assert!(mount.update(|shell, _| shell.flush_connected_workspace(BLOB_TIME).unwrap()) > 0);
        drop(mount);
        runtime.block_on(async {
            let store = SqliteWorkspaceStore::open(&dir, "workspace", BLOB_SERVER, BLOB_SPACE)
                .await
                .unwrap();
            let scope = AccountScope {
                origin: CanonicalOrigin::parse(BLOB_ORIGIN).unwrap(),
                user_id: BLOB_USER.into(),
            };
            let peer = affine_store::sqlite::resolve_peer_key(Some(&scope), None, BLOB_SERVER);
            assert_eq!(store.pending_blob_uploads(&peer).await.unwrap().len(), 31);
            store.close().await;
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_rate_limit_completed_during_a_slow_document_tick_uses_the_completion_clock() {
        use affine_client::remote::RemoteError;
        use std::{sync::mpsc, time::Duration};

        let dir = std::env::temp_dir().join(affine_client::random_uuid_v4().unwrap());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        seed_blob_mount(&runtime, &dir, 1, None);
        let (response, reply) = tokio::sync::oneshot::channel();
        let port = BlobTestPort::default();
        port.reply.replace(Some(reply));
        let (entered, started) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let mount = mount_blob_test(
            &runtime,
            &dir,
            NoopDocumentPeer {
                hold_tick: Some((entered, held)),
                ..Default::default()
            },
            port.clone(),
            false,
        );

        mount.update(|shell, cx| {
            shell.state.open_document(BLOB_PAGE, 0.0);
            cx.notify();
        });
        mount.platform.run_until_parked();
        assert_eq!(port.uploads.get(), 1);

        mount.update(|shell, _| shell.wake_workspace_sync());
        mount.platform.run_until_parked();
        assert_eq!(
            started.recv_timeout(Duration::from_secs(4)).unwrap(),
            BLOB_TIME
        );
        mount.platform.advance_clock(Duration::from_millis(300));
        response
            .send(RemoteError::RateLimited {
                retry_after_ms: Some(4_000),
            })
            .unwrap();
        mount.platform.advance_clock(Duration::from_millis(200));
        release.send(()).unwrap();
        mount.wait_for(&runtime, || mount.completed.get() == 1);

        mount
            .platform
            .scheduler()
            .clock()
            .advance(Duration::from_millis(3_500));
        mount.wait_for(&runtime, || mount.completed.get() == 2);
        assert_eq!(
            port.uploads.get(),
            1,
            "the deadline at tick start is too early"
        );

        mount.update(|shell, _| shell.wake_workspace_sync());
        mount
            .platform
            .scheduler()
            .clock()
            .advance(Duration::from_millis(500));
        mount.wait_for(&runtime, || mount.completed.get() == 3);
        assert_eq!(
            port.uploads.get(),
            2,
            "the completion-based deadline has arrived"
        );
        drop(mount);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_visible_blob_download_keeps_retry_after_when_leaving_and_returning_to_its_page() {
        use affine_client::{
            remote::RemoteError,
            space_sync::{BlobSyncAccess, BlobSyncQueue, LocalBlobReader},
        };
        use std::{future::Future, pin::Pin, task::Waker};

        struct Cache(Option<(String, Vec<u8>)>);

        impl LocalBlobReader for Cache {
            fn read_blob<'a>(
                &'a mut self,
                key: &'a str,
            ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
                let bytes = self
                    .0
                    .as_ref()
                    .filter(|(stored, _)| stored == key)
                    .map(|(_, bytes)| bytes.clone());
                Box::pin(async move { bytes })
            }
        }

        let dir = std::env::temp_dir().join(affine_client::random_uuid_v4().unwrap());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let bytes = sample_png_input().bytes;
        let key = affine_store::blob::compute_blob_key(&bytes);
        let other_bytes = b"other page file".to_vec();
        let other_key = affine_store::blob::compute_blob_key(&other_bytes);
        let other_page = "another-page";
        let db = resolve_workspace_db_path(&dir, "workspace", BLOB_SERVER, BLOB_SPACE).unwrap();
        seed_page_database(runtime.handle(), &db, BLOB_SPACE, BLOB_PAGE, Some(&key));
        seed_page_database(
            runtime.handle(),
            &db,
            BLOB_SPACE,
            other_page,
            Some(&other_key),
        );
        let store = runtime
            .block_on(SqliteWorkspaceStore::open(
                &dir,
                "workspace",
                BLOB_SERVER,
                BLOB_SPACE,
            ))
            .unwrap();
        let limited = RemoteError::RateLimited {
            retry_after_ms: Some(4_000),
        };
        let mut observed = Vec::new();
        for (away, cached) in [
            (Some(other_page), false),
            (None, false),
            (Some(other_page), true),
        ] {
            let session = runtime.block_on(async {
                let mut session = store
                    .load_workspace_session(
                        BLOB_USER,
                        101,
                        HostKind::Native,
                        BLOB_SERVER,
                        BLOB_ORIGIN,
                        BLOB_TIME,
                    )
                    .await
                    .unwrap();
                for page in [BLOB_PAGE, other_page] {
                    store
                        .open_or_hydrate_document(&mut session, page, BLOB_TIME)
                        .await
                        .unwrap();
                }
                Mutex::new(session)
            });
            let other_get = away.is_some() && !cached;
            let port = BlobTestPort::default();
            {
                let mut responses = port.download_responses.borrow_mut();
                responses.push_back(Err(limited.clone()));
                if other_get {
                    responses.push_back(Ok(other_bytes.clone()));
                }
                responses.push_back(Ok(bytes.clone()));
            }
            let mut queue = BlobSyncQueue::new();
            let mut poll = |page, now_ms| {
                queue
                    .poll_visible(
                        &session,
                        BlobSyncAccess::ReadWrite,
                        page,
                        || {
                            (
                                Box::new(port.clone()),
                                Box::new(Cache(
                                    cached.then(|| (other_key.clone(), other_bytes.clone())),
                                )),
                            )
                        },
                        Waker::noop(),
                        now_ms,
                    )
                    .unwrap()
                    .unwrap_or_default()
            };

            assert_eq!(poll(Some(BLOB_PAGE), 1_000).stopped, Some(limited.clone()));
            let first = port.downloads.get();
            let other = poll(away, 2_000);
            let other_gets = usize::from(other_get);
            assert_eq!(port.downloads.get(), first + other_gets);
            assert_eq!(
                other.fetched.as_slice(),
                away.map(|_| other_key.clone()).as_slice()
            );
            let page_gets = || port.downloads.get() - other_gets;
            let left = page_gets();
            poll(Some(BLOB_PAGE), 3_000);
            let returned = page_gets();
            poll(Some(BLOB_PAGE), 4_999);
            let before_deadline = page_gets();
            poll(Some(BLOB_PAGE), 5_000);
            observed.push((
                away,
                cached,
                [first, left, returned, before_deadline, page_gets()],
            ));
        }
        runtime.block_on(store.close());
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            observed,
            [
                (Some(other_page), false, [1, 1, 1, 1, 2]),
                (None, false, [1, 1, 1, 1, 2]),
                (Some(other_page), true, [1, 1, 1, 1, 2]),
            ],
            "page A GET counts at 1, 2, 3, 4.999 and 5 seconds"
        );
    }

    fn seed_page_db(runtime: &tokio::runtime::Handle, db: &Path, workspace: &str, doc: &str) {
        seed_page_database(runtime, db, workspace, doc, None);
    }

    fn seed_page_database(
        runtime: &tokio::runtime::Handle,
        db: &Path,
        workspace: &str,
        doc: &str,
        image: Option<&str>,
    ) {
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        runtime.block_on(async {
            let storage = SqliteDocStorage::new(db.to_string_lossy());
            storage.connect().await.unwrap();
            let stored = storage
                .get_doc_readonly(workspace)
                .await
                .unwrap()
                .map(|record| record.bin)
                .unwrap_or_default();
            let mut root = WorkspaceRootDoc::from_update_v1(workspace, 77, &stored).unwrap();
            root.initialize_meta().unwrap();
            root.create_page(PageIdSource::Explicit(doc), doc, 1_000)
                .unwrap();
            let mut page = PageDocSession::new(doc, 78).unwrap();
            page.add_block("page", BlockSpec::Page { title: doc.into() }, None, None, 1)
                .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("page"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "seed".into(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            if let Some(key) = image {
                page.add_block(
                    "image",
                    BlockSpec::Image {
                        source_id: key.into(),
                        caption: String::new(),
                        width: 1.0,
                        height: 1.0,
                        xywh: None,
                    },
                    Some("note"),
                    None,
                    4,
                )
                .unwrap();
            }
            let updates = [
                (workspace, root.encode_update_v1().unwrap()),
                (doc, page.encode_update_v1().unwrap()),
            ]
            .map(|(doc_id, update)| PendingDocUpdate {
                doc_id: doc_id.to_owned(),
                update,
            });
            storage
                .push_updates_batch(&updates, None, 1_000)
                .await
                .unwrap();
            storage.close().await;
        });
    }

    fn blob_count(runtime: &tokio::runtime::Handle, db: &Path) -> usize {
        runtime.block_on(async {
            let storage = SqliteDocStorage::new(db.to_string_lossy());
            storage.connect().await.unwrap();
            let count = storage.list_blobs().await.unwrap().len();
            storage.close().await;
            count
        })
    }

    fn sample_png_input() -> PickedMediaInput {
        // Minimal 1x1 PNG header + bytes valid enough for MIME normalization & blob ingest.
        PickedMediaInput {
            filename: "photo.png".into(),
            mime_type: "image/png".into(),
            bytes: vec![
                0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
                0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
                0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78,
                0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
                0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
            ],
            dimensions: Some((1, 1)),
            caption: String::new(),
        }
    }

    #[test]
    fn revoked_workspace_editor_media_reply_before_next_frame_releases_slot_with_zero_writes() {
        let dir = std::env::temp_dir().join(format!(
            "mobile-host-sync-revoked-media-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
        );
        let cloud_db =
            resolve_workspace_db_path(&dir, "workspace", "affine-cloud", "ws-cloud").unwrap();
        let local_db = resolve_workspace_db_path(&dir, "workspace", "local", "ws-local").unwrap();
        seed_page_db(runtime.handle(), &cloud_db, "ws-cloud", "cloud-doc");
        seed_page_db(runtime.handle(), &local_db, "ws-local", "local-doc");

        let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
        let scope = AccountScope {
            origin: origin.clone(),
            user_id: "alice".into(),
        };
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-10");
        state.apply_signed_in_account(
            scope.clone(),
            "lin@example.com",
            "Pro",
            None,
            1_000.0,
            false,
        );
        if let Some(account) = state.cloud.accounts.get_mut(&scope) {
            account.access = AccountAccess::Active;
            account.server_id = "affine-cloud".into();
        }
        state.cloud.active_account = Some(scope.clone());

        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let window_slot = Rc::new(RefCell::new(None));
        let slot = window_slot.clone();
        let sheet_handle_slot: Rc<RefCell<Option<SheetHandle>>> = Rc::default();
        let root_sheets_slot: Rc<RefCell<Option<SheetHandle>>> = Rc::default();
        let captured_sheet = sheet_handle_slot.clone();
        let captured_root_sheets = root_sheets_slot.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let wh = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut view = MobileShellView::new(state, cx);
                        view.enable_native_media();
                        let captured = captured_sheet.clone();
                        let mut contrib = WindowContributions::for_test(&mut view);
                        contrib.register_bottom_sheet(ContributedSheet {
                            id: "contrib.sample_picker_sheet",
                            title: "Sample Picker",
                            title_in: None,
                            takes_text: false,
                            presentation: ContributedPresentation::FullScreen,
                            visible: None,
                            build: Rc::new(move |_, handle, cx| {
                                *captured.borrow_mut() = Some(handle.clone());
                                cx.new(|_| PickerSheet).into()
                            }),
                        });
                        *captured_root_sheets.borrow_mut() = Some(contrib.sheets());
                        view
                    })
                })
                .unwrap();
            *slot.borrow_mut() = Some(wh);
        });
        let window = window_slot.borrow_mut().take().unwrap();
        let headless = platform.windows().into_iter().next().expect("headless");
        let root_sheets = root_sheets_slot.borrow_mut().take().unwrap();
        platform.run_until_parked();

        let mut bridge = HostSyncBridge::new(Box::new(TestRuntime(runtime.clone())), &dir);
        bridge.set_cloud_binder(Box::new(|_target: &CloudTarget<'_>| {
            Some(CloudBinding {
                peer: Box::new(NoopDocumentPeer::default()),
                transport: Arc::new(Mutex::new(NoSocket)),
                url: "https://app.affine.pro".into(),
                blob_ports: None,
                release: None,
            })
        }));

        let cloud_key = WorkspaceKey {
            account: Some(scope.clone()),
            space_id: "ws-cloud".into(),
        };
        let local_key = WorkspaceKey {
            account: None,
            space_id: "ws-local".into(),
        };

        // Mount local fallback + cloud workspace, select cloud workspace, and open its page.
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    shell.state.workspace_store.push(WorkspaceData::empty(
                        Scope::new("alice", "https://app.affine.pro", "ws-cloud"),
                        WorkspaceSummary {
                            id: "ws-cloud".into(),
                            name: "Cloud".into(),
                            doc_count: 0,
                            is_cloud: true,
                        },
                        Locale::En,
                    ));
                    let local = [LocalWorkspace {
                        space_id: "ws-local".into(),
                        name: "Local".into(),
                    }];
                    bridge.mount(shell, &local, 1_000, cx).unwrap();
                    let cloud_idx = shell
                        .state
                        .workspace_store
                        .iter()
                        .position(|ws| WorkspaceKey::of(ws) == cloud_key)
                        .expect("cloud workspace listed");
                    shell.state.select_workspace(cloud_idx, 1_000.0);
                    assert!(bridge.reconcile(shell, 1_000, cx));
                    assert_eq!(bridge.mounted(), Some(&cloud_key));
                    shell.state.open_document("cloud-doc", 1_000.0);
                    bridge.hydrate_shown_page(shell, 1_000);
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();

        // 1. Editor takes a media picker request while cloud workspace is active and mounted.
        let req1 = app.update(|cx| {
            window
                .update(cx, |shell, _, _| {
                    shell.request_editor_media_pick_for_test(1);
                    shell.take_native_media_request()
                })
                .unwrap()
        });
        assert_ne!(req1, 0, "editor picker take must succeed on writable page");
        // A switch waits for the page load and the tick that the shown page started.
        let wait_for_page_load = |id: &str| {
            runtime.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(4), async {
                    loop {
                        platform.run_until_parked();
                        let is_busy = app
                            .update(|cx| {
                                window.update(cx, |shell, _, _| {
                                    !shell.is_connected_page_ready(id)
                                        || shell
                                            .connection
                                            .as_ref()
                                            .is_some_and(|c| c.has_pending_work())
                                })
                            })
                            .unwrap();
                        if !is_busy {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("the page load and its sync tick must end");
            });
        };
        wait_for_page_load("cloud-doc");

        // 2. Current cloud workspace is revoked via `sealed`, switching active workspace to local
        //    fallback while `HostSyncBridge` still has the old cloud store mounted (before next frame).
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    assert!(shell.apply_native_cloud_event(
                        r#"{"type":"accessChanged","access":"sealed","origin":"https://app.affine.pro","userId":"alice","workspaceId":"ws-cloud"}"#,
                        cx,
                    ));
                    assert_eq!(WorkspaceKey::of(shell.state.active_workspace()), local_key);
                    assert_eq!(
                        bridge.mounted(),
                        Some(&cloud_key),
                        "old cloud store remains mounted until next frame reconcile"
                    );

                    // 3. OS picker reply arrives BEFORE the next frame via HostSyncBridge::ingest_media.
                    assert!(
                        !bridge.ingest_media(shell, req1, sample_png_input(), 2_000, cx),
                        "revoked workspace media reply must be rejected without writing"
                    );
                })
                .unwrap();
        });

        // 4. Next frame + reconcile switches mount to local fallback; verify zero blobs written.
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    assert!(bridge.reconcile(shell, 3_000, cx));
                    assert_eq!(bridge.mounted(), Some(&local_key));
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        assert_eq!(
            blob_count(runtime.handle(), &cloud_db),
            0,
            "revoked cloud SQLite store must have zero blobs written"
        );
        assert_eq!(
            blob_count(runtime.handle(), &local_db),
            0,
            "fallback local SQLite store must have zero blobs written"
        );

        // 5. Both contributed picker and editor picker must now be available (never stuck Busy/0).
        let contrib_delivered = Rc::new(Cell::new(false));
        let delivered_sink = contrib_delivered.clone();
        app.update(|cx| {
            assert!(root_sheets.open_bottom_sheet("contrib.sample_picker_sheet", cx));
            let handle = sheet_handle_slot
                .borrow()
                .clone()
                .expect("contributed sheet handle");
            assert_eq!(
                handle.request_media_pick(
                    MediaPickKind::Image,
                    move |picked, _| {
                        delivered_sink.set(picked.is_some());
                    },
                    cx,
                ),
                Ok(()),
                "contributed media pick must not be permanently Busy after revoked editor reply"
            );
            window
                .update(cx, |shell, _, cx| {
                    let contrib_req = shell.take_native_media_request();
                    assert_ne!(contrib_req, 0);
                    assert!(bridge.ingest_media(shell, contrib_req, sample_png_input(), 4_000, cx));
                })
                .unwrap();
        });
        platform.run_until_parked();
        assert!(
            contrib_delivered.get(),
            "contributed media pick after revoked editor reply must deliver bytes"
        );
        app.update(|cx| {
            window
                .update(cx, |shell, _, _| {
                    shell.state.close_sheet(4_500.0);
                })
                .unwrap();
        });

        // Now verify editor picker also works on the fallback local workspace, and a duplicate
        // late reply for `req1` cannot clear the new editor picker slot.
        app.update(|cx| {
            window
                .update(cx, |shell, _, _| {
                    shell.state.open_document("local-doc", 5_000.0);
                    bridge.hydrate_shown_page(shell, 5_000);
                })
                .unwrap();
        });
        wait_for_page_load("local-doc");
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    shell.request_editor_media_pick_for_test(1);
                    let req2 = shell.take_native_media_request();
                    assert_ne!(req2, 0, "editor picker must succeed after slot release");
                    assert_ne!(req2, req1);
                    // Duplicate late delivery of old `req1` must not clobber active `req2`.
                    assert!(!shell.consume_orphaned_media_request(req1));
                    assert!(!bridge.ingest_media(shell, req1, sample_png_input(), 5_500, cx));
                    assert!(
                        bridge.ingest_media(shell, req2, sample_png_input(), 6_000, cx),
                        "new editor picker must still complete after duplicate old request id"
                    );
                })
                .unwrap();
        });

        drop(bridge);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_detached_store_ends_its_page_reads_and_the_next_mount_reads_again() {
        let dir = std::env::temp_dir().join(affine_client::random_uuid_v4().unwrap());
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
        );
        let db = resolve_workspace_db_path(&dir, "workspace", "local", "ws-local").unwrap();
        seed_page_db(runtime.handle(), &db, "ws-local", "local-doc");
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-10");
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let window = Rc::new(RefCell::new(None));
        let slot = window.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let shell =
                |_: &mut Window, cx: &mut ui::App| cx.new(|cx| MobileShellView::new(state, cx));
            *slot.borrow_mut() = Some(cx.open_window(WindowOptions::default(), shell).unwrap());
        });
        let mount = BlobMount {
            platform,
            app,
            window: window.borrow_mut().take().unwrap(),
            completed: Rc::default(),
        };
        let mut bridge = HostSyncBridge::new(Box::new(TestRuntime(runtime.clone())), &dir);
        let local = [LocalWorkspace {
            space_id: "ws-local".into(),
            name: "Local".into(),
        }];
        let wait = || {
            mount.wait_for(&runtime, || {
                mount.update(|shell, _| {
                    let busy = shell
                        .connection
                        .as_ref()
                        .is_some_and(|c| c.has_pending_work());
                    shell.is_connected_page_ready("local-doc") && !busy
                })
            });
        };
        mount.update(|shell, cx| {
            bridge.mount(shell, &local, 1_000, cx).unwrap();
            shell.state.open_document("local-doc", 1_000.0);
            bridge.hydrate_shown_page(shell, 1_000);
        });
        wait();

        let reader = bridge.mounted.as_ref().unwrap().reader.clone();
        assert!(reader.is_open());
        let lease = reader.lease();
        mount.update(|shell, cx| {
            bridge
                .write_detached(shell, "ws-local", 2_000, cx, |_| {
                    assert!(!reader.is_open(), "the write owns the database file");
                    let keys = ["local-doc".to_owned()];
                    assert!(lease.read_docs(&keys).is_err());
                })
                .unwrap();
            bridge.hydrate_shown_page(shell, 2_000);
        });
        wait();
        assert!(!reader.is_open());
        let next = bridge.mounted.as_ref().unwrap().reader.lease();
        let stored = next.read_docs(&["local-doc".to_owned()]).unwrap();
        assert!(stored.contains_key("local-doc"));

        drop(next);
        drop(bridge);
        drop(mount);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

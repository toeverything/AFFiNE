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
        if self.local_catalog_pending && desired.account.is_none() {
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

    struct NoopDocumentPeer;

    impl DocumentPeer for NoopDocumentPeer {
        fn state(&self) -> PeerSyncState {
            PeerSyncState::Ready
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
        fn on_input(&mut self, _input: PeerInput<'_>, _now_ms: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    fn seed_page_db(runtime: &tokio::runtime::Handle, db: &Path, workspace: &str, doc: &str) {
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
                peer: Box::new(NoopDocumentPeer),
                transport: Arc::new(Mutex::new(NoSocket)),
                url: "https://app.affine.pro".into(),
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
}

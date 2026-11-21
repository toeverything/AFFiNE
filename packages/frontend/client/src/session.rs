//! L3 workspace session driver unifying `StoreBackedDocDirectory`, `AuthController`,
//! the peer, cached `PageDocSession`s, and media/blob ingestion.
//!
//! Compiles on both native targets and `wasm32-unknown-unknown` with zero system wall-clock calls.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

#[cfg(feature = "cloud-sync")]
use affine_store::{AccountScope, CanonicalOrigin};
use affine_store::{
    PushIntent,
    directory::WorkspaceDirectory,
    workspace_db::{PendingDocUpdate, WorkspaceDb, derive_page_id_for_op},
};
use blocksuite_editor::{
    DirectoryError, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode, EditorDocSummary,
    WorkspaceDocDirectory,
};
use blocksuite_playground_doc::{
    read::PageSnapshot,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use serde::{Deserialize, Serialize};

#[cfg(any(feature = "cloud-sync", not(target_family = "wasm")))]
use crate::doc_sync::parse_table_doc_id;
#[cfg(not(target_family = "wasm"))]
use crate::doc_sync::receipts::ClockReceipts;
use crate::{
    ClientError, ClientResult,
    auth::AuthController,
    blob_ingest::{
        BlobUploadState, IngestedBlobRecord, InsertedMediaBlock, PickedMediaInput, PickedMediaKind,
        ingest_generated_media_into_doc_session,
    },
    doc_directory::StoreBackedDocDirectory,
    doc_sync::DocSyncCoordinator,
    host::HostKind,
    session_ops::RowStamp,
};

/// High-level sync status surfaced in workspace chrome and accessibility trees.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceSyncStatus {
    #[default]
    Offline,
    Connecting,
    Syncing {
        pending_updates: usize,
    },
    Synced,
    ReconnectScheduled {
        next_attempt_at_ms: i64,
        pending_updates: usize,
    },
    AuthRequired,
    PermissionRevoked,
}

impl WorkspaceSyncStatus {
    pub const fn pending_count(self) -> usize {
        match self {
            Self::Syncing { pending_updates }
            | Self::ReconnectScheduled {
                pending_updates, ..
            } => pending_updates,
            _ => 0,
        }
    }
}

pub(crate) fn rotate_page_client_if_required(page: &mut PageDocSession) -> ClientResult<()> {
    page.rotate_client_id_if_required()
        .map(|_| ())
        .map_err(|e| ClientError::Store(e.to_string()))
}

fn generate_media_replica_seed_hex() -> ClientResult<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|err| ClientError::Store(format!("CSPRNG failure: {err}")))?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Most documents and bytes of passive remote broadcasts that a SQLite-backed session stages
/// before a flush finds their documents in SQLite.
#[cfg(any(feature = "cloud-sync", test))]
pub const MAX_UNVERIFIED_REMOTE_DOCS: usize = 64;
#[cfg(any(feature = "cloud-sync", test))]
pub const MAX_UNVERIFIED_REMOTE_BYTES: usize = 1024 * 1024;
/// Most documents whose staged remote bytes a SQLite-backed session dropped before a flush
/// looked them up in SQLite.
#[cfg(any(feature = "cloud-sync", test))]
pub(crate) const MAX_EVICTED_REMOTE_DOCS: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UnhydratedDeltaOrigin {
    Local,
    #[cfg_attr(not(any(feature = "cloud-sync", test)), allow(dead_code))]
    Remote,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UnhydratedDelta {
    pub(crate) update: Vec<u8>,
    pub(crate) timestamp_ms: Option<i64>,
    pub(crate) origin: UnhydratedDeltaOrigin,
}

/// Complete L3 workspace session driving multi-doc switching, `@` directory queries,
/// account state, document sync, and blob ingestion.
pub struct WorkspaceSession {
    pub(crate) space_id: String,
    /// The user of the `userdata$` tables of this session.
    pub(crate) user_id: String,
    client_id: u64,
    pub(crate) directory: StoreBackedDocDirectory,
    pub(crate) auth: AuthController,
    #[cfg(feature = "cloud-sync")]
    pub(crate) sync: Option<Box<dyn crate::remote::DocumentPeer>>,
    #[cfg(feature = "cloud-sync")]
    pub(crate) awareness: crate::space_sync::WorkspaceAwareness,
    #[cfg(feature = "cloud-sync")]
    pub(crate) sync_scope: Option<AccountScope>,
    #[cfg(feature = "cloud-sync")]
    pub(crate) ws_handle: Option<crate::WsHandle>,
    pub(crate) edited_pages: Option<BTreeSet<String>>,
    pub(crate) edit_windows: BTreeMap<String, crate::session_ops::EditWindow>,
    pub(crate) open_docs: BTreeMap<String, PageDocSession>,
    pub(crate) unopened_unpushed_docs: BTreeMap<String, PageDocSession>,
    pub(crate) disk_baseline_doc_ids: BTreeSet<String>,
    pub(crate) unhydrated_pending_deltas: BTreeMap<String, Vec<UnhydratedDelta>>,
    /// `true` when `SqliteWorkspaceStore` loaded this session, so other writers can add docs.
    #[cfg(any(feature = "cloud-sync", test))]
    pub(crate) has_sqlite_backing: bool,
    /// Oldest first, documents with staged remote bytes that no flush found in SQLite yet.
    pub(crate) unverified_remote_docs: VecDeque<(String, usize)>,
    /// Oldest first, documents whose staged remote bytes left memory before a flush found them.
    pub(crate) evicted_remote_doc_ids: VecDeque<String>,
    pub(crate) active_doc_id: Option<String>,
    pub(crate) blobs: BTreeMap<String, (IngestedBlobRecord, Arc<Vec<u8>>)>,
    /// Keys of queued blobs that no SQLite flush has stored yet.
    pub(crate) unpersisted_blobs: std::collections::BTreeSet<String>,
    /// Blobs that this device read from its store or the server, apart from its own `blobs`.
    #[cfg(feature = "cloud-sync")]
    pub(crate) fetched_blobs: crate::space_sync::FetchedBlobs,
    pub(crate) pending_persist_updates: Vec<(PendingDocUpdate, RowStamp)>,
    pub(crate) pending_deleted_docs: Vec<String>,
    pub(crate) doc_sync: DocSyncCoordinator,
    #[cfg(feature = "cloud-sync")]
    pub(crate) web_replica: bool,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) clock_receipts: ClockReceipts,
    media_replica_seed: String,
    next_media_seq: u64,
    remote_integration_max_steps: usize,
}

impl WorkspaceSession {
    /// Initialize a new in-memory workspace session backed by `WorkspaceDb`.
    pub fn new(
        space_id: impl Into<String>,
        user_id: impl Into<String>,
        client_id: u64,
        host_kind: HostKind,
        server_id: impl Into<String>,
        base_url: impl Into<String>,
        initial_now_ms: i64,
    ) -> ClientResult<Self> {
        let space_id = space_id.into();
        let mut db = WorkspaceDb::new(&space_id, user_id, client_id);
        db.initialize_meta()?;
        let _ = db.drain_pending_updates();
        Self::from_workspace_db(
            db,
            client_id,
            host_kind,
            server_id,
            base_url,
            initial_now_ms,
        )
    }

    /// Wrap an existing recovered [`WorkspaceDb`] (for example loaded from SQLite WAL).
    pub fn from_workspace_db(
        db: WorkspaceDb,
        client_id: u64,
        host_kind: HostKind,
        server_id: impl Into<String>,
        base_url: impl Into<String>,
        initial_now_ms: i64,
    ) -> ClientResult<Self> {
        let auth = AuthController::new(server_id, base_url, host_kind);
        Self::from_db(db, client_id, auth, initial_now_ms)
    }

    /// Open a workspace whose updates are written only to a local store.
    pub fn from_local_workspace_db(
        db: WorkspaceDb,
        client_id: u64,
        host_kind: HostKind,
        initial_now_ms: i64,
    ) -> ClientResult<Self> {
        let auth = AuthController::new("local", "", host_kind);
        Self::from_db(db, client_id, auth, initial_now_ms)
    }

    fn from_db(
        db: WorkspaceDb,
        client_id: u64,
        auth: AuthController,
        initial_now_ms: i64,
    ) -> ClientResult<Self> {
        let space_id = db.space_id().to_string();
        let user_id = db.user_id().to_string();
        let directory = StoreBackedDocDirectory::new(WorkspaceDirectory::new(db), initial_now_ms);
        #[cfg(feature = "cloud-sync")]
        let sync_scope = (!crate::server::is_local_server_id(auth.server_id()))
            .then(|| CanonicalOrigin::parse(auth.base_url()))
            .transpose()?
            .map(|origin| AccountScope {
                origin,
                user_id: user_id.clone(),
            });
        let media_replica_seed = generate_media_replica_seed_hex()?;
        Ok(Self {
            space_id,
            user_id,
            client_id,
            directory,
            auth,
            #[cfg(feature = "cloud-sync")]
            sync: None,
            #[cfg(feature = "cloud-sync")]
            awareness: Default::default(),
            #[cfg(feature = "cloud-sync")]
            sync_scope,
            #[cfg(feature = "cloud-sync")]
            ws_handle: None,
            edited_pages: None,
            edit_windows: BTreeMap::new(),
            open_docs: BTreeMap::new(),
            unopened_unpushed_docs: BTreeMap::new(),
            disk_baseline_doc_ids: BTreeSet::new(),
            unhydrated_pending_deltas: BTreeMap::new(),
            #[cfg(any(feature = "cloud-sync", test))]
            has_sqlite_backing: false,
            unverified_remote_docs: VecDeque::new(),
            evicted_remote_doc_ids: VecDeque::new(),
            active_doc_id: None,
            blobs: BTreeMap::new(),
            unpersisted_blobs: Default::default(),
            #[cfg(feature = "cloud-sync")]
            fetched_blobs: Default::default(),
            pending_persist_updates: Vec::new(),
            pending_deleted_docs: Vec::new(),
            doc_sync: DocSyncCoordinator::new(),
            #[cfg(feature = "cloud-sync")]
            web_replica: false,
            #[cfg(not(target_family = "wasm"))]
            clock_receipts: ClockReceipts::default(),
            media_replica_seed,
            next_media_seq: 1,
            remote_integration_max_steps:
                blocksuite_playground_doc::crdt_v1::DEFAULT_REMOTE_INTEGRATION_MAX_STEPS,
        })
    }

    pub const fn client_id(&self) -> u64 {
        self.client_id
    }

    /// Step budget enforced on untrusted remote network updates applied to this session.
    pub const fn remote_integration_max_steps(&self) -> usize {
        self.remote_integration_max_steps
    }

    /// Override the integration step budget enforced on untrusted remote network updates.
    pub fn set_remote_integration_max_steps(&mut self, max_steps: usize) {
        self.remote_integration_max_steps = max_steps;
    }

    pub fn loaded_doc_count(&self) -> usize {
        self.open_docs.len()
    }

    pub fn is_doc_loaded(&self, doc_id: &str) -> bool {
        self.open_docs.contains_key(doc_id)
    }

    pub fn is_doc_loading(&self, doc_id: &str) -> bool {
        self.doc_sync.is_loading(doc_id)
    }

    pub fn is_remote_doc_missing(&self, doc_id: &str) -> bool {
        self.doc_sync.is_missing_on_server(doc_id)
    }

    pub fn doc_sync(&self) -> &DocSyncCoordinator {
        &self.doc_sync
    }

    pub fn has_pending_push(&self, doc_id: &str) -> bool {
        self.doc_sync.has_pending_push(doc_id)
    }

    pub fn pending_push_doc_ids(&self) -> Vec<String> {
        self.doc_sync.pending_push_doc_ids()
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    pub fn active_doc_id(&self) -> Option<&str> {
        self.active_doc_id.as_deref()
    }

    /// The account of a cloud workspace, `None` for a local one.
    #[cfg(feature = "cloud-sync")]
    pub fn account_scope(&self) -> Option<&AccountScope> {
        self.sync_scope.as_ref()
    }

    pub fn auth(&self) -> &AuthController {
        &self.auth
    }

    pub fn directory(&self) -> &StoreBackedDocDirectory {
        &self.directory
    }

    pub fn directory_mut(&mut self) -> &mut StoreBackedDocDirectory {
        &mut self.directory
    }

    /// Connect a workspace to the peer selected by its host.
    #[cfg(feature = "cloud-sync")]
    pub fn bind_document_peer(
        &mut self,
        peer: Box<dyn crate::remote::DocumentPeer>,
    ) -> ClientResult<()> {
        if self.sync.is_some() {
            return Err(ClientError::Host(
                "workspace already has a document peer".into(),
            ));
        }
        self.sync_scope = Some(AccountScope {
            origin: CanonicalOrigin::parse(self.auth.base_url())?,
            user_id: self.user_id.clone(),
        });
        self.sync = Some(peer);
        Ok(())
    }

    #[cfg(not(feature = "cloud-sync"))]
    pub fn sync_status(&self) -> WorkspaceSyncStatus {
        WorkspaceSyncStatus::Offline
    }

    /// Return `true` when `doc_id` is settled on the remote server for this session.
    #[cfg(not(feature = "cloud-sync"))]
    pub fn is_doc_settled_on_server(&self, _doc_id: &str) -> bool {
        false
    }

    /// Create a new document in `StoreBackedDocDirectory`, seed its page skeleton, queue its
    /// pending updates into the peer, and return both the summary and pending updates
    /// ready for SQLite WAL persistence.
    pub fn create_document(
        &mut self,
        title: &str,
        mode: EditorDocMode,
        intent_id: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<(EditorDocSummary, Vec<PendingDocUpdate>)> {
        if let Some(op_id) = intent_id
            && !op_id.is_empty()
        {
            let derived_id = derive_page_id_for_op(&self.space_id, op_id);
            if self.doc_sync.is_permanently_deleted(&derived_id) {
                return Err(ClientError::DocNotFound(derived_id));
            }
        }
        self.directory.set_now_ms(now_ms);
        for u in self.directory.drain_pending_updates() {
            self.pending_persist_updates.push((u, RowStamp::UNPROVEN));
        }
        let summary = self
            .directory
            .create_linked_doc(title, mode, intent_id)
            .map_err(|e| ClientError::Store(e.to_string()))?;

        let doc_id = summary.id.as_str().to_string();
        if self.doc_sync.is_permanently_deleted(&doc_id) {
            return Err(ClientError::DocNotFound(doc_id));
        }
        let mut page = PageDocSession::new(&doc_id, self.client_id)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        let ts = now_ms.max(0) as u64;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: title.to_string(),
            },
            None,
            None,
            ts,
        )
        .map_err(|e| ClientError::Store(e.to_string()))?;
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, ts)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        page.add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            ts,
        )
        .map_err(|e| ClientError::Store(e.to_string()))?;
        page.add_block(
            "p-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note-1"),
            None,
            ts,
        )
        .map_err(|e| ClientError::Store(e.to_string()))?;

        let page_update = page
            .encode_update_v1()
            .map_err(|e| ClientError::Store(e.to_string()))?;
        if let Ok(snap) = page.read_page_snapshot_arc() {
            self.directory
                .upsert_doc_snapshot(&summary.id, snap, page.revision());
        }
        self.open_docs.insert(doc_id.clone(), page);
        self.active_doc_id = Some(doc_id.clone());

        let mut pending = self.directory.drain_pending_updates();
        pending.push(PendingDocUpdate {
            doc_id: doc_id.clone(),
            update: page_update,
        });
        for item in &pending {
            let intent = if item.doc_id == doc_id {
                PushIntent::Create
            } else {
                PushIntent::Update
            };
            self.push_local_doc_update(
                item.doc_id.as_str(),
                item.update.as_slice(),
                intent,
                now_ms,
            )?;
        }
        #[cfg(feature = "cloud-sync")]
        if self.is_sync_ready() {
            self.ensure_loaded_doc_synced(&doc_id, now_ms);
        }
        Ok((summary, pending))
    }

    /// Register an already-loaded [`PageDocSession`] (e.g. hydrated from SQLite WAL), replaying
    /// any local or remote deltas staged while the document was unhydrated.
    pub fn register_loaded_doc(&mut self, doc_id: impl Into<String>, mut page: PageDocSession) {
        let doc_id = doc_id.into();
        if self.doc_sync.is_permanently_deleted(&doc_id) {
            return;
        }
        if let Some(unopened) = self.unopened_unpushed_docs.remove(&doc_id)
            && let Ok(unopened_bytes) = unopened.encode_update_v1()
            && !unopened_bytes.is_empty()
            && unopened_bytes != [0, 0]
            && page.apply_remote_update_v1(&unopened_bytes).is_ok()
        {
            let _ = rotate_page_client_if_required(&mut page);
        }
        self.forget_unverified_remote_doc(&doc_id);
        let remote_err_ts = self.replay_and_drain_unhydrated_deltas(&doc_id, &mut page);
        if let Ok(snap) = page.read_page_snapshot_arc() {
            self.directory
                .upsert_doc_snapshot(&EditorDocId::new(&doc_id), snap, page.revision());
        }
        self.open_docs.insert(doc_id.clone(), page);
        #[cfg(feature = "cloud-sync")]
        if let Some(err_ts) = remote_err_ts {
            self.trigger_reconcile_after_remote_error(&doc_id, err_ts);
        }
        #[cfg(not(feature = "cloud-sync"))]
        let _ = remote_err_ts;
    }

    #[cfg(any(feature = "cloud-sync", not(target_family = "wasm")))]
    pub(crate) fn local_doc_update_v1(&self, doc_id: &str) -> Option<Vec<u8>> {
        self.open_docs
            .get(doc_id)
            .or_else(|| self.unopened_unpushed_docs.get(doc_id))
            .and_then(|p| p.encode_update_v1().ok())
    }

    /// True when the workspace root, a `db$*` or `userdata$*` table, or an in-memory subdoc holds `doc_id`.
    #[cfg(feature = "cloud-sync")]
    pub(crate) fn has_local_state(&self, doc_id: &str) -> bool {
        doc_id == self.space_id
            || parse_table_doc_id(doc_id, &self.user_id).is_some()
            || self.open_docs.contains_key(doc_id)
            || self.unopened_unpushed_docs.contains_key(doc_id)
    }

    /// Encode the whole in-memory state of `doc_id` (workspace root, `db$*` table, or subdoc).
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn local_doc_state_v1(&self, doc_id: &str) -> Option<Vec<u8>> {
        if doc_id == self.space_id {
            return self
                .directory
                .lock_directory()
                .db()
                .root()
                .encode_update_v1()
                .ok();
        }
        if let Some(table) = parse_table_doc_id(doc_id, &self.user_id) {
            return self
                .directory
                .lock_directory()
                .db()
                .table_doc(table)
                .and_then(|t| t.encode_update_v1().ok());
        }
        self.local_doc_update_v1(doc_id)
    }

    /// Number of subdocs that are in memory only to push their local changes, and not open.
    pub fn unopened_loaded_doc_count(&self) -> usize {
        self.unopened_unpushed_docs.len()
    }

    /// Millisecond document switch: sets `active_doc_id` and returns the cached [`PageDocSession`].
    pub fn open_document(&mut self, doc_id: &str) -> ClientResult<&PageDocSession> {
        if !self.open_docs.contains_key(doc_id) {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        }
        self.active_doc_id = Some(doc_id.to_string());
        self.open_docs
            .get(doc_id)
            .ok_or_else(|| ClientError::DocNotFound(doc_id.to_string()))
    }

    /// Mutably borrow the currently active [`PageDocSession`].
    pub fn active_doc_mut(&mut self) -> Option<&mut PageDocSession> {
        let id = self.active_doc_id.as_deref()?;
        self.open_docs.get_mut(id)
    }

    /// Return the current monotonic CRDT revision of `doc_id` if loaded in `open_docs`.
    pub fn doc_revision(&self, doc_id: &str) -> Option<u64> {
        self.open_docs.get(doc_id).map(|p| p.revision())
    }

    /// Iterate `(doc_id, revision)` pairs for all loaded documents in `open_docs` without copying.
    pub fn open_doc_revisions(&self) -> impl Iterator<Item = (&str, u64)> {
        self.open_docs
            .iter()
            .map(|(id, page)| (id.as_str(), page.revision()))
    }

    /// Read the typed [`PageSnapshot`] of `doc_id` if loaded.
    pub fn doc_snapshot(&self, doc_id: &str) -> Option<PageSnapshot> {
        self.open_docs
            .get(doc_id)
            .and_then(|p| p.read_page_snapshot().ok())
    }

    /// Export the full authoritative Yjs V1 CRDT update bytes of `doc_id` if loaded.
    pub fn doc_update_v1(&self, doc_id: &str) -> Option<Vec<u8>> {
        self.open_docs
            .get(doc_id)
            .and_then(|p| p.encode_update_v1().ok())
    }

    /// Query linked documents via [`WorkspaceDocDirectory`] (`@` mention search).
    pub fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        self.directory.query_linked_docs(req)
    }

    /// Push a local document incremental update into the peer (offline-safe).
    pub fn queue_doc_update(
        &mut self,
        doc_id: &str,
        update_v1: Vec<u8>,
        now_ms: i64,
    ) -> ClientResult<()> {
        let _ = self.push_local_doc_update(doc_id, update_v1, PushIntent::Update, now_ms)?;
        Ok(())
    }

    /// Ingest a picked local image or file into the active document at `(parent_id, insert_index)`:
    /// stores content-addressed blob bytes + metadata in the local blob map, queues upload,
    /// atomically inserts `affine:image` or `affine:attachment` (single-step undoable), and
    /// enqueues the CRDT update to the peer.
    pub fn ingest_picked_media(
        &mut self,
        doc_id: &str,
        parent_id: &str,
        insert_index: Option<u64>,
        input: &PickedMediaInput,
        now_ms: i64,
    ) -> ClientResult<InsertedMediaBlock> {
        let page = self
            .open_docs
            .get_mut(doc_id)
            .ok_or_else(|| ClientError::DocNotFound(doc_id.to_string()))?;
        let inserted = ingest_generated_media_into_doc_session(
            page,
            input,
            parent_id,
            insert_index,
            &self.media_replica_seed,
            &mut self.next_media_seq,
            now_ms,
        )?;
        if let Ok(snap) = page.read_page_snapshot_arc() {
            self.directory
                .upsert_doc_snapshot(&EditorDocId::new(doc_id), snap, page.revision());
        }
        self.blobs.insert(
            inserted.blob.key.clone(),
            (inserted.blob.clone(), Arc::new(input.bytes.clone())),
        );
        let push = self.push_local_doc_update(
            doc_id,
            inserted.update_v1.as_slice(),
            PushIntent::Update,
            now_ms,
        )?;
        if !inserted.update_v1.is_empty() && inserted.update_v1.as_slice() != [0, 0] {
            self.push_stamped_persist_update(
                PendingDocUpdate {
                    doc_id: doc_id.to_string(),
                    update: inserted.update_v1.clone(),
                },
                push.stamp(),
            );
            self.record_page_edit(doc_id, None, now_ms)?;
        }
        Ok(inserted)
    }

    /// Undo the last tracked edit on `doc_id` (e.g. single-step rollback of an inserted media block)
    /// and enqueue the resulting CRDT update to the peer.
    pub fn undo_doc(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<Option<Vec<u8>>> {
        let page = self
            .open_docs
            .get_mut(doc_id)
            .ok_or_else(|| ClientError::DocNotFound(doc_id.to_string()))?;
        let commit = page.undo().map_err(|e| ClientError::Store(e.to_string()))?;
        if let Ok(snap) = page.read_page_snapshot_arc() {
            self.directory
                .upsert_doc_snapshot(&EditorDocId::new(doc_id), snap, page.revision());
        }
        if let Some(c) = commit {
            let push = self.push_local_doc_update(
                doc_id,
                c.update.as_slice(),
                PushIntent::Update,
                now_ms,
            )?;
            if !c.update.is_empty() && c.update.as_slice() != [0, 0] {
                self.push_stamped_persist_update(
                    PendingDocUpdate {
                        doc_id: doc_id.to_string(),
                        update: c.update.clone(),
                    },
                    push.stamp(),
                );
                self.record_page_edit(doc_id, None, now_ms)?;
            }
            return Ok(Some(c.update));
        }
        Ok(None)
    }

    /// Mark a local blob as uploaded (updates `sync_status` pending count).
    pub fn mark_blob_uploaded(&mut self, blob_key: &str) -> bool {
        if let Some((rec, _)) = self.blobs.get_mut(blob_key) {
            rec.upload_state = BlobUploadState::Uploaded;
            return true;
        }
        false
    }

    /// Queue the bytes of an existing blob reference for upload without inserting a block.
    /// The key must be the SHA-256 key of the bytes. A key that is already queued keeps its state.
    /// The next `SqliteWorkspaceStore` flush stores a new blob before the documents.
    pub fn queue_blob_upload(
        &mut self,
        key: &str,
        bytes: Vec<u8>,
        mime_type: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.queue_shared_blob_upload(key, Arc::new(bytes), mime_type, now_ms)
    }

    /// Queue shared bytes of an existing blob reference for upload without cloning the payload.
    /// The key must be the SHA-256 key of the bytes. A key that is already queued keeps its state.
    /// The next `SqliteWorkspaceStore` flush stores a new blob before the documents.
    pub fn queue_shared_blob_upload(
        &mut self,
        key: &str,
        bytes: Arc<Vec<u8>>,
        mime_type: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        if bytes.is_empty() || !affine_store::blob::matches_blob_sha256(key, &bytes) {
            return Err(ClientError::Store(
                "The blob key does not match its content.".into(),
            ));
        }
        let mime_type = mime_type.trim().to_ascii_lowercase();
        let kind = if mime_type.starts_with("image/") && mime_type != "image/svg+xml" {
            PickedMediaKind::Image
        } else {
            PickedMediaKind::Attachment
        };
        if let std::collections::btree_map::Entry::Vacant(entry) = self.blobs.entry(key.to_owned())
        {
            let byte_size = bytes.len();
            entry.insert((
                IngestedBlobRecord {
                    key: key.to_owned(),
                    filename: key.to_owned(),
                    mime_type,
                    byte_size,
                    dimensions: None,
                    kind,
                    upload_state: BlobUploadState::Queued,
                    created_at_ms: now_ms,
                },
                bytes,
            ));
            self.unpersisted_blobs.insert(key.to_owned());
        }
        Ok(())
    }

    /// Keys of queued blobs that no SQLite flush has stored yet.
    pub fn unpersisted_blob_keys(&self) -> impl Iterator<Item = &str> {
        self.unpersisted_blobs.iter().map(String::as_str)
    }

    pub fn blob_record(&self, key: &str) -> Option<&IngestedBlobRecord> {
        self.blobs.get(key).map(|(rec, _)| rec)
    }

    pub fn blob_bytes(&self, key: &str) -> Option<&[u8]> {
        self.blobs.get(key).map(|(_, bytes)| bytes.as_slice())
    }

    pub fn blob_shared_bytes(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        self.blobs.get(key).map(|(_, bytes)| Arc::clone(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_blob_upload_checks_the_content_key_and_keeps_an_existing_record() {
        let mut session = WorkspaceSession::new(
            "ws-blobs",
            "u-1",
            7,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            1_000,
        )
        .expect("open session");
        let bytes = b"blob".to_vec();
        let key = affine_store::blob::compute_blob_key(&bytes);
        for (key, bytes) in [("wrong", bytes.clone()), (key.as_str(), Vec::new())] {
            assert!(
                session
                    .queue_blob_upload(key, bytes, "image/png", 1)
                    .is_err()
            );
        }
        assert!(session.blobs.is_empty());

        session
            .queue_blob_upload(&key, bytes.clone(), "image/png", 2)
            .expect("queue blob");
        session.mark_blob_uploaded(&key);
        session
            .queue_blob_upload(&key, bytes.clone(), "image/png", 3)
            .expect("queue blob again");
        let record = session.blob_record(&key).expect("blob record");
        assert_eq!(
            (record.kind, record.upload_state, record.created_at_ms),
            (PickedMediaKind::Image, BlobUploadState::Uploaded, 2)
        );
        assert_eq!(session.blob_bytes(&key), Some(bytes.as_slice()));
        assert_eq!(session.unpersisted_blobs, [key.clone()].into());

        let shared = Arc::new(b"shared-payload".to_vec());
        let shared_key = affine_store::blob::compute_blob_key(&shared);
        session
            .queue_shared_blob_upload(&shared_key, Arc::clone(&shared), "application/pdf", 10)
            .expect("queue shared blob");
        let stored_arc = session.blob_shared_bytes(&shared_key).expect("shared arc");
        assert!(Arc::ptr_eq(&stored_arc, &shared));
        session
            .queue_shared_blob_upload(
                &shared_key,
                Arc::new(b"shared-payload".to_vec()),
                "application/pdf",
                20,
            )
            .expect("duplicate enqueue keeps original arc");
        assert!(Arc::ptr_eq(
            &session.blob_shared_bytes(&shared_key).expect("shared arc"),
            &shared
        ));
        assert_eq!(
            session
                .unpersisted_blob_keys()
                .filter(|k| *k == shared_key)
                .count(),
            1
        );
    }
}

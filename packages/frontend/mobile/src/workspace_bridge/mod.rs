//! Live bridge connecting [`affine_client::WorkspaceSession`] (SQLite WAL + `SpaceSync` +
//! `StoreBackedDocDirectory` + blob ingestion) with [`MobileAppState`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use affine_client::{
    BlobUploadState, ClientResult, DirectKind, DirectoryError, DocQueryPage, DocQueryRequest,
    EditorDocMode, EditorDocSummary, IngestedBlobRecord, InsertedMediaBlock, Origin,
    PickedMediaInput, WorkspaceSession,
    domain::{CivilDate, property_table_revisions},
};
#[cfg(not(target_family = "wasm"))]
use affine_client::{HostBridge, SqliteWorkspaceStore};
#[cfg(not(target_family = "wasm"))]
use affine_store::PeerSyncEvent;
use affine_store::workspace_db::{
    FavoriteKind, FolderRow, PendingDocUpdate, UserdataTableName, WorkspaceDbTableName,
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};

use crate::state::{DocMode, MobileAppState, MobileDocBlock, MobileDocRecord, NavigationTargets};

pub(super) enum SnapshotBlock<'a> {
    Paragraph { id: &'a str, text: &'a str },
    Media(MobileDocBlock),
}

impl SnapshotBlock<'_> {
    pub(super) fn matches(&self, block: &MobileDocBlock) -> bool {
        match (self, block) {
            (
                Self::Paragraph { id, text },
                MobileDocBlock::Paragraph {
                    id: old,
                    text: body,
                },
            ) => *id == old && *text == body,
            (Self::Media(media), block) => media == block,
            _ => false,
        }
    }

    pub(super) fn into_block(self) -> MobileDocBlock {
        match self {
            Self::Paragraph { id, text } => MobileDocBlock::Paragraph {
                id: id.to_owned(),
                text: text.to_owned(),
            },
            Self::Media(block) => block,
        }
    }
}

pub(super) fn snapshot_blocks<'a>(
    snapshot: &'a PageSnapshot,
    blob_lookup: &'a impl Fn(&str) -> Option<IngestedBlobRecord>,
) -> impl Iterator<Item = SnapshotBlock<'a>> {
    snapshot
        .root
        .iter()
        .flat_map(|root| root.walk())
        .filter_map(move |node| match &node.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                (!text.plain.trim().is_empty()).then_some(SnapshotBlock::Paragraph {
                    id: &node.id,
                    text: &text.plain,
                })
            }
            BlockContent::Image {
                source_id,
                caption,
                width,
                height,
                ..
            } => {
                let meta = blob_lookup(source_id);
                let upload_state = meta
                    .as_ref()
                    .map_or(BlobUploadState::Queued, |m| m.upload_state);
                Some(SnapshotBlock::Media(MobileDocBlock::Image {
                    id: node.id.clone(),
                    blob_key: source_id.clone(),
                    caption: caption.clone(),
                    width: width.map(|v| v.max(1.0) as u32).unwrap_or(640),
                    height: height.map(|v| v.max(1.0) as u32).unwrap_or(400),
                    byte_size: meta.as_ref().map_or(0, |m| m.byte_size),
                    mime_type: meta.map_or_else(|| "image/png".to_string(), |m| m.mime_type),
                    upload_state,
                }))
            }
            BlockContent::Attachment {
                name,
                size,
                mime_type,
                source_id,
                ..
            } => {
                let meta = blob_lookup(source_id);
                Some(SnapshotBlock::Media(MobileDocBlock::Attachment {
                    id: node.id.clone(),
                    blob_key: source_id.clone(),
                    name: name.clone(),
                    mime_type: mime_type.clone(),
                    byte_size: (*size).max(0) as usize,
                    upload_state: meta.map_or(BlobUploadState::Queued, |m| m.upload_state),
                }))
            }
            BlockContent::SurfaceRef {
                reference,
                ref_flavour,
                caption,
            } => Some(SnapshotBlock::Media(MobileDocBlock::SurfaceRef {
                id: node.id.clone(),
                reference: reference.clone(),
                ref_flavour: ref_flavour.clone(),
                title: playground::PlaygroundView::surface_ref_target_title(snapshot, reference),
                caption: caption.clone(),
            })),
            _ => None,
        })
}

/// Convert a typed [`PageSnapshot`] into renderable mobile document blocks.
pub fn blocks_from_snapshot(
    snapshot: &PageSnapshot,
    blob_lookup: &impl Fn(&str) -> Option<IngestedBlobRecord>,
) -> Vec<MobileDocBlock> {
    snapshot_blocks(snapshot, blob_lookup)
        .map(SnapshotBlock::into_block)
        .collect()
}

/// The changes in `update` that a page with the state vector `base` does not have.
fn changes_after(doc_id: &str, update: &[u8], base: &[u8]) -> ClientResult<Vec<u8>> {
    let changes = || -> Result<Vec<u8>, blocksuite_playground_doc::DocError> {
        let mut page = blocksuite_playground_doc::session::PageDocSession::new(doc_id, 1)?;
        page.apply_remote_update_v1(update)?;
        page.encode_diff_v1(base)
    };
    changes().map_err(|e| affine_client::ClientError::Store(e.to_string()))
}

/// Live workspace controller synchronizing [`WorkspaceSession`] into [`MobileAppState`].
pub struct MobileWorkspaceBridge {
    session: WorkspaceSession,
    /// CRDT cache revision of each document whose bytes the session already has.
    synced_crdt_rev: HashMap<String, u64>,
    /// CRDT cache generation after the last forward pass.
    synced_crdt_generation: Option<u64>,
    synced_state_title: HashMap<String, String>,
    /// `(docs revision, bulk revision)` of the document list after the last title pass.
    synced_docs: Option<(u64, u64)>,
    // Advance only after projecting the session back into the shell. A local merge can
    // also contain peer edits that the shell has not observed yet.
    projected_session_rev: HashMap<String, (affine_client::DocInstanceGen, u64)>,
    projected_root_rev: Option<u64>,
    projected_folders_rev: Option<u64>,
    projected_doc_props_rev: Option<u64>,
    projected_custom_props_rev: Option<u64>,
    projected_filter_date: Option<CivilDate>,
    projected_favorites_rev: Option<u64>,
    pruned_non_session_docs: bool,
    /// Root-document page IDs of the last projection and the workspace it went into, so a page
    /// that leaves the root document leaves the shell too while shell-only drafts stay.
    session_doc_ids: HashSet<String>,
    projected_workspace: Option<String>,
    merged_crdt_bytes: u64,
    /// Imported media bytes that the shell keeps and SQLite does not hold yet, by blob key.
    pending_blobs: BTreeMap<String, affine_client::enable_cloud::SourceBlob>,
    /// Blob keys that SQLite already holds.
    stored_blobs: HashSet<String>,
    #[cfg(not(target_family = "wasm"))]
    rejected_picked_blobs: BTreeSet<String>,
    /// The documents that committed flushes wrote since the shell last took them.
    #[cfg(not(target_family = "wasm"))]
    written_docs: BTreeSet<String>,
    #[cfg(not(target_family = "wasm"))]
    cloud_blob_uploads: Option<blobs::CloudBlobUploads>,
    /// Journal dates of newly created shell documents whose initial `set_doc_journal_date` has
    /// not yet succeeded, so retries never resurrect a remotely cleared `journal_date` on an
    /// existing document or lose the date across projections.
    pending_journal_dates: BTreeMap<String, String>,
    #[cfg(test)]
    pub(crate) fail_next_journal_date_write: bool,
}

impl MobileWorkspaceBridge {
    /// Whether the session is the workspace `ws`: the same ID of the same account, `None` for a
    /// local workspace on both sides.
    pub fn is_for(&self, ws: &crate::state::WorkspaceData) -> bool {
        self.session.space_id() == ws.scope.workspace_id
            && self.session.account_scope() == crate::state::workspace_account_scope(ws).as_ref()
    }

    pub fn new(session: WorkspaceSession) -> Self {
        Self {
            session,
            synced_crdt_rev: HashMap::new(),
            synced_crdt_generation: None,
            synced_state_title: HashMap::new(),
            synced_docs: None,
            projected_session_rev: HashMap::new(),
            projected_root_rev: None,
            projected_folders_rev: None,
            projected_doc_props_rev: None,
            projected_custom_props_rev: None,
            projected_filter_date: None,
            projected_favorites_rev: None,
            pruned_non_session_docs: false,
            session_doc_ids: HashSet::new(),
            projected_workspace: None,
            merged_crdt_bytes: 0,
            pending_blobs: BTreeMap::new(),
            stored_blobs: HashSet::new(),
            #[cfg(not(target_family = "wasm"))]
            rejected_picked_blobs: BTreeSet::new(),
            #[cfg(not(target_family = "wasm"))]
            written_docs: BTreeSet::new(),
            #[cfg(not(target_family = "wasm"))]
            cloud_blob_uploads: None,
            pending_journal_dates: BTreeMap::new(),
            #[cfg(test)]
            fail_next_journal_date_write: false,
        }
    }

    pub fn session(&self) -> &WorkspaceSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut WorkspaceSession {
        &mut self.session
    }

    /// Forget what the shell got of the pages that the session released.
    pub(super) fn release_projected_page(&mut self, state: &mut MobileAppState, doc_id: &str) {
        state.active_workspace_mut().release_page(doc_id);
        self.synced_crdt_rev.remove(doc_id);
        self.projected_session_rev.remove(doc_id);
    }

    /// Fail the next merge of the shell before it takes an edit. `doc_id` is any page.
    #[cfg(test)]
    pub(crate) fn fail_next_merge(&mut self, doc_id: &str) {
        (self.pending_journal_dates).insert(doc_id.to_owned(), "2026-12-20".to_owned());
        self.fail_next_journal_date_write = true;
    }

    /// Whether the session can write into the active workspace of `state`: it is the same
    /// workspace of the same account, and its permission stands.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn can_project(&self, state: &MobileAppState) -> bool {
        self.is_for(state.active_workspace())
            && self.session.sync_status() != affine_client::WorkspaceSyncStatus::PermissionRevoked
    }

    /// Keep the session state of the loaded document `doc_id` in the shell cache. Bytes that
    /// the cache holds already stay.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn cache_doc_bytes(&mut self, state: &mut MobileAppState, doc_id: &str) {
        if self.can_project(state) && state.active_workspace().doc_crdt_revision(doc_id).is_none() {
            self.sync_single_doc_into_state(state, doc_id, true);
        }
    }

    /// Total CRDT bytes that forward syncs read from the shell cache and merged into the session.
    pub fn merged_crdt_bytes(&self) -> u64 {
        self.merged_crdt_bytes
    }

    pub(super) fn session_allows_write(&self) -> bool {
        self.session.sync_status() != affine_client::WorkspaceSyncStatus::PermissionRevoked
    }

    pub(crate) fn can_write_active_workspace(&self, state: &MobileAppState) -> bool {
        self.is_for(state.active_workspace())
            && self.session_allows_write()
            && !state.active_workspace_read_only()
    }

    pub(crate) fn can_write_active_doc(
        &self,
        state: &MobileAppState,
        ws_id: &str,
        doc_id: &str,
    ) -> bool {
        ws_id == self.session.space_id()
            && self.is_for(state.active_workspace())
            && self.session_allows_write()
            && state.can_write_doc(ws_id, doc_id)
    }

    /// Merge an incremental Yjs V1 diff (`encode_diff_v1`) from the embedded editor directly into
    /// `self.session` without re-hashing or cloning the whole document.
    pub fn merge_local_doc_diff(
        &mut self,
        doc_id: &str,
        diff_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<bool> {
        if !self.session_allows_write() || diff_v1.is_empty() || diff_v1 == [0, 0] {
            return Ok(false);
        }
        self.session.merge_local_doc_update(doc_id, diff_v1, now_ms)
    }

    /// Merge any newer authoritative Yjs V1 CRDT updates written by the embedded `PlaygroundView`
    /// and any shell-level title renames in `state` back into `self.session`. Unchanged caches
    /// cost O(1); changed ones cost O(changed documents) without reading unchanged bytes.
    pub fn sync_from_state(&mut self, state: &MobileAppState, now_ms: i64) -> ClientResult<usize> {
        if !self.can_write_active_workspace(state) {
            return Ok(0);
        }
        self.sync_from_workspace(state.active_workspace(), now_ms)
    }

    fn write_pending_journal_date(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let Some(date) = self.pending_journal_dates.get(doc_id).cloned() else {
            return Ok(false);
        };
        #[cfg(test)]
        if std::mem::take(&mut self.fail_next_journal_date_write) {
            return Err(affine_client::ClientError::Store(
                "injected journal_date write failure".into(),
            ));
        }
        self.session
            .set_doc_journal_date(doc_id, date.as_str(), now_ms)?;
        self.pending_journal_dates.remove(doc_id);
        Ok(true)
    }

    fn ensure_shell_page_registered(
        &mut self,
        doc: &MobileDocRecord,
        explicit_journal_date: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if doc.trashed || self.session.is_permanently_deleted(&doc.id) {
            return Ok(false);
        }
        let id = affine_store::directory::DocId::new(&doc.id)?;
        let is_new = self
            .session
            .directory()
            .lock_directory()
            .get_doc(&id)?
            .is_none();
        if is_new && let Some(date) = explicit_journal_date.or(doc.journal_date.as_deref()) {
            self.pending_journal_dates
                .entry(doc.id.clone())
                .or_insert_with(|| date.to_owned());
        }
        self.session
            .register_shell_page(id, &doc.title, doc.primary_mode, now_ms)?;
        self.write_pending_journal_date(&doc.id, now_ms)
    }

    /// Register newly created shell documents (including unseeded `CreateDoc`s without CRDT
    /// updates) into `self.session` and merge any initial CRDT updates.
    ///
    /// Returns `Ok(true)` only when this bridge matches `ws`, is writable, and every queued
    /// document was present in `ws` (or already in `self.session`) and registered.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn register_created_docs(
        &mut self,
        ws: &crate::state::WorkspaceData,
        created: &[(String, Option<String>)],
        now_ms: i64,
    ) -> ClientResult<bool> {
        if !self.is_for(ws) || !self.session_allows_write() || ws.catalog_read_only {
            return Ok(false);
        }
        let mut all_present = true;
        for (doc_id, journal_date) in created {
            if let Some(doc) = ws.doc(doc_id) {
                self.ensure_shell_page_registered(doc, journal_date.as_deref(), now_ms)?;
            } else {
                let already_in_session = affine_store::directory::DocId::new(doc_id)
                    .ok()
                    .and_then(|id| {
                        self.session
                            .directory()
                            .lock_directory()
                            .get_doc(&id)
                            .ok()
                            .flatten()
                    })
                    .is_some();
                if !already_in_session {
                    all_present = false;
                }
            }
        }
        self.sync_from_workspace(ws, now_ms)?;
        Ok(all_present)
    }

    pub(crate) fn sync_from_workspace(
        &mut self,
        ws: &crate::state::WorkspaceData,
        now_ms: i64,
    ) -> ClientResult<usize> {
        if !self.is_for(ws) || !self.session_allows_write() || ws.catalog_read_only {
            return Ok(0);
        }
        self.queue_local_blobs(ws);
        let mut merged = 0usize;
        let pending_journals: Vec<String> = self.pending_journal_dates.keys().cloned().collect();
        for doc_id in pending_journals {
            if self.session.is_permanently_deleted(&doc_id) {
                self.pending_journal_dates.remove(&doc_id);
                continue;
            }
            if self.write_pending_journal_date(&doc_id, now_ms)? {
                merged += 1;
            }
        }
        let generation = ws.crdt_generation();
        if self.synced_crdt_generation != Some(generation) {
            for (doc_id, rev, update_v1) in ws.crdt_updates_since(0) {
                if self.synced_crdt_rev.get(doc_id) == Some(&rev) {
                    continue;
                }
                // Bytes that the shell read from the store are no local edit.
                if ws.is_stored_page_unedited(doc_id) {
                    self.synced_crdt_rev.insert(doc_id.to_string(), rev);
                    continue;
                }
                self.merged_crdt_bytes += update_v1.len() as u64;
                // A document that the shell created (such as a linked document with its first
                // content) joins the workspace root before its content.
                if let Some(doc) = ws.doc(doc_id)
                    && self.ensure_shell_page_registered(doc, None, now_ms)?
                {
                    merged += 1;
                }
                // The session does not hold the page yet: give it only the edits after the stored
                // content.
                let edits = match ws.stored_page_base(doc_id) {
                    Some(base) if !self.session.is_doc_loaded(doc_id) => {
                        Some(changes_after(doc_id, update_v1, base)?)
                    }
                    _ => None,
                };
                let changed = match edits {
                    Some(edits) => self.merge_local_doc_diff(doc_id, &edits, now_ms)?,
                    None => self
                        .session
                        .merge_local_doc_update(doc_id, update_v1, now_ms)?,
                };
                merged += usize::from(changed);
                self.synced_crdt_rev.insert(doc_id.to_string(), rev);
            }
            self.synced_crdt_generation = Some(generation);
        }
        let docs_now = (ws.docs_revision(), ws.doc_bulk_revision());
        if self.synced_docs != Some(docs_now) {
            let changed: Option<Vec<&str>> = match self.synced_docs {
                Some((since, bulk)) => ws.doc_changes_since(since, bulk).map(Iterator::collect),
                None => None,
            };
            match changed {
                Some(ids) => {
                    for doc in ids.into_iter().filter_map(|id| ws.doc(id)) {
                        merged += self.sync_title(doc, now_ms)?;
                    }
                }
                None => {
                    for doc in ws.docs() {
                        merged += self.sync_title(doc, now_ms)?;
                    }
                }
            }
            self.synced_docs = Some(docs_now);
        }
        Ok(merged)
    }

    fn sync_title(&mut self, doc: &MobileDocRecord, now_ms: i64) -> ClientResult<usize> {
        let previously_synced = self.synced_state_title.get(&doc.id).map(String::as_str);
        if previously_synced == Some(doc.title.as_str())
            || (doc.title.is_empty() && previously_synced.is_none())
        {
            return Ok(0);
        }
        let current_root_title = self
            .session
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page(&doc.id)
            .ok()
            .flatten()
            .map(|p| p.title);
        let renamed = current_root_title
            .as_deref()
            .is_some_and(|title| title != doc.title.as_str())
            && self.session.rename_document(&doc.id, &doc.title, now_ms)?;
        self.synced_state_title
            .insert(doc.id.clone(), doc.title.clone());
        Ok(usize::from(renamed))
    }

    /// Merge live shell CRDT edits in `state` into `self.session`, then flush the session through
    /// [`SqliteWorkspaceStore::flush_session_mutations`] in one SQLite transaction: CRDT updates
    /// with their local clocks, permanent deletions, remote-delete tombstones, and `pushed_clock`
    /// advances. Returns the number of committed update rows.
    #[cfg(not(target_family = "wasm"))]
    pub async fn flush_session_mutations(
        &mut self,
        state: &MobileAppState,
        store: &SqliteWorkspaceStore,
        now_ms: i64,
    ) -> ClientResult<usize> {
        self.sync_from_state(state, now_ms)?;
        self.commit_to_store(store, now_ms).await
    }

    /// Flush the mounted session and send its pending frames on the bound transport.
    #[cfg(not(target_family = "wasm"))]
    pub async fn on_sync_tick(
        &mut self,
        store: &SqliteWorkspaceStore,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        self.store_pending_blobs(store).await?;
        self.restore_blob_uploads(store, now_ms).await?;
        store
            .on_sync_tick_noting(
                &mut self.session,
                host,
                ws_url,
                now_ms,
                &mut self.written_docs,
            )
            .await
    }

    /// Take the documents that committed flushes wrote since the last call.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn take_written_docs(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.written_docs)
    }

    fn forget_bridged_docs<'a>(&mut self, ids: impl IntoIterator<Item = &'a String>) {
        for id in ids {
            self.synced_crdt_rev.remove(id);
            self.synced_state_title.remove(id);
            self.projected_session_rev.remove(id);
        }
    }

    /// Create a document in the live `WorkspaceSession` + `StoreBackedDocDirectory`,
    /// mirror it into `MobileAppState`, and open it immediately.
    pub fn create_and_open_document(
        &mut self,
        state: &mut MobileAppState,
        title: &str,
        intent_id: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<(EditorDocSummary, Vec<PendingDocUpdate>)> {
        self.create_document_from(
            state,
            title,
            intent_id,
            Origin::Direct(DirectKind::AllDocs),
            now_ms,
        )
    }

    fn create_document_from(
        &mut self,
        state: &mut MobileAppState,
        title: &str,
        intent_id: Option<&str>,
        origin: Origin,
        now_ms: i64,
    ) -> ClientResult<(EditorDocSummary, Vec<PendingDocUpdate>)> {
        if !self.can_write_active_workspace(state) {
            return Err(affine_client::ClientError::Store(
                "workspace is read-only".into(),
            ));
        }
        self.sync_from_state(state, now_ms)?;
        let (summary, pending) =
            self.session
                .create_document(title, EditorDocMode::Page, intent_id, now_ms)?;
        let doc_id = summary.id.as_str().to_string();
        let ws = state.active_workspace_mut();
        if ws.doc(&doc_id).is_none() {
            ws.docs_mut().insert(
                0,
                MobileDocRecord {
                    id: doc_id.clone(),
                    title: summary.title.clone(),
                    body_preview: String::new(),
                    tags: Vec::new(),
                    updated_date_ms: None,
                    updated_at_ms: summary.updated_at_ms,
                    is_favorite: false,
                    trashed: false,
                    journal_date: None,
                    primary_mode: DocMode::Page,
                    clock: 1,
                    outgoing_edges: Vec::new(),
                    blocks: Vec::new(),
                },
            );
            ws.link_graph.replace_edges(&doc_id, Vec::new(), 1);
            ws.summary.doc_count = ws.active_doc_count();
        }
        state.open_doc(&doc_id, origin);
        self.sync_into_state(state, now_ms);
        Ok((summary, pending))
    }

    /// Millisecond switch to `doc_id` across both `WorkspaceSession` and `MobileAppState`.
    ///
    /// Flushes any dirty embedded editor CRDT edits in O(1), ensures root metadata is current,
    /// projects only `doc_id`'s CRDT update and blocks on demand (O(1) independent of total
    /// workspace doc count), and switches the active route to `doc_id`.
    pub fn open_document(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.prepare_document(state, doc_id, now_ms)?;
        state.open_document(doc_id, state.last_now_ms);
        Ok(())
    }

    fn prepare_document(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.sync_from_state(state, now_ms)?;
        let _ = self.session.open_document(doc_id)?;
        self.sync_root_and_folders_into_state(state);
        self.sync_single_doc_into_state(state, doc_id, true);
        Ok(())
    }

    /// Query `@` mention candidates through the live `WorkspaceDocDirectory`.
    pub fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        self.session.query_linked_docs(req)
    }

    /// Ingest a host-picked image or attachment into `doc_id` at `(parent_id, insert_index)`,
    /// storing content-addressed blob metadata and updating `MobileAppState` blocks.
    pub fn ingest_picked_media(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        parent_id: &str,
        insert_index: Option<u64>,
        input: &PickedMediaInput,
        now_ms: i64,
    ) -> ClientResult<InsertedMediaBlock> {
        let ws_id = self.session.space_id().to_owned();
        if !self.can_write_active_doc(state, &ws_id, doc_id) {
            return Err(affine_client::ClientError::Store(
                "document is read-only".into(),
            ));
        }
        let inserted =
            self.session
                .ingest_picked_media(doc_id, parent_id, insert_index, input, now_ms)?;
        self.sync_into_state(state, now_ms);
        Ok(inserted)
    }

    /// Perform a single-step CRDT undo on `doc_id` and synchronize the updated blocks into `state`.
    pub fn undo_doc(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let ws_id = self.session.space_id().to_owned();
        if !self.can_write_active_doc(state, &ws_id, doc_id) {
            return Ok(false);
        }
        let undone = self.session.undo_doc(doc_id, now_ms)?.is_some();
        self.sync_into_state(state, now_ms);
        Ok(undone)
    }
}

mod blobs;
#[cfg(not(target_family = "wasm"))]
pub(crate) use blobs::CloudBlobSync;
#[cfg(not(target_family = "wasm"))]
pub use blobs::{
    begin_mobile_network_host_epoch, end_mobile_network_host_epoch, mobile_network_metering,
    set_mobile_network_metering, set_mobile_network_metering_for_epoch,
};
mod builtin_props;
mod collections;
mod ops;
mod projection;

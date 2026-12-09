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
    DocPropertiesRow, FavoriteKind, FolderRow, PendingDocUpdate, UserdataTableName,
    WorkspaceDbTableName,
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};

use crate::state::{DocMode, MobileAppState, MobileDocBlock, MobileDocRecord, NavigationTargets};

fn body_preview_from_blocks(blocks: &[MobileDocBlock]) -> String {
    blocks
        .iter()
        .find_map(|block| match block {
            MobileDocBlock::Paragraph { text, .. } => {
                let trimmed = text.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// Convert a typed [`PageSnapshot`] into renderable mobile document blocks.
pub fn blocks_from_snapshot(
    snapshot: &PageSnapshot,
    blob_lookup: &impl Fn(&str) -> Option<IngestedBlobRecord>,
) -> Vec<MobileDocBlock> {
    let Some(root) = &snapshot.root else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for node in root.walk() {
        match &node.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                if !text.plain.trim().is_empty() {
                    out.push(MobileDocBlock::Paragraph {
                        id: node.id.clone(),
                        text: text.plain.clone(),
                    });
                }
            }
            BlockContent::Image {
                source_id,
                caption,
                width,
                height,
                ..
            } => {
                let key = source_id.clone();
                let meta = blob_lookup(&key);
                out.push(MobileDocBlock::Image {
                    id: node.id.clone(),
                    blob_key: key,
                    caption: caption.clone(),
                    width: width.map(|v| v.max(1.0) as u32).unwrap_or(640),
                    height: height.map(|v| v.max(1.0) as u32).unwrap_or(400),
                    byte_size: meta.as_ref().map_or(0, |m| m.byte_size),
                    mime_type: meta
                        .as_ref()
                        .map_or_else(|| "image/png".to_string(), |m| m.mime_type.clone()),
                    upload_state: meta
                        .as_ref()
                        .map_or(BlobUploadState::Queued, |m| m.upload_state),
                });
            }
            BlockContent::Attachment {
                name,
                size,
                mime_type,
                source_id,
                ..
            } => {
                let key = source_id.clone();
                let meta = blob_lookup(&key);
                out.push(MobileDocBlock::Attachment {
                    id: node.id.clone(),
                    blob_key: key,
                    name: name.clone(),
                    mime_type: mime_type.clone(),
                    byte_size: (*size).max(0) as usize,
                    upload_state: meta
                        .as_ref()
                        .map_or(BlobUploadState::Queued, |m| m.upload_state),
                });
            }
            _ => {}
        }
    }
    out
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
    projected_session_rev: HashMap<String, u64>,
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
}

impl MobileWorkspaceBridge {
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
        }
    }

    pub fn session(&self) -> &WorkspaceSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut WorkspaceSession {
        &mut self.session
    }

    /// Total CRDT bytes that forward syncs read from the shell cache and merged into the session.
    pub fn merged_crdt_bytes(&self) -> u64 {
        self.merged_crdt_bytes
    }

    /// Merge an incremental Yjs V1 diff (`encode_diff_v1`) from the embedded editor directly into
    /// `self.session` without re-hashing or cloning the whole document.
    pub fn merge_local_doc_diff(
        &mut self,
        doc_id: &str,
        diff_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<bool> {
        if diff_v1.is_empty() || diff_v1 == [0, 0] {
            return Ok(false);
        }
        self.session.merge_local_doc_update(doc_id, diff_v1, now_ms)
    }

    /// Merge any newer authoritative Yjs V1 CRDT updates written by the embedded `PlaygroundView`
    /// and any shell-level title renames in `state` back into `self.session`. Unchanged caches
    /// cost O(1); changed ones cost O(changed documents) without reading unchanged bytes.
    pub fn sync_from_state(&mut self, state: &MobileAppState, now_ms: i64) -> ClientResult<usize> {
        self.sync_from_workspace(state.active_workspace(), now_ms)
    }

    pub(crate) fn sync_from_workspace(
        &mut self,
        ws: &crate::state::WorkspaceData,
        now_ms: i64,
    ) -> ClientResult<usize> {
        self.queue_local_blobs(ws);
        let mut merged = 0usize;
        let generation = ws.crdt_generation();
        if self.synced_crdt_generation != Some(generation) {
            for (doc_id, rev, update_v1) in ws.crdt_updates_since(0) {
                if self.synced_crdt_rev.get(doc_id) == Some(&rev) {
                    continue;
                }
                self.merged_crdt_bytes += update_v1.len() as u64;
                // A document that the shell created (such as a linked document with its first
                // content) joins the workspace root before its content.
                if let Some(doc) = ws.doc(doc_id).filter(|doc| !doc.trashed)
                    && !self.session.is_permanently_deleted(doc_id)
                {
                    let id = affine_store::directory::DocId::new(doc_id)?;
                    let mut directory = self.session.directory().lock_directory();
                    if directory.get_doc(&id)?.is_none() {
                        directory.create_doc(affine_store::directory::CreateDocRequest {
                            id: affine_store::directory::CreateDocId::explicit(id),
                            title: doc.title.clone(),
                            mode: doc.primary_mode,
                            now_ms,
                        })?;
                    }
                }
                if self
                    .session
                    .merge_local_doc_update(doc_id, update_v1, now_ms)?
                {
                    merged += 1;
                }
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
        if doc.title.is_empty()
            || self.synced_state_title.get(&doc.id).map(String::as_str) == Some(doc.title.as_str())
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
        store
            .on_sync_tick(&mut self.session, host, ws_url, now_ms)
            .await
    }

    fn forget_bridged_docs<'a>(&mut self, ids: impl IntoIterator<Item = &'a String>) {
        for id in ids {
            self.synced_crdt_rev.remove(id);
            self.synced_state_title.remove(id);
            self.projected_session_rev.remove(id);
        }
    }

    /// Project `db$folders` into `state` when its revision changed.
    fn sync_folders_into_state(&mut self, state: &mut MobileAppState, folders_rev: u64) {
        if self.projected_folders_rev == Some(folders_rev) {
            return;
        }
        let persisted_folders: Vec<FolderRow> = {
            let dir = self.session.directory().lock_directory();
            dir.db()
                .db_table(WorkspaceDbTableName::Folders)
                .and_then(|table| table.list_rows::<FolderRow>().ok())
                .unwrap_or_default()
        };
        let persisted_ids: HashSet<&str> =
            persisted_folders.iter().map(|r| r.id.as_str()).collect();
        let ws = state.active_workspace_mut();
        let before_len = ws.folder_rows.len();
        ws.folder_rows
            .retain(|r| persisted_ids.contains(r.id.as_str()));
        let mut folders_changed = ws.folder_rows.len() != before_len;
        let mut folder_idx: HashMap<String, usize> = ws
            .folder_rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.clone(), i))
            .collect();
        for row in persisted_folders {
            if let Some(&idx) = folder_idx.get(&row.id) {
                if ws.folder_rows[idx] != row {
                    ws.folder_rows[idx] = row;
                    folders_changed = true;
                }
            } else {
                let idx = ws.folder_rows.len();
                folder_idx.insert(row.id.clone(), idx);
                ws.folder_rows.push(row);
                folders_changed = true;
            }
        }
        if folders_changed {
            ws.folder_revision += 1;
        }
        self.projected_folders_rev = Some(folders_rev);
    }

    /// Project root metadata, folders, document properties, and favorites when their revisions change.
    /// Pages that left the root document (for example after a permanent delete in another
    /// session) leave the shell with their cached bytes; shell-only drafts that never reached
    /// the root document stay. The first projection evicts non-session showcase docs.
    fn sync_root_and_folders_into_state(&mut self, state: &mut MobileAppState, now_ms: i64) {
        let (root_rev, folders_rev, props_rev, favorites_rev, custom_props_rev) = {
            let dir = self.session.directory().lock_directory();
            let db = dir.db();
            let root_rev = db.root().revision();
            let folders_rev = db
                .db_table(WorkspaceDbTableName::Folders)
                .map(|t| t.revision())
                .unwrap_or(0);
            let props_rev = db
                .db_table(WorkspaceDbTableName::DocProperties)
                .map(|table| table.revision())
                .unwrap_or(0);
            let favorites_rev = db
                .userdata_table(UserdataTableName::Favorite)
                .map(|table| table.revision());
            (
                root_rev,
                folders_rev,
                props_rev,
                favorites_rev,
                property_table_revisions(db).0,
            )
        };
        let today = CivilDate::parse(&state.today_date);
        self.sync_folders_into_state(state, folders_rev);
        if self.projected_root_rev == Some(root_rev)
            && self.projected_doc_props_rev == Some(props_rev)
            && self.projected_favorites_rev == favorites_rev
            && self.projected_custom_props_rev == custom_props_rev
            && self.projected_filter_date == today
        {
            return;
        }
        let (persisted_pages, journals, favorite_records, edgeless, targets) = {
            let dir = self.session.directory().lock_directory();
            let db = dir.db();
            let pages = db.root().list_pages().unwrap_or_default();
            // The tag options of `meta.properties.tags` are the only tags a document can carry.
            let raw_tags = db
                .root()
                .navigation_tags()
                .ok()
                .flatten()
                .unwrap_or_default();
            let mut tags = Vec::with_capacity(raw_tags.len());
            let mut tag_colors = BTreeMap::new();
            for tag in raw_tags {
                if !tag.color.is_empty() {
                    tag_colors.insert(tag.id.clone(), tag.color);
                }
                tags.push((tag.id, tag.name));
            }
            let (collections, collection_rules) = collections::project(db, today, &tags);
            let prop_rows = db
                .db_table(WorkspaceDbTableName::DocProperties)
                .and_then(|table| table.list_rows::<DocPropertiesRow>().ok())
                .unwrap_or_default();
            let mut journals = BTreeMap::new();
            let favorite_records = db.favorites();
            let mut edgeless = HashSet::new();
            let mut page_widths = BTreeMap::new();
            for row in prop_rows {
                if DocMode::from_wire(row.primary_mode.as_deref()) == DocMode::Edgeless {
                    edgeless.insert(row.id.clone());
                }
                if let Some(date) = row.journal {
                    journals.insert(row.id.clone(), date);
                }
                if let Some(width @ ("standard" | "fullWidth")) = row.page_width.as_deref() {
                    page_widths.insert(row.id, width.to_string());
                }
            }
            let targets = NavigationTargets {
                tags,
                tag_colors,
                collections,
                collection_rules,
                page_widths,
                doc_properties: collections::doc_properties(db),
            };
            (pages, journals, favorite_records, edgeless, targets)
        };
        let persisted_ids: HashSet<String> = persisted_pages.iter().map(|p| p.id.clone()).collect();
        let ws_id = state.active_workspace_id().to_string();
        if !self.pruned_non_session_docs {
            let ws = state.active_workspace_mut();
            ws.docs_mut().retain(|d| persisted_ids.contains(&d.id));
            let stale: Vec<String> = ws
                .doc_crdt_updates()
                .keys()
                .filter(|id| !persisted_ids.contains(*id))
                .cloned()
                .collect();
            for id in &stale {
                ws.remove_doc_crdt_update(id);
            }
            self.synced_crdt_rev
                .retain(|id, _| persisted_ids.contains(id));
            self.synced_state_title
                .retain(|id, _| persisted_ids.contains(id));
            self.projected_session_rev
                .retain(|id, _| persisted_ids.contains(id));
            self.pruned_non_session_docs = true;
        } else if self.projected_workspace.as_deref() == Some(ws_id.as_str()) {
            let removed: BTreeSet<String> = self
                .session_doc_ids
                .iter()
                .filter(|id| !persisted_ids.contains(*id) && state.doc_by_id(id).is_some())
                .cloned()
                .collect();
            if !removed.is_empty() {
                state.forget_docs(&removed, now_ms as f64);
                self.forget_bridged_docs(&removed);
            }
        }
        let ws = state.active_workspace_mut();
        ws.set_navigation_targets(targets);
        let favorites: HashSet<_> = favorite_records
            .iter()
            .filter(|record| record.target.kind == FavoriteKind::Doc)
            .map(|record| record.target.id.as_str())
            .collect();
        let mut added = Vec::new();
        for page in persisted_pages {
            let updated_at_ms = page.updated_date_ms.unwrap_or(page.create_date_ms);
            ws.doc_created_ms
                .insert(page.id.clone(), page.create_date_ms);
            let journal_date = journals.get(&page.id).cloned();
            let is_favorite = favorites.contains(page.id.as_str());
            let primary_mode = if edgeless.contains(&page.id) {
                DocMode::Edgeless
            } else {
                DocMode::Page
            };
            if let Some(existing) = ws.doc(&page.id) {
                let title = if page.title.is_empty() {
                    existing.title.clone()
                } else {
                    page.title
                };
                let unchanged = existing.title == title
                    && existing.tags == page.tags
                    && existing.updated_at_ms == updated_at_ms
                    && existing.is_favorite == is_favorite
                    && existing.trashed == page.trashed
                    && existing.journal_date == journal_date
                    && existing.primary_mode == primary_mode;
                if !unchanged && let Some(doc) = ws.doc_mut(&page.id) {
                    doc.title = title.clone();
                    doc.tags = page.tags;
                    doc.updated_at_ms = updated_at_ms;
                    doc.is_favorite = is_favorite;
                    doc.trashed = page.trashed;
                    doc.journal_date = journal_date;
                    doc.primary_mode = primary_mode;
                }
                self.synced_state_title.insert(page.id, title);
            } else {
                self.synced_state_title
                    .insert(page.id.clone(), page.title.clone());
                ws.link_graph.replace_edges(&page.id, Vec::new(), 1);
                added.push(MobileDocRecord {
                    id: page.id,
                    title: page.title,
                    body_preview: String::new(),
                    tags: page.tags,
                    updated_at_ms,
                    is_favorite,
                    trashed: page.trashed,
                    journal_date,
                    primary_mode,
                    clock: 1,
                    outgoing_edges: Vec::new(),
                    blocks: Vec::new(),
                });
            }
        }
        if !added.is_empty() {
            ws.docs_mut().extend(added);
        }
        ws.summary.doc_count = ws.active_doc_count();
        self.session_doc_ids = persisted_ids;
        self.projected_workspace = Some(ws_id);
        self.projected_root_rev = Some(root_rev);
        self.projected_doc_props_rev = Some(props_rev);
        self.projected_custom_props_rev = custom_props_rev;
        self.projected_filter_date = today;
        state
            .active_workspace_mut()
            .set_favorite_records(favorite_records);
        self.projected_favorites_rev = favorites_rev;
    }

    /// Store the session's CRDT bytes of `doc_id` in the shell cache and remember that the
    /// session already has them.
    fn cache_session_bytes(&mut self, state: &mut MobileAppState, doc_id: &str) {
        if let Some(update_v1) = self.session.doc_update_v1(doc_id)
            && !update_v1.is_empty()
        {
            let rev = state
                .active_workspace_mut()
                .set_doc_crdt_update(doc_id, update_v1);
            self.synced_crdt_rev.insert(doc_id.to_string(), rev);
        }
    }

    /// Refresh the blocks and preview of `doc_id` in `state` from the session snapshot.
    fn project_doc_blocks(&self, state: &mut MobileAppState, doc_id: &str) {
        let ws = state.active_workspace_mut();
        let Some(existing) = ws.doc(doc_id) else {
            return;
        };
        let had_blocks = !existing.blocks.is_empty();
        let Some(snap) = self.session.doc_snapshot(doc_id) else {
            return;
        };
        let blocks = blocks_from_snapshot(&snap, &|k| self.session.blob_record(k).cloned());
        if (!blocks.is_empty() || had_blocks)
            && ws.doc(doc_id).is_some_and(|d| d.blocks != blocks)
            && let Some(doc) = ws.doc_mut(doc_id)
        {
            doc.body_preview = body_preview_from_blocks(&blocks);
            doc.blocks = blocks;
        }
    }

    /// Project a single document's authoritative CRDT update and blocks into `state` on demand.
    fn sync_single_doc_into_state(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        include_crdt_bytes: bool,
    ) {
        let Some(rev) = self.session.doc_revision(doc_id) else {
            return;
        };
        let rev_unchanged = self.projected_session_rev.get(doc_id) == Some(&rev);
        let cached = state
            .active_workspace()
            .doc_crdt_updates()
            .contains_key(doc_id);
        if rev_unchanged && (cached || !include_crdt_bytes) {
            return;
        }
        if include_crdt_bytes || cached {
            self.cache_session_bytes(state, doc_id);
        }
        if !rev_unchanged {
            self.project_doc_blocks(state, doc_id);
        }
        self.projected_session_rev.insert(doc_id.to_string(), rev);
    }

    /// Synchronize bidirectionally: first merge any newer embedded-editor CRDT edits from `state`
    /// into `self.session`, then incrementally project changed root metadata and dirty loaded
    /// documents into `state` in O(1) when nothing changed. Returns whether anything the shell
    /// shows changed (sync status, documents, cached bytes, folders, route, or sheet).
    pub fn sync_into_state(&mut self, state: &mut MobileAppState, now_ms: i64) -> bool {
        let before = VisibleStamp::of(state);
        let _ = self.sync_from_state(state, now_ms);
        let status = self.session.sync_status();
        state.set_sync_status(status);
        state.apply_bridge_sync_status(status, now_ms as f64);
        self.sync_root_and_folders_into_state(state, now_ms);

        let dirty_docs: Vec<(String, u64)> = self
            .session
            .open_doc_revisions()
            .filter(|(id, rev)| self.projected_session_rev.get(*id) != Some(rev))
            .map(|(id, rev)| (id.to_string(), rev))
            .collect();
        let active_doc_id = match &state.route {
            crate::state::MobileRoute::Page(id) => Some(id.clone()),
            _ => None,
        };
        for (doc_id, rev) in dirty_docs {
            if active_doc_id.as_deref() == Some(doc_id.as_str())
                || state
                    .active_workspace()
                    .doc_crdt_updates()
                    .contains_key(&doc_id)
            {
                self.cache_session_bytes(state, &doc_id);
            }
            self.project_doc_blocks(state, &doc_id);
            self.projected_session_rev.insert(doc_id, rev);
        }
        before != VisibleStamp::of(state)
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
        state.open_doc(&doc_id, Origin::Direct(DirectKind::AllDocs));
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
        self.sync_from_state(state, now_ms)?;
        let _ = self.session.open_document(doc_id)?;
        self.sync_root_and_folders_into_state(state, now_ms);
        self.sync_single_doc_into_state(state, doc_id, true);
        state.open_document(doc_id, now_ms as f64);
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
        let undone = self.session.undo_doc(doc_id, now_ms)?.is_some();
        self.sync_into_state(state, now_ms);
        Ok(undone)
    }
}

/// What the shell shows of `state`, compared before and after a sync.
#[derive(PartialEq)]
struct VisibleStamp {
    workspace: usize,
    sync_status: affine_client::WorkspaceSyncStatus,
    docs_rev: u64,
    crdt_generation: u64,
    navigation_revision: u64,
    folder_revision: u64,
    route: crate::state::MobileRoute,
    sheet: crate::state::MobileSheet,
}

impl VisibleStamp {
    fn of(state: &MobileAppState) -> Self {
        let ws = state.active_workspace();
        Self {
            workspace: state.active_workspace_idx,
            sync_status: ws.sync_status,
            docs_rev: ws.docs_revision(),
            crdt_generation: ws.crdt_generation(),
            navigation_revision: ws.navigation_revision,
            folder_revision: ws.folder_revision,
            route: state.route.clone(),
            sheet: state.active_sheet,
        }
    }
}

mod blobs;
mod collections;
mod ops;

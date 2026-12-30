use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use y_octo::{Any, Value};

use crate::{
    error::{StoreError, StoreResult},
    workspace_db::{
        DELETED_FLAG_KEY, DocPropertiesRow, PageIdSource, PendingDocUpdate, WorkspaceDb,
        WorkspaceDbTableName,
    },
};

/// Canonical document identifier in the store domain.
/// Never carries `db$`, `userdata$`, legacy subdoc GUIDs, or network ACK metadata.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DocId(String);

impl DocId {
    pub fn new(id: impl Into<String>) -> StoreResult<Self> {
        let id = id.into();
        if !Self::is_canonical(&id) {
            return Err(StoreError::InvalidProtocol(format!(
                "invalid canonical DocId: {id:?}"
            )));
        }
        Ok(Self(id))
    }

    pub(crate) fn is_canonical(id: &str) -> bool {
        !id.is_empty() && !id.starts_with("db$") && !id.starts_with("userdata$")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Primary view mode of a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocMode {
    Page,
    Edgeless,
}

impl DocMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Edgeless => "edgeless",
        }
    }

    pub fn from_wire(value: Option<&str>) -> Self {
        match value {
            Some("edgeless") => Self::Edgeless,
            _ => Self::Page,
        }
    }
}

/// Projected directory entry for a workspace document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocDirectoryEntry {
    pub id: DocId,
    pub title: String,
    pub mode: DocMode,
    pub create_date_ms: i64,
    pub updated_date_ms: Option<i64>,
    pub trashed: bool,
    pub tags: Vec<String>,
}

/// Stable pagination cursor ordered by `(create_date_ms, doc_id)`.
///
/// Survives deletion or rename of the cursor document between pages by advancing to the next
/// strictly greater `(create_date_ms, doc_id)` entry.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct DocCursor {
    pub create_date_ms: i64,
    pub doc_id: DocId,
}

/// Deterministic cancellation handle for directory queries.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Query filter and cursor/offset pagination parameters for [`WorkspaceDirectory::query_docs`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DocQuery {
    /// Optional Unicode case-insensitive title prefix filter.
    pub title_prefix: Option<String>,
    /// Optional Unicode case-insensitive exact substring filter (mirrors `fuse.js` `threshold: 0`).
    pub title_contains: Option<String>,
    /// Whether to include soft-deleted (trashed) documents.
    pub include_trashed: bool,
    /// Optional cursor identifying the last seen document from the previous page.
    pub cursor: Option<DocCursor>,
    /// Offset used when `cursor` is `None`.
    pub offset: usize,
    /// Maximum number of entries to return (`0` returns all remaining matches).
    pub limit: usize,
}

/// Paginated query response with cursor continuation token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocQueryPage {
    pub entries: Vec<DocDirectoryEntry>,
    pub total: usize,
    pub has_more: bool,
    pub next_cursor: Option<DocCursor>,
}

/// Canonical identity specification for [`CreateDocRequest`].
///
/// Separates deterministic `(space_id, op_id)` derivation from caller-chosen explicit IDs so
/// callers (such as inline linked-doc creation) never pass a `DocId` that is silently ignored.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CreateDocId {
    /// Deterministically derive a 10-character URL-safe NanoID from `(space_id, op_id)`.
    DerivedFromOp(String),
    /// Use an explicit caller-chosen `DocId` (idempotent against `meta.pages` + `spaces`).
    Explicit(DocId),
}

impl CreateDocId {
    pub fn from_op(op_id: impl Into<String>) -> StoreResult<Self> {
        let op_id = op_id.into();
        if op_id.is_empty() {
            return Err(StoreError::InvalidProtocol(
                "CreateDocId::DerivedFromOp requires a non-empty op_id".into(),
            ));
        }
        Ok(Self::DerivedFromOp(op_id))
    }

    pub fn explicit(doc_id: DocId) -> Self {
        Self::Explicit(doc_id)
    }
}

/// Command to create a new workspace document through [`WorkspaceDirectory`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreateDocRequest {
    pub id: CreateDocId,
    pub title: String,
    pub mode: DocMode,
    pub now_ms: i64,
}

/// Outcome of [`WorkspaceDirectory::create_doc`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreateDocResult {
    pub doc_id: DocId,
    pub created_new: bool,
}

struct CachedProjection {
    root_revision: u64,
    props_revision: Option<u64>,
    entries: Vec<DocDirectoryEntry>,
    has_trashed: bool,
    titles_lower: Option<Vec<String>>,
    id_order: Option<Vec<usize>>,
}

impl CachedProjection {
    fn get_doc(&mut self, doc_id: &DocId) -> Option<&DocDirectoryEntry> {
        let entries = &self.entries;
        let order = self.id_order.get_or_insert_with(|| {
            let mut order: Vec<usize> = (0..entries.len()).collect();
            blocksuite_playground_doc::wasm_sort::sort_unstable_by(&mut order, |&a, &b| {
                entries[a]
                    .id
                    .as_str()
                    .cmp(entries[b].id.as_str())
                    .then_with(|| a.cmp(&b))
            });
            order
        });
        let pos = order.partition_point(|&idx| entries[idx].id.as_str() < doc_id.as_str());
        order
            .get(pos)
            .copied()
            .filter(|&idx| entries[idx].id == *doc_id)
            .map(|idx| &entries[idx])
    }
}

#[derive(Default)]
struct ProjectionCacheState {
    cached: Option<CachedProjection>,
    rebuilds: u64,
}

/// Store-domain typed document directory query and mutation service backed by [`WorkspaceDb`].
///
/// Caches the projected `meta.pages` + `db$docProperties` view keyed by monotonic document
/// revisions `(root_revision, props_revision)` so repeated keystroke queries avoid rescanning
/// `meta.pages` while delete-only updates still invalidate the cache immediately.
pub struct WorkspaceDirectory {
    db: WorkspaceDb,
    last_opened: Option<DocId>,
    cache: Mutex<ProjectionCacheState>,
}

impl WorkspaceDirectory {
    pub fn new(db: WorkspaceDb) -> Self {
        Self {
            db,
            last_opened: None,
            cache: Mutex::new(ProjectionCacheState::default()),
        }
    }

    pub fn db(&self) -> &WorkspaceDb {
        &self.db
    }

    pub fn db_mut(&mut self) -> &mut WorkspaceDb {
        &mut self.db
    }

    pub fn into_db(self) -> WorkspaceDb {
        self.db
    }

    pub fn last_opened(&self) -> Option<&DocId> {
        self.last_opened.as_ref()
    }

    /// Number of times the directory projection was rebuilt from `WorkspaceDb`.
    pub fn projection_rebuilds(&self) -> u64 {
        self.cache
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .rebuilds
    }

    /// Drain pending encoded v1 updates emitted by directory mutations for persistence and sync.
    pub fn drain_pending_updates(&mut self) -> Vec<PendingDocUpdate> {
        self.db.drain_pending_updates()
    }

    /// Queue `update` with the pending updates of the workspace database.
    pub fn enqueue_pending_update(&mut self, update: PendingDocUpdate) {
        self.db.enqueue_pending_update(update);
    }

    /// Query workspace documents with Unicode case-insensitive filtering and cursor pagination.
    pub fn query_docs(
        &self,
        query: &DocQuery,
        cancel: Option<&CancelToken>,
    ) -> StoreResult<DocQueryPage> {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(StoreError::Cancelled);
        }

        let prefix_lower = query
            .title_prefix
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let contains_lower = query
            .title_contains
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let has_title_filter = prefix_lower.is_some() || contains_lower.is_some();

        self.with_projection(|projection| {
            if !has_title_filter && (query.include_trashed || !projection.has_trashed) {
                if !projection.entries.is_empty() && cancel.is_some_and(CancelToken::is_cancelled) {
                    return Err(StoreError::Cancelled);
                }
                return Ok(paginate_entries(&projection.entries, query));
            }

            let mut matched_indices = Vec::new();
            if has_title_filter {
                let entries = &projection.entries;
                let titles_lower = projection.titles_lower.get_or_insert_with(|| {
                    entries.iter().map(|e| e.title.to_lowercase()).collect()
                });
                for (idx, (entry, title_lower)) in
                    entries.iter().zip(titles_lower.iter()).enumerate()
                {
                    if cancel.is_some_and(CancelToken::is_cancelled) {
                        return Err(StoreError::Cancelled);
                    }
                    if !query.include_trashed && entry.trashed {
                        continue;
                    }
                    if let Some(ref prefix) = prefix_lower
                        && !title_lower.starts_with(prefix)
                    {
                        continue;
                    }
                    if let Some(ref substr) = contains_lower
                        && !title_lower.contains(substr)
                    {
                        continue;
                    }
                    matched_indices.push(idx);
                }
            } else {
                for (idx, entry) in projection.entries.iter().enumerate() {
                    if cancel.is_some_and(CancelToken::is_cancelled) {
                        return Err(StoreError::Cancelled);
                    }
                    if !query.include_trashed && entry.trashed {
                        continue;
                    }
                    matched_indices.push(idx);
                }
            }

            let total = matched_indices.len();
            let start = if let Some(ref cursor) = query.cursor {
                matched_indices.partition_point(|&idx| {
                    let entry = &projection.entries[idx];
                    (entry.create_date_ms, &entry.id) <= (cursor.create_date_ms, &cursor.doc_id)
                })
            } else {
                query.offset.min(total)
            };

            let limit = if query.limit == 0 { total } else { query.limit };
            let end = start.saturating_add(limit).min(total);
            let entries: Vec<DocDirectoryEntry> = matched_indices[start..end]
                .iter()
                .map(|&idx| projection.entries[idx].clone())
                .collect();
            let has_more = end < total;
            let next_cursor = if has_more {
                entries.last().map(|entry| DocCursor {
                    create_date_ms: entry.create_date_ms,
                    doc_id: entry.id.clone(),
                })
            } else {
                None
            };

            Ok(DocQueryPage {
                entries,
                total,
                has_more,
                next_cursor,
            })
        })?
    }

    /// Borrow the cached projected document entries in deterministic projection order without
    /// cloning the full entry list.
    ///
    /// The closure runs while the internal projection cache lock is held; callers must not
    /// re-enter `self` from inside `f`.
    pub fn with_entries<R>(&self, f: impl FnOnce(&[DocDirectoryEntry]) -> R) -> StoreResult<R> {
        self.with_projection(|projection| f(&projection.entries))
    }

    /// Return all non-trashed canonical document IDs in deterministic projection order.
    pub fn visible_doc_ids(&self) -> StoreResult<Vec<DocId>> {
        self.with_projection(|projection| {
            projection
                .entries
                .iter()
                .filter(|entry| !entry.trashed)
                .map(|entry| entry.id.clone())
                .collect()
        })
    }

    /// Look up a single projected document entry by canonical `DocId`.
    pub fn get_doc(&self, doc_id: &DocId) -> StoreResult<Option<DocDirectoryEntry>> {
        self.with_projection(|projection| projection.get_doc(doc_id).cloned())
    }

    /// Create a document in `WorkspaceDb`, recording root (and non-`Page` `DocProperties`) updates
    /// in `WorkspaceDb::pending_updates` (to be persisted atomically via `push_updates_batch`).
    ///
    /// Existing explicit IDs preserve legacy `Page` documents that lack a `DocProperties` row.
    pub fn create_doc(&mut self, request: CreateDocRequest) -> StoreResult<CreateDocResult> {
        self.register_doc(request, None)
    }

    /// Create a document for a user action. An existing page keeps its original dates.
    pub fn create_live_doc(&mut self, request: CreateDocRequest) -> StoreResult<CreateDocResult> {
        let now_ms = request.now_ms;
        self.register_doc(request, Some(now_ms))
    }

    fn register_doc(
        &mut self,
        request: CreateDocRequest,
        updated_date_ms: Option<i64>,
    ) -> StoreResult<CreateDocResult> {
        let id_source = match &request.id {
            CreateDocId::DerivedFromOp(op_id) => PageIdSource::DerivedFromOp(op_id.as_str()),
            CreateDocId::Explicit(doc_id) => PageIdSource::Explicit(doc_id.as_str()),
        };
        let is_derived_retry = matches!(request.id, CreateDocId::DerivedFromOp(_));
        let outcome = self.db.create_page_with_dates(
            id_source,
            &request.title,
            request.now_ms,
            updated_date_ms,
        )?;
        if request.mode != DocMode::Page {
            let has_existing_row = self
                .db
                .has_db_row_entry(WorkspaceDbTableName::DocProperties, &outcome.page_id)?;
            if (outcome.created_new || is_derived_retry) && !has_existing_row {
                self.db.upsert_db_row(
                    WorkspaceDbTableName::DocProperties,
                    &DocPropertiesRow {
                        id: outcome.page_id.clone(),
                        primary_mode: Some(request.mode.as_str().to_string()),
                        edgeless_color_theme: None,
                        journal: None,
                        page_width: None,
                        is_template: None,
                        integration_type: None,
                        created_by: None,
                        updated_by: None,
                        custom_fields: BTreeMap::new(),
                    },
                )?;
            }
        }
        Ok(CreateDocResult {
            doc_id: DocId::new(outcome.page_id)?,
            created_new: outcome.created_new,
        })
    }

    /// Record `doc_id` as the last opened document and return its projected entry.
    pub fn open_doc(&mut self, doc_id: &DocId) -> StoreResult<DocDirectoryEntry> {
        let entry = self
            .get_doc(doc_id)?
            .ok_or_else(|| StoreError::DocNotFound(doc_id.as_str().to_string()))?;
        self.last_opened = Some(doc_id.clone());
        Ok(entry)
    }

    /// Rename a document and enqueue the emitted root-doc update.
    pub fn rename_doc(&mut self, doc_id: &DocId, title: &str) -> StoreResult<bool> {
        Ok(self.db.rename_page(doc_id.as_str(), title)?.is_some())
    }

    /// Soft-delete a document and enqueue the emitted root-doc update.
    pub fn trash_doc(&mut self, doc_id: &DocId, trash_date_ms: i64) -> StoreResult<bool> {
        Ok(self
            .db
            .trash_page(doc_id.as_str(), trash_date_ms)?
            .is_some())
    }

    /// Restore a soft-deleted document and enqueue the emitted root-doc update.
    pub fn restore_doc(&mut self, doc_id: &DocId) -> StoreResult<bool> {
        Ok(self.db.restore_page(doc_id.as_str())?.is_some())
    }

    /// Permanently remove a document from the workspace root and enqueue the emitted update.
    pub fn delete_doc(&mut self, doc_id: &DocId) -> StoreResult<bool> {
        Ok(self.db.delete_page(doc_id.as_str())?.is_some())
    }

    fn with_projection<R>(&self, f: impl FnOnce(&mut CachedProjection) -> R) -> StoreResult<R> {
        let root_revision = self.db.root().revision();
        let props_revision = self
            .db
            .db_table(WorkspaceDbTableName::DocProperties)
            .map(|table| table.revision());

        {
            let mut guard = self.cache.lock().unwrap_or_else(|err| err.into_inner());
            if let Some(ref mut cached) = guard.cached
                && cached.root_revision == root_revision
                && cached.props_revision == props_revision
            {
                return Ok(f(cached));
            }
        }

        let (entries, has_trashed) = self.build_projection()?;

        let mut guard = self.cache.lock().unwrap_or_else(|err| err.into_inner());
        guard.rebuilds = guard.rebuilds.saturating_add(1);
        let projection = guard.cached.insert(CachedProjection {
            root_revision,
            props_revision,
            entries,
            has_trashed,
            titles_lower: None,
            id_order: None,
        });
        Ok(f(projection))
    }

    fn build_projection(&self) -> StoreResult<(Vec<DocDirectoryEntry>, bool)> {
        let pages = self.db.root().list_pages_shared()?;
        let mut entries = Vec::with_capacity(pages.len());
        let mut has_trashed = false;

        for page in pages.iter() {
            if !DocId::is_canonical(&page.id) {
                continue;
            }
            has_trashed |= page.trashed;
            entries.push(DocDirectoryEntry {
                id: DocId(page.id.clone()),
                title: page.title.clone(),
                mode: DocMode::Page,
                create_date_ms: page.create_date_ms,
                updated_date_ms: page.updated_date_ms,
                trashed: page.trashed,
                tags: page.tags.clone(),
            });
        }

        if let Some(table) = self.db.db_table(WorkspaceDbTableName::DocProperties) {
            table.visit_rows_for_items(
                &mut entries,
                |entry| entry.id.as_str(),
                |entry, row| {
                    if !row.is_empty()
                        && !matches!(row.get(DELETED_FLAG_KEY), Some(Value::Any(Any::True)))
                        && matches!(row.get("id"), Some(Value::Any(Any::String(_))))
                        && let Some(Value::Any(Any::String(mode))) = row.get("primaryMode")
                    {
                        entry.mode = DocMode::from_wire(Some(&mode));
                    }
                },
            );
        }

        blocksuite_playground_doc::wasm_sort::sort_by(&mut entries, |a, b| {
            a.create_date_ms
                .cmp(&b.create_date_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok((entries, has_trashed))
    }
}

fn paginate_entries(entries: &[DocDirectoryEntry], query: &DocQuery) -> DocQueryPage {
    let total = entries.len();
    let start = if let Some(ref cursor) = query.cursor {
        entries.partition_point(|entry| {
            (entry.create_date_ms, &entry.id) <= (cursor.create_date_ms, &cursor.doc_id)
        })
    } else {
        query.offset.min(total)
    };

    let limit = if query.limit == 0 { total } else { query.limit };
    let end = start.saturating_add(limit).min(total);
    let page_entries = entries[start..end].to_vec();
    let has_more = end < total;
    let next_cursor = if has_more {
        page_entries.last().map(|entry| DocCursor {
            create_date_ms: entry.create_date_ms,
            doc_id: entry.id.clone(),
        })
    } else {
        None
    };

    DocQueryPage {
        entries: page_entries,
        total,
        has_more,
        next_cursor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_initialized_directory() -> WorkspaceDirectory {
        let mut db = WorkspaceDb::new("ws-1", "u1", 1);
        db.initialize_meta().unwrap();
        let _ = db.drain_pending_updates();
        WorkspaceDirectory::new(db)
    }

    #[test]
    fn live_creation_preserves_legacy_dates_and_edits_only_one_cached_row() {
        let mut dir = new_initialized_directory();
        let request = |id: &str, now_ms| CreateDocRequest {
            id: CreateDocId::explicit(DocId::new(id).unwrap()),
            title: id.to_owned(),
            mode: DocMode::Page,
            now_ms,
        };
        dir.create_doc(request("legacy", 10)).unwrap();
        dir.create_live_doc(request("new", 20)).unwrap();
        assert_eq!(dir.drain_pending_updates().len(), 2);
        for id in ["legacy", "new"] {
            assert!(!dir.create_live_doc(request(id, 30)).unwrap().created_new);
        }
        let before = dir.db().root().list_pages_shared().unwrap();
        assert_eq!(before[0].updated_date_ms, None);
        assert_eq!(before[1].updated_date_ms, Some(20));
        assert!(dir.drain_pending_updates().is_empty());
        let revision = dir.db().root().revision();
        dir.db_mut()
            .edit_page_meta("legacy", Some("edited"), Some(40))
            .unwrap();
        assert!(
            dir.db_mut()
                .edit_page_meta("legacy", Some("edited"), Some(40))
                .unwrap()
                .is_none()
        );
        assert_eq!(dir.db().root().revision(), revision + 1);
        let after = dir.db().root().list_pages_shared().unwrap();
        assert_eq!(before[1], after[1]);
        assert_eq!(after[0].create_date_ms, 10);
        assert_eq!(after[0].updated_date_ms, Some(40));
        assert_eq!(dir.drain_pending_updates().len(), 1);
    }

    #[test]
    fn workspace_directory_queries_cursor_pagination_caching_and_pending_updates() {
        assert!(DocId::new("db$folders").is_err());
        assert!(DocId::new("userdata$u1$favorite").is_err());
        assert!(DocId::new("").is_err());

        let mut dir = new_initialized_directory();
        let r1 = dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-1").unwrap(),
                title: "Design Spec".into(),
                mode: DocMode::Page,
                now_ms: 100,
            })
            .unwrap();
        assert!(r1.created_new);
        let d1 = r1.doc_id.clone();
        let r1_dup = dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-1").unwrap(),
                title: "Design Spec".into(),
                mode: DocMode::Page,
                now_ms: 100,
            })
            .unwrap();
        assert!(!r1_dup.created_new);
        assert_eq!(r1_dup.doc_id, d1);

        let d2 = dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-2").unwrap(),
                title: "Design Board".into(),
                mode: DocMode::Edgeless,
                now_ms: 200,
            })
            .unwrap()
            .doc_id;
        let _d3 = dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new("doc-3").unwrap()),
                title: "Release Notes".into(),
                mode: DocMode::Page,
                now_ms: 300,
            })
            .unwrap()
            .doc_id;

        let pending = dir.drain_pending_updates();
        assert!(pending.iter().any(|u| u.doc_id == "ws-1"));
        assert!(pending.iter().any(|u| u.doc_id == "db$docProperties"));

        let page1 = dir
            .query_docs(
                &DocQuery {
                    title_prefix: Some("design".into()),
                    title_contains: None,
                    include_trashed: false,
                    cursor: None,
                    offset: 0,
                    limit: 1,
                },
                None,
            )
            .unwrap();
        assert_eq!(page1.total, 2);
        assert_eq!(page1.entries.len(), 1);
        assert!(page1.has_more);
        assert_eq!(
            page1.next_cursor,
            Some(DocCursor {
                create_date_ms: 100,
                doc_id: d1.clone(),
            })
        );
        assert_eq!(dir.projection_rebuilds(), 1);

        // Even if the cursor document d1 is trashed between pages, cursor advances to d2!
        assert!(dir.trash_doc(&d1, 250).unwrap());
        let page2 = dir
            .query_docs(
                &DocQuery {
                    title_prefix: Some("design".into()),
                    title_contains: None,
                    include_trashed: false,
                    cursor: page1.next_cursor.clone(),
                    offset: 0,
                    limit: 1,
                },
                None,
            )
            .unwrap();
        assert_eq!(page2.entries.len(), 1);
        assert_eq!(page2.entries[0].id, d2);
        assert_eq!(page2.entries[0].mode, DocMode::Edgeless);
        assert!(!page2.has_more);
        assert_eq!(page2.next_cursor, None);
        assert!(dir.restore_doc(&d1).unwrap());

        // Removing primaryMode via patch_db_row_fields must invalidate cache and revert to Page.
        dir.db_mut()
            .patch_db_row_fields(
                WorkspaceDbTableName::DocProperties,
                d2.as_str(),
                &[("primaryMode", None)],
            )
            .unwrap();
        assert_eq!(dir.get_doc(&d2).unwrap().unwrap().mode, DocMode::Page);

        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(matches!(
            dir.query_docs(&DocQuery::default(), Some(&cancel)),
            Err(StoreError::Cancelled)
        ));

        let opened = dir.open_doc(&d1).unwrap();
        assert_eq!(opened.title, "Design Spec");
        assert!(!dir.rename_doc(&d1, "Design Spec").unwrap());
        assert!(dir.rename_doc(&d1, "Design Spec v2").unwrap());
        assert_eq!(dir.get_doc(&d1).unwrap().unwrap().title, "Design Spec v2");
        assert!(!dir.drain_pending_updates().is_empty());
    }

    #[test]
    fn p2_directory_projection_follows_delete_only_remote_update() {
        let mut db = WorkspaceDb::new("ws", "u1", 1);
        db.initialize_meta().unwrap();
        let mut dir = WorkspaceDirectory::new(db);
        let d1 = dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-1").unwrap(),
                title: "Gone".into(),
                mode: DocMode::Page,
                now_ms: 100,
            })
            .unwrap()
            .doc_id;
        let all = DocQuery {
            include_trashed: true,
            ..DocQuery::default()
        };
        assert_eq!(dir.query_docs(&all, None).unwrap().total, 1);

        let full = dir.db().root().encode_update_v1().unwrap();
        let mut peer = y_octo::DocOptions::from_identity(2, "ws".to_string()).build();
        peer.apply_update_from_binary_v1(&full).unwrap();
        let before = peer.get_state_vector();
        let meta = peer.get_or_create_map("meta").unwrap();
        let Some(y_octo::Value::Array(mut pages)) = meta.get("pages") else {
            panic!("meta.pages is not an array");
        };
        pages.remove(0, 1).unwrap();
        assert_eq!(peer.get_state_vector(), before);
        let diff = peer.encode_state_as_update_v1(&before).unwrap();

        let sv_before = dir.db().root().encode_state_vector_v1().unwrap();
        dir.db_mut().apply_remote_root_update(&diff).unwrap();
        assert_eq!(dir.db().root().encode_state_vector_v1().unwrap(), sv_before);
        assert_eq!(dir.db().root().list_pages().unwrap().len(), 0);
        let page = dir.query_docs(&all, None).unwrap();
        assert!(dir.get_doc(&d1).unwrap().is_none());
        assert_eq!(page.total, 0);
    }

    #[test]
    fn unicode_case_folding_matches_prefix_and_substring() {
        let mut dir = new_initialized_directory();
        let cases = [
            ("u1", "École de Paris", Some("école"), None),
            ("u2", "Überblick", None, Some("über")),
            ("u3", "Привет Мир", Some("привет"), Some("мир")),
        ];
        let mut created_ids = Vec::new();
        for (id, title, _, _) in cases {
            let res = dir
                .create_doc(CreateDocRequest {
                    id: CreateDocId::from_op(format!("op-{id}")).unwrap(),
                    title: title.into(),
                    mode: DocMode::Page,
                    now_ms: 100,
                })
                .unwrap();
            created_ids.push(res.doc_id);
        }
        for (expected_id, (_, _, prefix, contains)) in created_ids.iter().zip(cases.iter()) {
            let page = dir
                .query_docs(
                    &DocQuery {
                        title_prefix: prefix.map(str::to_string),
                        title_contains: contains.map(str::to_string),
                        include_trashed: false,
                        cursor: None,
                        offset: 0,
                        limit: 10,
                    },
                    None,
                )
                .unwrap();
            assert_eq!(page.entries.len(), 1);
            assert_eq!(&page.entries[0].id, expected_id);
        }
        assert_eq!(dir.projection_rebuilds(), 1);
    }

    #[test]
    fn create_doc_recovers_partial_mode_without_clobbering_existing_or_legacy_rows() {
        let shared_explicit_id = DocId::new("doc-same").unwrap();

        // 1. Legacy 0.27.5 completed Page doc without any `DocProperties` row:
        //    a subsequent `create_doc(Explicit("doc-same"), Edgeless)` MUST keep `DocMode::Page`
        //    and emit zero updates.
        let mut legacy_db = WorkspaceDb::new("ws-1", "u1", 1);
        legacy_db.initialize_meta().unwrap();
        legacy_db
            .create_page(
                PageIdSource::Explicit(shared_explicit_id.as_str()),
                "Canvas",
                500,
            )
            .unwrap();
        let legacy_root = legacy_db.root().encode_update_v1().unwrap();

        let legacy_reopened_db =
            WorkspaceDb::from_root_update_v1("ws-1", "u1", 2, &legacy_root, &[]).unwrap();
        let mut legacy_dir = WorkspaceDirectory::new(legacy_reopened_db);
        // Plain `DocMode::Page` creation writes ONLY `ws-1` (never clobbering a lower-client_id
        // remote `"edgeless"` row).
        let plain_page_db =
            WorkspaceDb::from_root_update_v1("ws-1", "u1", 99, &legacy_root, &[]).unwrap();
        let mut plain_page_dir = WorkspaceDirectory::new(plain_page_db);
        let plain_created = plain_page_dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new("page-plain").unwrap()),
                title: "Plain".into(),
                mode: DocMode::Page,
                now_ms: 460,
            })
            .unwrap();
        assert!(plain_created.created_new);
        let plain_updates = plain_page_dir.drain_pending_updates();
        assert_eq!(plain_updates.len(), 1);
        assert_eq!(plain_updates[0].doc_id, "ws-1");

        // Remote device (`client_id = 1 < 99`) concurrently set `"page-plain"` to `"edgeless"`:
        // because `DocMode::Page` did not write `"page"` to `db$docProperties`, remote wins cleanly.
        let mut remote_props_db = WorkspaceDb::new("ws-1", "u2", 1);
        remote_props_db
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &DocPropertiesRow {
                    id: "page-plain".into(),
                    primary_mode: Some("edgeless".into()),
                    edgeless_color_theme: None,
                    journal: None,
                    page_width: None,
                    is_template: None,
                    integration_type: None,
                    created_by: None,
                    updated_by: None,
                    custom_fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let remote_props_bytes = remote_props_db
            .db_table(WorkspaceDbTableName::DocProperties)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        plain_page_dir
            .db_mut()
            .load_db_table(WorkspaceDbTableName::DocProperties, &remote_props_bytes)
            .unwrap();
        assert_eq!(
            plain_page_dir
                .get_doc(&plain_created.doc_id)
                .unwrap()
                .unwrap()
                .mode,
            DocMode::Edgeless
        );

        let legacy_dup = legacy_dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::explicit(shared_explicit_id.clone()),
                title: "Canvas".into(),
                mode: DocMode::Edgeless,
                now_ms: 610,
            })
            .unwrap();
        assert!(!legacy_dup.created_new);
        assert_eq!(
            legacy_dir
                .get_doc(&shared_explicit_id)
                .unwrap()
                .unwrap()
                .mode,
            DocMode::Page
        );
        assert!(legacy_dir.drain_pending_updates().is_empty());

        // 2. DerivedFromOp partial-save recovery and reverse-arrival preservation.
        let create_id = CreateDocId::from_op("op-edgeless").unwrap();
        let mut dir = new_initialized_directory();
        let created = dir
            .create_doc(CreateDocRequest {
                id: create_id.clone(),
                title: "Canvas".into(),
                mode: DocMode::Edgeless,
                now_ms: 500,
            })
            .unwrap();
        assert!(created.created_new);
        assert_eq!(dir.drain_pending_updates().len(), 2);
        let root_only = dir.db().root().encode_update_v1().unwrap();

        // Reopen with root only (empty `initial_db_tables` means `db$docProperties` absent on disk):
        // retrying `DerivedFromOp` backfills `db$docProperties`.
        let second_boot_db =
            WorkspaceDb::from_root_update_v1("ws-1", "u1", 2, &root_only, &[]).unwrap();
        let mut second_boot_dir = WorkspaceDirectory::new(second_boot_db);
        let retry = second_boot_dir
            .create_doc(CreateDocRequest {
                id: create_id.clone(),
                title: "Canvas".into(),
                mode: DocMode::Edgeless,
                now_ms: 610,
            })
            .unwrap();
        assert!(!retry.created_new);
        assert_eq!(retry.doc_id, created.doc_id);
        assert_eq!(
            second_boot_dir
                .get_doc(&created.doc_id)
                .unwrap()
                .unwrap()
                .mode,
            DocMode::Edgeless
        );
        let backfilled = second_boot_dir.drain_pending_updates();
        assert_eq!(backfilled.len(), 1);
        assert_eq!(backfilled[0].doc_id, "db$docProperties");

        // User switches primaryMode to "page"; higher client_id = 3 > 2 restart passing persisted
        // `db$docProperties` preserves Page.
        second_boot_dir
            .db_mut()
            .patch_db_row_fields(
                WorkspaceDbTableName::DocProperties,
                created.doc_id.as_str(),
                &[("primaryMode", Some(serde_json::json!("page")))],
            )
            .unwrap();
        let _ = second_boot_dir.drain_pending_updates();
        let persisted_props_bytes = second_boot_dir
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .unwrap()
            .encode_update_v1()
            .unwrap();

        let restart_db = WorkspaceDb::from_root_update_v1(
            "ws-1",
            "u1",
            3,
            &root_only,
            &[(WorkspaceDbTableName::DocProperties, &persisted_props_bytes)],
        )
        .unwrap();
        let mut restart_dir = WorkspaceDirectory::new(restart_db);
        let replay_after_load = restart_dir
            .create_doc(CreateDocRequest {
                id: create_id.clone(),
                title: "Canvas".into(),
                mode: DocMode::Edgeless,
                now_ms: 710,
            })
            .unwrap();
        assert!(!replay_after_load.created_new);
        assert_eq!(
            restart_dir.get_doc(&created.doc_id).unwrap().unwrap().mode,
            DocMode::Page
        );
        assert!(restart_dir.drain_pending_updates().is_empty());

        // Reverse partial state: live "page" row and soft-deleted row loaded before root page.
        let mut empty_root_db = WorkspaceDb::new("ws-1", "u1", 1);
        empty_root_db.initialize_meta().unwrap();
        let empty_root_bytes = empty_root_db.root().encode_update_v1().unwrap();

        let rev_live_db = WorkspaceDb::from_root_update_v1(
            "ws-1",
            "u1",
            4,
            &empty_root_bytes,
            &[(WorkspaceDbTableName::DocProperties, &persisted_props_bytes)],
        )
        .unwrap();
        let mut rev_live_dir = WorkspaceDirectory::new(rev_live_db);
        let repaired_live = rev_live_dir
            .create_doc(CreateDocRequest {
                id: create_id.clone(),
                title: "Canvas".into(),
                mode: DocMode::Edgeless,
                now_ms: 800,
            })
            .unwrap();
        assert!(repaired_live.created_new);
        assert_eq!(
            rev_live_dir.get_doc(&created.doc_id).unwrap().unwrap().mode,
            DocMode::Page
        );
        let live_updates = rev_live_dir.drain_pending_updates();
        assert_eq!(live_updates.len(), 1);
        assert_eq!(live_updates[0].doc_id, "ws-1");

        second_boot_dir
            .db_mut()
            .soft_delete_db_row(WorkspaceDbTableName::DocProperties, created.doc_id.as_str())
            .unwrap();
        let deleted_props_bytes = second_boot_dir
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let rev_del_db = WorkspaceDb::from_root_update_v1(
            "ws-1",
            "u1",
            5,
            &empty_root_bytes,
            &[(WorkspaceDbTableName::DocProperties, &deleted_props_bytes)],
        )
        .unwrap();
        let mut rev_del_dir = WorkspaceDirectory::new(rev_del_db);
        let repaired_del = rev_del_dir
            .create_doc(CreateDocRequest {
                id: create_id,
                title: "Canvas".into(),
                mode: DocMode::Edgeless,
                now_ms: 810,
            })
            .unwrap();
        assert!(repaired_del.created_new);
        let del_updates = rev_del_dir.drain_pending_updates();
        assert_eq!(del_updates.len(), 1);
        assert_eq!(del_updates[0].doc_id, "ws-1");
        assert!(
            rev_del_dir
                .db()
                .db_table(WorkspaceDbTableName::DocProperties)
                .unwrap()
                .is_soft_deleted(created.doc_id.as_str())
                .unwrap()
        );
    }

    #[test]
    fn with_entries_borrows_cached_projection_and_refreshes_on_mutation() {
        let mut dir = new_initialized_directory();
        let d1 = dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new("doc-b").unwrap()),
                title: "Beta".into(),
                mode: DocMode::Page,
                now_ms: 200,
            })
            .unwrap()
            .doc_id;
        let d2 = dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new("doc-a").unwrap()),
                title: "Alpha".into(),
                mode: DocMode::Edgeless,
                now_ms: 100,
            })
            .unwrap()
            .doc_id;

        let snapshot: Vec<(DocId, String, DocMode)> = dir
            .with_entries(|entries| {
                entries
                    .iter()
                    .map(|e| (e.id.clone(), e.title.clone(), e.mode))
                    .collect()
            })
            .unwrap();
        assert_eq!(
            snapshot,
            vec![
                (d2.clone(), "Alpha".to_string(), DocMode::Edgeless),
                (d1.clone(), "Beta".to_string(), DocMode::Page),
            ]
        );
        assert_eq!(dir.projection_rebuilds(), 1);

        // Repeated read hits the cached projection with zero rebuilds.
        let count = dir.with_entries(|entries| entries.len()).unwrap();
        assert_eq!(count, 2);
        assert_eq!(dir.projection_rebuilds(), 1);

        // Mutation invalidates the cache on the next `with_entries` call.
        assert!(dir.rename_doc(&d1, "Beta Updated").unwrap());
        let updated_title = dir
            .with_entries(|entries| entries.iter().find(|e| e.id == d1).map(|e| e.title.clone()))
            .unwrap();
        assert_eq!(updated_title.as_deref(), Some("Beta Updated"));
        assert_eq!(dir.projection_rebuilds(), 2);
    }

    #[test]
    fn build_projection_fast_path_matches_get_row_across_row_edge_cases() {
        let mut dir = new_initialized_directory();
        let doc_specs = [
            ("doc-edgeless", "Edgeless", 100),
            ("doc-page", "Page", 200),
            ("doc-no-mode", "No Mode", 300),
            ("doc-deleted", "Deleted Props", 400),
            ("doc-empty", "Empty Map", 500),
            ("doc-missing-id", "Missing Id", 600),
            ("doc-bad-id", "Bad Id", 700),
            ("doc-bad-mode", "Bad Mode", 800),
            ("doc-absent", "Absent Row", 900),
        ];
        for (id, title, now_ms) in doc_specs {
            dir.create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new(id).unwrap()),
                title: title.into(),
                mode: DocMode::Page,
                now_ms,
            })
            .unwrap();
        }

        let raw_props = y_octo::DocOptions::from_identity(7, "db$docProperties".into()).build();
        {
            let mut m = raw_props.get_or_create_map("doc-edgeless").unwrap();
            m.insert("id".into(), Value::Any(Any::String("doc-edgeless".into())))
                .unwrap();
            m.insert(
                "primaryMode".into(),
                Value::Any(Any::String("edgeless".into())),
            )
            .unwrap();
            m.insert(
                "custom:note".into(),
                Value::Any(Any::String("extra".into())),
            )
            .unwrap();

            let mut m = raw_props.get_or_create_map("doc-page").unwrap();
            m.insert("id".into(), Value::Any(Any::String("doc-page".into())))
                .unwrap();
            m.insert("primaryMode".into(), Value::Any(Any::String("page".into())))
                .unwrap();

            let mut m = raw_props.get_or_create_map("doc-no-mode").unwrap();
            m.insert("id".into(), Value::Any(Any::String("doc-no-mode".into())))
                .unwrap();

            let mut m = raw_props.get_or_create_map("doc-deleted").unwrap();
            m.insert("id".into(), Value::Any(Any::String("doc-deleted".into())))
                .unwrap();
            m.insert(
                "primaryMode".into(),
                Value::Any(Any::String("edgeless".into())),
            )
            .unwrap();
            m.insert(DELETED_FLAG_KEY.into(), Value::Any(Any::True))
                .unwrap();

            let _empty = raw_props.get_or_create_map("doc-empty").unwrap();

            let mut m = raw_props.get_or_create_map("doc-missing-id").unwrap();
            m.insert(
                "primaryMode".into(),
                Value::Any(Any::String("edgeless".into())),
            )
            .unwrap();

            let mut m = raw_props.get_or_create_map("doc-bad-id").unwrap();
            m.insert("id".into(), Value::Any(Any::Integer(42))).unwrap();
            m.insert(
                "primaryMode".into(),
                Value::Any(Any::String("edgeless".into())),
            )
            .unwrap();

            let mut m = raw_props.get_or_create_map("doc-bad-mode").unwrap();
            m.insert("id".into(), Value::Any(Any::String("doc-bad-mode".into())))
                .unwrap();
            m.insert("primaryMode".into(), Value::Any(Any::Integer(1)))
                .unwrap();
        }
        let props_bytes = raw_props.encode_update_v1().unwrap();
        dir.db_mut()
            .load_db_table(WorkspaceDbTableName::DocProperties, &props_bytes)
            .unwrap();

        let projected_cold = dir.build_projection().unwrap().0;
        let projected_hot = dir.build_projection().unwrap().0;
        assert_eq!(projected_cold, projected_hot);

        let table = dir
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .unwrap();
        let expected_modes: Vec<(String, DocMode)> = projected_hot
            .iter()
            .map(|entry| {
                let mode = table
                    .get_row::<DocPropertiesRow>(entry.id.as_str())
                    .ok()
                    .flatten()
                    .map(|row| DocMode::from_wire(row.primary_mode.as_deref()))
                    .unwrap_or(DocMode::Page);
                (entry.id.as_str().to_owned(), mode)
            })
            .collect();
        let actual_modes: Vec<(String, DocMode)> = projected_hot
            .iter()
            .map(|entry| (entry.id.as_str().to_owned(), entry.mode))
            .collect();
        assert_eq!(actual_modes, expected_modes);
        assert_eq!(
            actual_modes,
            vec![
                ("doc-edgeless".into(), DocMode::Edgeless),
                ("doc-page".into(), DocMode::Page),
                ("doc-no-mode".into(), DocMode::Page),
                ("doc-deleted".into(), DocMode::Page),
                ("doc-empty".into(), DocMode::Page),
                ("doc-missing-id".into(), DocMode::Page),
                ("doc-bad-id".into(), DocMode::Page),
                ("doc-bad-mode".into(), DocMode::Page),
                ("doc-absent".into(), DocMode::Page),
            ]
        );

        // Adding a row later for a previously-absent doc must become visible immediately.
        let peer = y_octo::DocOptions::from_identity(9, "db$docProperties".into()).build();
        let mut added = peer.get_or_create_map("doc-absent").unwrap();
        added
            .insert("id".into(), Value::Any(Any::String("doc-absent".into())))
            .unwrap();
        added
            .insert(
                "primaryMode".into(),
                Value::Any(Any::String("edgeless".into())),
            )
            .unwrap();
        dir.db_mut()
            .load_db_table(
                WorkspaceDbTableName::DocProperties,
                &peer.encode_update_v1().unwrap(),
            )
            .unwrap();
        assert_eq!(
            dir.get_doc(&DocId::new("doc-absent").unwrap())
                .unwrap()
                .unwrap()
                .mode,
            DocMode::Edgeless
        );
    }

    #[test]
    fn lazy_projection_indexes_send_sync_empty_queries_and_duplicate_id_leftmost_match() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<WorkspaceDirectory>();

        let mut dir = new_initialized_directory();
        assert!(
            dir.get_doc(&DocId::new("missing").unwrap())
                .unwrap()
                .is_none()
        );

        for (id, title, now_ms) in [
            ("doc-c", "Gamma Notes", 300),
            ("doc-a", "Alpha Spec", 100),
            ("doc-b", "Über Plan", 200),
        ] {
            dir.create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new(id).unwrap()),
                title: title.into(),
                mode: DocMode::Page,
                now_ms,
            })
            .unwrap();
        }

        // Empty title filters and non-title reads must keep `titles_lower` unallocated.
        assert_eq!(dir.with_entries(|entries| entries.len()).unwrap(), 3);
        assert_eq!(dir.visible_doc_ids().unwrap().len(), 3);
        {
            let guard = dir.cache.lock().unwrap();
            let cached = guard.cached.as_ref().unwrap();
            assert!(cached.titles_lower.is_none());
            assert!(cached.id_order.is_none());
        }

        let empty_queries = [
            DocQuery::default(),
            DocQuery {
                title_prefix: Some(String::new()),
                title_contains: Some(String::new()),
                ..DocQuery::default()
            },
        ];
        for query in &empty_queries {
            let page = dir.query_docs(query, None).unwrap();
            assert_eq!(page.total, 3);
        }
        {
            let guard = dir.cache.lock().unwrap();
            let cached = guard.cached.as_ref().unwrap();
            assert!(cached.titles_lower.is_none());
            assert!(cached.id_order.is_none());
        }

        // Indexed `get_doc` initializes only `id_order`, not `titles_lower`.
        assert_eq!(
            dir.get_doc(&DocId::new("doc-b").unwrap())
                .unwrap()
                .unwrap()
                .title,
            "Über Plan"
        );
        for missing_id in ["000-before", "doc-ab", "zzz-after"] {
            assert!(
                dir.get_doc(&DocId::new(missing_id).unwrap())
                    .unwrap()
                    .is_none()
            );
        }
        {
            let guard = dir.cache.lock().unwrap();
            let cached = guard.cached.as_ref().unwrap();
            assert!(cached.titles_lower.is_none());
            assert!(cached.id_order.is_some());
        }

        // Non-empty title filter initializes `titles_lower` once.
        let filtered = dir
            .query_docs(
                &DocQuery {
                    title_contains: Some("über".into()),
                    ..DocQuery::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(filtered.total, 1);
        assert_eq!(filtered.entries[0].id.as_str(), "doc-b");
        assert!(
            dir.cache
                .lock()
                .unwrap()
                .cached
                .as_ref()
                .unwrap()
                .titles_lower
                .is_some()
        );

        // Mutation resets both lazy caches on the next rebuild.
        assert!(
            dir.rename_doc(&DocId::new("doc-a").unwrap(), "Alpha v2")
                .unwrap()
        );
        assert_eq!(dir.with_entries(|entries| entries.len()).unwrap(), 3);
        {
            let guard = dir.cache.lock().unwrap();
            let cached = guard.cached.as_ref().unwrap();
            assert!(cached.titles_lower.is_none());
            assert!(cached.id_order.is_none());
        }

        // Duplicate IDs in `meta.pages` must resolve to the leftmost entry in projection order.
        let mut raw_session = y_octo::DocSession::<()>::with_config(
            y_octo::DocOptions::from_identity(1, "ws-dup".to_string()),
            y_octo::SessionConfig {
                undo: y_octo::SessionUndoConfig::Disabled,
            },
        );
        let meta = y_octo::TypeTarget::from(
            raw_session
                .ensure_root("meta", y_octo::YTypeKind::Map)
                .unwrap(),
        );
        raw_session
            .begin_tx(y_octo::SessionTxOrigin::Untracked)
            .unwrap();
        raw_session
            .map_set(
                &meta,
                "pages".to_string(),
                y_octo::SessionValue::Array(Vec::new()),
            )
            .unwrap();
        let pages_target = y_octo::TypeTarget::Path(y_octo::TypePath::root("meta").key("pages"));
        let mut raw_pages = Vec::new();
        raw_pages.push(y_octo::SessionValue::Map(vec![
            (
                "id".to_string(),
                y_octo::SessionValue::Any(Any::String("aaa".into())),
            ),
            (
                "title".to_string(),
                y_octo::SessionValue::Any(Any::String("Before".into())),
            ),
            (
                "createDate".to_string(),
                y_octo::SessionValue::Any(Any::BigInt64(50)),
            ),
        ]));
        for i in 0..9_i64 {
            raw_pages.push(y_octo::SessionValue::Map(vec![
                (
                    "id".to_string(),
                    y_octo::SessionValue::Any(Any::String("dup-id".into())),
                ),
                (
                    "title".to_string(),
                    y_octo::SessionValue::Any(Any::String(format!("dup-{i}"))),
                ),
                (
                    "createDate".to_string(),
                    y_octo::SessionValue::Any(Any::BigInt64(100 + i * 10)),
                ),
            ]));
        }
        raw_pages.push(y_octo::SessionValue::Map(vec![
            (
                "id".to_string(),
                y_octo::SessionValue::Any(Any::String("zzz".into())),
            ),
            (
                "title".to_string(),
                y_octo::SessionValue::Any(Any::String("After".into())),
            ),
            (
                "createDate".to_string(),
                y_octo::SessionValue::Any(Any::BigInt64(105)),
            ),
        ]));
        raw_session.array_push(&pages_target, raw_pages).unwrap();
        let dup_root = raw_session.commit_tx().unwrap().unwrap().update;
        let dup_db = WorkspaceDb::from_root_update_v1("ws-dup", "u1", 2, &dup_root, &[]).unwrap();
        let dup_dir = WorkspaceDirectory::new(dup_db);

        let expected = dup_dir
            .with_entries(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.id.as_str() == "dup-id")
                    .cloned()
            })
            .unwrap()
            .unwrap();
        let actual = dup_dir
            .get_doc(&DocId::new("dup-id").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(actual, expected);
        assert_eq!(actual.title, "dup-0");
        assert_eq!(actual.create_date_ms, 100);
    }

    fn linear_reference_query(all: &[DocDirectoryEntry], query: &DocQuery) -> DocQueryPage {
        let mut matched = Vec::new();
        for entry in all {
            if !query.include_trashed && entry.trashed {
                continue;
            }
            matched.push(entry.clone());
        }
        let total = matched.len();
        let start = if let Some(ref cursor) = query.cursor {
            matched
                .iter()
                .position(|entry| {
                    (entry.create_date_ms, &entry.id) > (cursor.create_date_ms, &cursor.doc_id)
                })
                .unwrap_or(total)
        } else {
            query.offset.min(total)
        };
        let limit = if query.limit == 0 { total } else { query.limit };
        let end = start.saturating_add(limit).min(total);
        let entries = matched[start..end].to_vec();
        let has_more = end < total;
        let next_cursor = if has_more {
            entries.last().map(|entry| DocCursor {
                create_date_ms: entry.create_date_ms,
                doc_id: entry.id.clone(),
            })
        } else {
            None
        };
        DocQueryPage {
            entries,
            total,
            has_more,
            next_cursor,
        }
    }

    #[test]
    fn query_docs_unfiltered_binary_pagination_matches_linear_reference() {
        let empty_dir = new_initialized_directory();
        for query in [
            DocQuery::default(),
            DocQuery {
                offset: 3,
                limit: 5,
                ..DocQuery::default()
            },
            DocQuery {
                cursor: Some(DocCursor {
                    create_date_ms: 100,
                    doc_id: DocId::new("missing").unwrap(),
                }),
                limit: 2,
                ..DocQuery::default()
            },
        ] {
            assert_eq!(
                empty_dir.query_docs(&query, None).unwrap(),
                linear_reference_query(&[], &query)
            );
        }

        let mut raw = y_octo::DocSession::<()>::with_config(
            y_octo::DocOptions::from_identity(1, "ws-bin".to_string()),
            y_octo::SessionConfig {
                undo: y_octo::SessionUndoConfig::Disabled,
            },
        );
        let meta =
            y_octo::TypeTarget::from(raw.ensure_root("meta", y_octo::YTypeKind::Map).unwrap());
        raw.begin_tx(y_octo::SessionTxOrigin::Untracked).unwrap();
        raw.map_set(
            &meta,
            "pages".to_string(),
            y_octo::SessionValue::Array(Vec::new()),
        )
        .unwrap();
        let pages_target = y_octo::TypeTarget::Path(y_octo::TypePath::root("meta").key("pages"));
        let mut raw_pages = Vec::new();
        for (id, title, ts, trashed) in [
            ("", "Empty Id", 50, false),
            ("db$folders", "System Table", 60, false),
            ("userdata$u1$favorite", "User Table", 70, false),
            ("doc-b", "B", 100, false),
            ("doc-a", "A", 100, false),
            ("doc-c", "C", 100, false),
            ("doc-trashed", "Trashed", 150, true),
            ("doc-d", "D", 200, false),
            ("doc-e", "E", 300, false),
        ] {
            let mut fields = vec![
                (
                    "id".to_string(),
                    y_octo::SessionValue::Any(Any::String(id.into())),
                ),
                (
                    "title".to_string(),
                    y_octo::SessionValue::Any(Any::String(title.into())),
                ),
                (
                    "createDate".to_string(),
                    y_octo::SessionValue::Any(Any::BigInt64(ts)),
                ),
            ];
            if trashed {
                fields.push(("trash".to_string(), y_octo::SessionValue::Any(Any::True)));
            }
            raw_pages.push(y_octo::SessionValue::Map(fields));
        }
        raw.array_push(&pages_target, raw_pages).unwrap();
        let root_bytes = raw.commit_tx().unwrap().unwrap().update;
        let db = WorkspaceDb::from_root_update_v1("ws-bin", "u1", 2, &root_bytes, &[]).unwrap();
        let mut dir = WorkspaceDirectory::new(db);

        let all_entries = dir.with_entries(|entries| entries.to_vec()).unwrap();
        assert_eq!(all_entries.len(), 6);

        let cursor_cases = [
            (false, None, 0, 0),
            (false, None, 0, 2),
            (false, None, 3, 2),
            (false, None, 99, 2),
            (true, None, 0, 0),
            (true, None, 2, 3),
            (false, Some((100, "doc-a")), 0, 2),
            (false, Some((100, "doc-ab")), 0, 2),
            (false, Some((150, "doc-trashed")), 0, 2),
            (true, Some((150, "doc-trashed")), 0, 0),
            (true, Some((50, "doc-0")), 0, 2),
            (true, Some((999, "doc-z")), 0, 2),
        ];
        for (include_trashed, cursor_spec, offset, limit) in cursor_cases {
            let query = DocQuery {
                include_trashed,
                cursor: cursor_spec.map(|(ts, id)| DocCursor {
                    create_date_ms: ts,
                    doc_id: DocId::new(id).unwrap(),
                }),
                offset,
                limit,
                ..DocQuery::default()
            };
            assert_eq!(
                dir.query_docs(&query, None).unwrap(),
                linear_reference_query(&all_entries, &query),
                "{query:?}"
            );
        }

        // Restoring the only trashed doc flips `has_trashed` to false after cache invalidation.
        assert!(
            dir.restore_doc(&DocId::new("doc-trashed").unwrap())
                .unwrap()
        );
        let restored_all = dir.with_entries(|entries| entries.to_vec()).unwrap();
        let mut cursor = None;
        let mut collected = Vec::new();
        loop {
            let page = dir
                .query_docs(
                    &DocQuery {
                        include_trashed: false,
                        cursor: cursor.take(),
                        limit: 2,
                        ..DocQuery::default()
                    },
                    None,
                )
                .unwrap();
            collected.extend(page.entries.iter().map(|e| e.id.as_str().to_owned()));
            if !page.has_more {
                assert_eq!(page.next_cursor, None);
                break;
            }
            cursor = page.next_cursor;
        }
        assert_eq!(
            collected,
            restored_all
                .iter()
                .map(|e| e.id.as_str().to_owned())
                .collect::<Vec<_>>()
        );

        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(matches!(
            dir.query_docs(&DocQuery::default(), Some(&cancel)),
            Err(StoreError::Cancelled)
        ));
    }
}

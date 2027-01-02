//! Narrow host port for linked-document discovery, renaming, and creation.
//!
//! Keeps `blocksuite-editor` independent of workspace storage implementations and
//! transport protocols. Production hosts back [`WorkspaceDocDirectory`] with the
//! `affine-store` indexer, while [`InMemoryDocDirectory`] provides deterministic
//! in-memory contiguous substring matching and UTF-16 highlight spans.

use std::{collections::BTreeMap, fmt, sync::Arc};

use serde::{Deserialize, Serialize};

mod display;
mod query;
mod surface_ref;

pub use display::{DocLinkIcon, EditorDocDisplay, JournalDay};
pub use query::{
    DocQueryCancelToken, DocQueryPage, DocQueryRequest, MatchedDocSummary, PreparedQuery,
    QueryScratch, RankedDocView, Utf16HighlightSpan, match_exact_substring_utf16,
    query_ranked_slice,
};
pub(crate) use surface_ref::surface_element_target_info;
pub use surface_ref::{
    SurfaceRefOwner, SurfaceRefTargetInfo, SurfaceRefTargetKind, linked_surface_ref_owner,
    surface_ref_owner, surface_ref_target_info,
};

/// Canonical document identifier owned by the editor domain.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EditorDocId(pub String);

impl EditorDocId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for EditorDocId {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for EditorDocId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Display for EditorDocId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Primary view mode of a linked document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EditorDocMode {
    #[default]
    Page,
    Edgeless,
}

/// Lightweight document metadata displayed in linked-doc pickers and reference chips.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorDocSummary {
    pub id: EditorDocId,
    pub title: String,
    pub mode: EditorDocMode,
    pub updated_at_ms: i64,
}

/// Lifecycle presence of a document in a [`WorkspaceDocDirectory`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DocPresence {
    /// The document exists outside the trash.
    Live,
    /// The document is in the trash or permanently removed from the workspace.
    Deleted,
    /// Presence cannot be determined (unpopulated fixture or transient storage error).
    Unknown,
}

/// Read-only preview metadata rendered inside `affine:embed-linked-doc` cards.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EditorDocPreview {
    pub title: String,
    pub snippet: String,
    pub updated_at_ms: i64,
    pub revision: u64,
}

/// Resolution state of an inline `@mention` workspace member.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MentionUserState {
    Found { name: String },
    Removed,
    Loading,
    Unknown,
}

/// Lightweight workspace member metadata displayed in the `@` menu `Mention Members` group.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EditorMemberSummary {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
}

/// Error returned by [`WorkspaceDocDirectory`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirectoryError {
    NotFound(EditorDocId),
    Cancelled,
    InvalidCursor(String),
    Other(String),
}

impl fmt::Display for DirectoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "document not found: {id}"),
            Self::Cancelled => f.write_str("document query cancelled"),
            Self::InvalidCursor(cursor) => write!(f, "invalid query cursor: {cursor}"),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DirectoryError {}

/// Narrow host port decoupling `blocksuite-editor` from workspace storage backends.
///
/// Production hosts implement this port on top of `affine-store`'s document indexer;
/// [`InMemoryDocDirectory`] provides a deterministic in-memory adapter for tests and
/// standalone demos.
pub trait WorkspaceDocDirectory {
    /// Queries linked documents matching `req.query` using the host's document search backend.
    fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError>;

    /// Renames a document title in the host directory.
    fn rename_doc_title(
        &mut self,
        id: &EditorDocId,
        title: &str,
    ) -> Result<EditorDocSummary, DirectoryError>;

    /// Creates a new linked document with `title` and `mode`.
    ///
    /// When `intent_id` is `Some`, retrying with the same `intent_id` is idempotent and returns
    /// the previously created document summary if it still exists.
    fn create_linked_doc(
        &mut self,
        title: &str,
        mode: EditorDocMode,
        intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError>;

    /// Stores `update_v1`, the complete Yjs V1 state of the document `id` that
    /// [`Self::create_linked_doc`] returned in the same editor update, as the initial content of
    /// that document. Hosts persist it with the document so that a reload or a cold start opens
    /// the same blocks. Hosts that keep no document content accept it without effect.
    fn seed_created_doc(
        &mut self,
        _id: &EditorDocId,
        _update_v1: Vec<u8>,
    ) -> Result<(), DirectoryError> {
        Ok(())
    }

    /// Returns `true` if `intent_id` is already registered in the directory (linked or pending).
    fn has_create_intent(&self, intent_id: &str) -> bool;

    /// Returns `true` once the caller has durably inserted the source reference chip for `intent_id`.
    ///
    /// Once marked linked, the intent stays linked permanently so replaying the same create intent
    /// after a user manually undoes the reference chip does not insert a duplicate chip.
    fn is_create_intent_linked(&self, intent_id: &str) -> bool;

    /// Marks `intent_id`'s source reference chip as inserted so subsequent replays do not duplicate it.
    fn mark_create_intent_linked(&mut self, intent_id: &str);

    /// Marks `id` as durably registered in the workspace root page list so that a subsequent
    /// directory refresh where `id` is absent treats `id` as deleted rather than still-pending.
    fn mark_doc_root_registered(&mut self, id: &EditorDocId);

    /// Returns true if the directory contains the document outside the trash.
    fn has_doc(&self, id: &EditorDocId) -> bool {
        self.doc_preview(id).is_some()
    }

    /// Returns the lifecycle presence of `id` in the workspace.
    ///
    /// The default returns [`DocPresence::Live`] when [`Self::has_doc`] or [`Self::doc_snapshot`]
    /// resolves, and [`DocPresence::Unknown`] otherwise so unpopulated fixtures and storage errors
    /// are never misclassified as deleted.
    fn doc_presence(&self, id: &EditorDocId) -> DocPresence {
        if self.has_doc(id) || self.doc_snapshot(id).is_some() {
            DocPresence::Live
        } else {
            DocPresence::Unknown
        }
    }

    /// Read-only summary (title, body snippet, updated timestamp, revision) for an embedded
    /// linked-document card. Returns `None` when the host has no cached preview for `id`.
    fn doc_preview(&self, _id: &EditorDocId) -> Option<EditorDocPreview> {
        None
    }

    /// The primary mode and the journal day of `id` for its link icon. Returns `None` when
    /// the host does not know the document.
    fn doc_display(&self, _id: &EditorDocId) -> Option<EditorDocDisplay> {
        None
    }

    /// Read-only snapshot of a referenced document for `affine:embed-synced-doc` inline
    /// preview rendering (zero CRDT writeback).
    fn doc_snapshot(
        &self,
        _id: &EditorDocId,
    ) -> Option<Arc<blocksuite_playground_doc::read::PageSnapshot>> {
        None
    }

    /// The documents that [`Self::doc_snapshot`] has a snapshot of, in a stable order. An
    /// `affine:surface-ref` whose element is not in its own document searches these documents
    /// (`surface-ref-block.ts` `findReferencedModel`).
    fn snapshot_doc_ids(&self) -> Vec<EditorDocId> {
        Vec::new()
    }

    /// Resolve an existing journal document for `date` (`YYYY-MM-DD`), or create one.
    fn ensure_journal_doc(
        &mut self,
        date: &str,
        _relative: JournalDay,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let mut cursor = None;
        for _ in 0..32 {
            let page =
                self.query_linked_docs(&DocQueryRequest::new(date, 50).with_cursor(cursor))?;
            if let Some(found) = page.items.into_iter().find(|m| m.doc.title == date) {
                return Ok(found.doc);
            }
            let Some(next) = page.next_cursor else {
                break;
            };
            cursor = Some(next);
        }
        self.create_linked_doc(date, EditorDocMode::Page, None)
    }

    /// Resolves the display state of a mentioned workspace member.
    fn resolve_mention_user(&self, _user_id: &str) -> MentionUserState {
        MentionUserState::Unknown
    }

    /// Searches workspace members for the `@` menu `Mention Members` group.
    fn search_members(&self, _query: &str) -> Vec<EditorMemberSummary> {
        Vec::new()
    }

    fn can_invite_members(&self) -> bool {
        false
    }

    fn member_search_loading(&self, _query: &str) -> bool {
        false
    }

    fn member_search_raw_count(&self, query: &str) -> usize {
        self.search_members(query).len()
    }

    /// Whether the server has another page of member results.
    fn member_search_has_more(&self, _query: &str) -> bool {
        false
    }

    /// Monotonic revision bumped whenever member names or states change.
    fn members_revision(&self) -> u64 {
        0
    }
}

#[derive(Clone, Debug)]
struct IntentRecord {
    doc_id: EditorDocId,
    root_registered: bool,
    deleted_from_root: bool,
    source_linked: bool,
}

/// In-memory [`WorkspaceDocDirectory`] adapter for `playground` and deterministic unit tests.
#[derive(Clone, Debug)]
pub struct InMemoryDocDirectory {
    docs: BTreeMap<EditorDocId, EditorDocSummary>,
    previews: BTreeMap<EditorDocId, EditorDocPreview>,
    displays: BTreeMap<EditorDocId, EditorDocDisplay>,
    snapshots: BTreeMap<EditorDocId, Arc<blocksuite_playground_doc::read::PageSnapshot>>,
    intents: BTreeMap<String, IntentRecord>,
    pending_root_docs: std::collections::BTreeSet<EditorDocId>,
    members: Vec<EditorMemberSummary>,
    mention_states: BTreeMap<String, MentionUserState>,
    members_rev: u64,
    id_prefix: String,
    next_id: u64,
    clock_ms: i64,
}

impl Default for InMemoryDocDirectory {
    fn default() -> Self {
        Self {
            docs: BTreeMap::new(),
            previews: BTreeMap::new(),
            displays: BTreeMap::new(),
            snapshots: BTreeMap::new(),
            intents: BTreeMap::new(),
            pending_root_docs: std::collections::BTreeSet::new(),
            members: Vec::new(),
            mention_states: BTreeMap::new(),
            members_rev: 0,
            id_prefix: "doc:linked".to_string(),
            next_id: 0,
            clock_ms: 0,
        }
    }
}

impl InMemoryDocDirectory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an in-memory directory whose newly generated document IDs use `prefix`
    /// (`"{prefix}-{n}"`), avoiding cross-replica ID collisions before sync.
    pub fn with_namespace(prefix: impl Into<String>) -> Self {
        Self {
            id_prefix: prefix.into(),
            ..Self::default()
        }
    }

    pub fn with_docs(docs: impl IntoIterator<Item = EditorDocSummary>) -> Self {
        let mut dir = Self::new();
        for doc in docs {
            dir.upsert(doc);
        }
        dir
    }

    pub fn upsert(&mut self, doc: EditorDocSummary) {
        self.clock_ms = self.clock_ms.max(doc.updated_at_ms);
        self.docs.insert(doc.id.clone(), doc);
    }

    pub fn upsert_preview(&mut self, id: EditorDocId, preview: EditorDocPreview) {
        self.previews.insert(id, preview);
    }

    pub fn set_doc_display(&mut self, id: EditorDocId, display: EditorDocDisplay) {
        self.displays.insert(id, display);
    }

    pub fn upsert_snapshot(
        &mut self,
        id: EditorDocId,
        snapshot: Arc<blocksuite_playground_doc::read::PageSnapshot>,
    ) {
        self.snapshots.insert(id, snapshot);
    }

    pub fn clear_doc_snapshot(&mut self, doc_id: &str) {
        self.snapshots.remove(&EditorDocId::new(doc_id));
    }

    /// Synchronizes the directory's documents with `docs` while preserving `next_id`,
    /// existing `intents` entries whose target documents remain present, and existing
    /// `mode` / non-zero `updated_at_ms` metadata.
    pub fn retain_and_upsert_docs(&mut self, docs: impl IntoIterator<Item = EditorDocSummary>) {
        let mut incoming = BTreeMap::new();
        for mut doc in docs {
            if let Some(existing) = self.docs.get(&doc.id) {
                doc.mode = existing.mode;
                if existing.title == doc.title {
                    doc.updated_at_ms = existing.updated_at_ms;
                } else {
                    self.clock_ms = self.clock_ms.max(existing.updated_at_ms) + 1;
                    doc.updated_at_ms = self.clock_ms;
                }
            } else {
                self.clock_ms = self.clock_ms.max(doc.updated_at_ms);
            }
            incoming.insert(doc.id.clone(), doc);
        }
        for doc_id in incoming.keys() {
            self.pending_root_docs.remove(doc_id);
        }
        for rec in self.intents.values_mut() {
            if incoming.contains_key(&rec.doc_id) {
                rec.root_registered = true;
                rec.deleted_from_root = false;
            } else if rec.root_registered {
                rec.deleted_from_root = true;
            }
        }
        for id in &self.pending_root_docs {
            if !incoming.contains_key(id)
                && let Some(pending_doc) = self.docs.get(id)
            {
                incoming.insert(id.clone(), pending_doc.clone());
            }
        }
        let removed_ids: Vec<EditorDocId> = self
            .docs
            .keys()
            .filter(|id| !incoming.contains_key(*id))
            .cloned()
            .collect();
        // Evict stale body snapshots for docs removed from `self.docs` so `doc_presence`
        // reports `Deleted` and synced embeds stop rendering old body content. Keep `previews`
        // and `displays` intact so removed/trashed cards and database peek retain title/icon
        // metadata (matching `CatalogDocs`, `MobileShellDocDirectory`, and `StoreBackedDocDirectory`).
        for id in &removed_ids {
            self.snapshots.remove(id);
        }
        self.docs = incoming;
    }

    pub fn get(&self, id: &EditorDocId) -> Option<&EditorDocSummary> {
        self.docs.get(id)
    }

    pub fn len(&self) -> usize {
        self.docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    pub fn upsert_member(&mut self, member: EditorMemberSummary) {
        self.mention_states.insert(
            member.id.clone(),
            MentionUserState::Found {
                name: member.name.clone(),
            },
        );
        if let Some(existing) = self.members.iter_mut().find(|m| m.id == member.id) {
            *existing = member;
        } else {
            self.members.push(member);
        }
        self.members_rev = self.members_rev.wrapping_add(1);
    }

    pub fn set_mention_user_state(&mut self, user_id: impl Into<String>, state: MentionUserState) {
        let id = user_id.into();
        match &state {
            MentionUserState::Found { name } => {
                if let Some(existing) = self.members.iter_mut().find(|m| m.id == id) {
                    existing.name = name.clone();
                }
            }
            MentionUserState::Removed => self.members.retain(|m| m.id != id),
            MentionUserState::Unknown | MentionUserState::Loading => {}
        }
        self.mention_states.insert(id, state);
        self.members_rev = self.members_rev.wrapping_add(1);
    }

    pub fn remove_member(&mut self, user_id: &str) {
        self.members.retain(|m| m.id != user_id);
        self.mention_states
            .insert(user_id.to_string(), MentionUserState::Removed);
        self.members_rev = self.members_rev.wrapping_add(1);
    }
}

impl WorkspaceDocDirectory for InMemoryDocDirectory {
    fn has_doc(&self, id: &EditorDocId) -> bool {
        self.docs.contains_key(id)
    }

    fn doc_presence(&self, id: &EditorDocId) -> DocPresence {
        if self.docs.contains_key(id) || self.snapshots.contains_key(id) {
            DocPresence::Live
        } else if !self.docs.is_empty() {
            DocPresence::Deleted
        } else {
            DocPresence::Unknown
        }
    }

    fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        query::query_in_memory_docs(&self.docs, req)
    }

    fn rename_doc_title(
        &mut self,
        id: &EditorDocId,
        title: &str,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let Some(doc) = self.docs.get_mut(id) else {
            return Err(DirectoryError::NotFound(id.clone()));
        };
        self.clock_ms += 1;
        doc.title = title.to_string();
        doc.updated_at_ms = self.clock_ms;
        let updated = doc.clone();
        if let Some(preview) = self.previews.get_mut(id) {
            preview.title = updated.title.clone();
            preview.updated_at_ms = self.clock_ms;
            preview.revision = preview.revision.wrapping_add(1);
        }
        Ok(updated)
    }

    fn create_linked_doc(
        &mut self,
        title: &str,
        mode: EditorDocMode,
        intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        if let Some(intent) = intent_id
            && let Some(rec) = self.intents.get(intent)
        {
            if rec.deleted_from_root {
                return Err(DirectoryError::NotFound(rec.doc_id.clone()));
            }
            if let Some(existing) = self.docs.get(&rec.doc_id) {
                return Ok(existing.clone());
            }
            self.clock_ms += 1;
            let summary = EditorDocSummary {
                id: rec.doc_id.clone(),
                title: title.to_string(),
                mode,
                updated_at_ms: self.clock_ms,
            };
            self.docs.insert(rec.doc_id.clone(), summary.clone());
            self.pending_root_docs.insert(rec.doc_id.clone());
            return Ok(summary);
        }

        let id = loop {
            self.next_id += 1;
            let candidate = EditorDocId::new(format!("{}-{}", self.id_prefix, self.next_id));
            if !self.docs.contains_key(&candidate)
                && !self.intents.values().any(|r| r.doc_id == candidate)
            {
                break candidate;
            }
        };
        self.clock_ms += 1;
        let summary = EditorDocSummary {
            id: id.clone(),
            title: title.to_string(),
            mode,
            updated_at_ms: self.clock_ms,
        };
        self.docs.insert(id.clone(), summary.clone());
        self.pending_root_docs.insert(id.clone());
        if let Some(intent) = intent_id {
            self.intents.insert(
                intent.to_string(),
                IntentRecord {
                    doc_id: id,
                    root_registered: false,
                    deleted_from_root: false,
                    source_linked: false,
                },
            );
        }
        Ok(summary)
    }

    fn seed_created_doc(
        &mut self,
        id: &EditorDocId,
        update_v1: Vec<u8>,
    ) -> Result<(), DirectoryError> {
        if !self.docs.contains_key(id) {
            return Err(DirectoryError::NotFound(id.clone()));
        }
        let mut page = blocksuite_playground_doc::session::PageDocSession::new(id.as_str(), 1)
            .map_err(|err| DirectoryError::Other(err.to_string()))?;
        page.apply_remote_update_v1(&update_v1)
            .map_err(|err| DirectoryError::Other(err.to_string()))?;
        let snapshot = page
            .read_page_snapshot()
            .map_err(|err| DirectoryError::Other(err.to_string()))?;
        self.snapshots.insert(id.clone(), Arc::new(snapshot));
        Ok(())
    }

    fn has_create_intent(&self, intent_id: &str) -> bool {
        self.intents.contains_key(intent_id)
    }

    fn is_create_intent_linked(&self, intent_id: &str) -> bool {
        self.intents
            .get(intent_id)
            .is_some_and(|rec| rec.source_linked)
    }

    fn mark_create_intent_linked(&mut self, intent_id: &str) {
        if let Some(rec) = self.intents.get_mut(intent_id) {
            rec.source_linked = true;
        }
    }

    fn mark_doc_root_registered(&mut self, id: &EditorDocId) {
        self.pending_root_docs.remove(id);
        for rec in self.intents.values_mut() {
            if rec.doc_id == *id {
                rec.root_registered = true;
                rec.deleted_from_root = false;
            }
        }
    }

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        if let Some(preview) = self.previews.get(id) {
            return Some(preview.clone());
        }
        self.docs.get(id).map(|doc| EditorDocPreview {
            title: doc.title.clone(),
            snippet: String::new(),
            updated_at_ms: doc.updated_at_ms,
            revision: 0,
        })
    }

    fn doc_display(&self, id: &EditorDocId) -> Option<EditorDocDisplay> {
        self.displays.get(id).copied()
    }

    fn doc_snapshot(
        &self,
        id: &EditorDocId,
    ) -> Option<Arc<blocksuite_playground_doc::read::PageSnapshot>> {
        self.snapshots.get(id).cloned()
    }

    fn snapshot_doc_ids(&self) -> Vec<EditorDocId> {
        self.snapshots
            .keys()
            .filter(|id| self.docs.contains_key(*id))
            .cloned()
            .collect()
    }

    fn ensure_journal_doc(
        &mut self,
        date: &str,
        relative: JournalDay,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let prefixed = format!("Journal {date}");
        if let Some(existing) = self.docs.values().find(|doc| {
            self.displays
                .get(&doc.id)
                .is_some_and(|display| display.journal.is_some())
                && (doc.title == date || doc.title == prefixed)
        }) {
            return Ok(existing.clone());
        }
        let summary = self.create_linked_doc(date, EditorDocMode::Page, None)?;
        self.displays.insert(
            summary.id.clone(),
            EditorDocDisplay {
                mode: EditorDocMode::Page,
                journal: Some(relative),
            },
        );
        Ok(summary)
    }

    fn resolve_mention_user(&self, user_id: &str) -> MentionUserState {
        self.mention_states
            .get(user_id)
            .cloned()
            .unwrap_or(MentionUserState::Unknown)
    }

    fn search_members(&self, query: &str) -> Vec<EditorMemberSummary> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.members.clone();
        }
        self.members
            .iter()
            .filter(|m| match_exact_substring_utf16(&m.name, trimmed).is_some())
            .cloned()
            .collect()
    }

    fn members_revision(&self) -> u64 {
        self.members_rev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_directory_supports_pagination_cancellation_rename_and_create() {
        let mut dir = InMemoryDocDirectory::with_docs([
            EditorDocSummary {
                id: EditorDocId::from("doc:1"),
                title: "Design".into(),
                mode: EditorDocMode::Page,
                updated_at_ms: 100,
            },
            EditorDocSummary {
                id: EditorDocId::from("doc:2"),
                title: "Design System".into(),
                mode: EditorDocMode::Page,
                updated_at_ms: 200,
            },
            EditorDocSummary {
                id: EditorDocId::from("doc:3"),
                title: "Mobile Design Spec".into(),
                mode: EditorDocMode::Edgeless,
                updated_at_ms: 300,
            },
        ]);

        // Exact match ("Design") ranks before longer partial matches regardless of position.
        let p1 = dir
            .query_linked_docs(&DocQueryRequest::new("design", 2))
            .expect("page 1");
        assert_eq!(p1.items.len(), 2);
        assert_eq!(p1.items[0].doc.id, EditorDocId::from("doc:1"));
        assert_eq!(p1.items[0].score, 0.0);
        assert_eq!(p1.items[1].doc.id, EditorDocId::from("doc:2"));
        assert!(p1.next_cursor.is_some());

        let p2 = dir
            .query_linked_docs(&DocQueryRequest::new("design", 2).with_cursor(p1.next_cursor))
            .expect("page 2");
        assert_eq!(p2.items.len(), 1);
        assert_eq!(p2.items[0].doc.id, EditorDocId::from("doc:3"));
        assert_eq!(p2.next_cursor, None);

        // Cancelled token returns empty page with cancelled=true.
        let cancel = DocQueryCancelToken::new();
        cancel.cancel();
        let cancelled = dir
            .query_linked_docs(&DocQueryRequest::new("design", 10).with_cancel(cancel))
            .expect("cancelled query");
        assert!(cancelled.cancelled);
        assert!(cancelled.items.is_empty());

        // Rename & create
        let renamed = dir
            .rename_doc_title(&EditorDocId::from("doc:1"), "Design v2")
            .expect("rename");
        assert_eq!(renamed.title, "Design v2");

        let created = dir
            .create_linked_doc("🚀 Release Checklist", EditorDocMode::Page, None)
            .expect("create");
        assert_eq!(created.title, "🚀 Release Checklist");
        assert_eq!(dir.len(), 4);
    }

    #[test]
    fn create_linked_doc_skips_preexisting_ids_and_replays_intent_idempotently() {
        let mut dir = InMemoryDocDirectory::with_docs([EditorDocSummary {
            id: EditorDocId::from("doc:linked-1"),
            title: "Original".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 100,
        }]);

        let first = dir
            .create_linked_doc("Different", EditorDocMode::Page, Some("intent-1"))
            .expect("first create");
        assert_eq!(first.id, EditorDocId::from("doc:linked-2"));
        assert_eq!(first.title, "Different");
        assert_eq!(dir.len(), 2);
        assert_eq!(
            dir.get(&EditorDocId::from("doc:linked-1"))
                .map(|doc| doc.title.as_str()),
            Some("Original")
        );

        let replayed = dir
            .create_linked_doc("Different", EditorDocMode::Page, Some("intent-1"))
            .expect("idempotent replay");
        assert_eq!(replayed, first);
        assert_eq!(dir.len(), 2);
    }

    #[test]
    fn retain_and_upsert_separates_root_registration_from_source_link_ledger() {
        // Probe 1: completed intent survives transient empty refresh and keeps original doc ID
        // + linked=true across re-appearance.
        let mut dir = InMemoryDocDirectory::new();
        let alpha = dir
            .create_linked_doc("Alpha", EditorDocMode::Page, Some("intent-1"))
            .expect("create Alpha");
        dir.mark_create_intent_linked("intent-1");
        dir.retain_and_upsert_docs([alpha.clone()]);
        dir.retain_and_upsert_docs([]);
        dir.retain_and_upsert_docs([alpha.clone()]);
        let replayed = dir
            .create_linked_doc("Alpha", EditorDocMode::Page, Some("intent-1"))
            .expect("replay Alpha");
        assert_eq!(replayed.id, alpha.id);
        assert!(dir.is_create_intent_linked("intent-1"));

        // Probe 2: unlinked doc that appeared in a valid root list and was later deleted from
        // the root list must disappear from `query_linked_docs` immediately.
        let draft = dir
            .create_linked_doc("Draft", EditorDocMode::Page, Some("intent-2"))
            .expect("create Draft");
        assert!(!dir.is_create_intent_linked("intent-2"));
        dir.retain_and_upsert_docs([alpha.clone(), draft.clone()]);
        dir.retain_and_upsert_docs([]);
        let query = dir
            .query_linked_docs(&DocQueryRequest::new("Draft", 10))
            .expect("query Draft");
        assert!(
            query.items.is_empty(),
            "deleted Draft doc must disappear from query_linked_docs: {:?}",
            query.items
        );

        // Probe 3: once a doc was confirmed in a valid root list and then deleted from it,
        // replaying its original intent MUST return Err(NotFound) without reviving it (both
        // for unlinked and source-linked intents).
        for (source_linked, intent) in [(false, "intent-del-unlinked"), (true, "intent-del-linked")]
        {
            let mut dir = InMemoryDocDirectory::new();
            let alpha = dir
                .create_linked_doc("Alpha", EditorDocMode::Page, Some(intent))
                .expect("create Alpha");
            if source_linked {
                dir.mark_create_intent_linked(intent);
            }
            dir.retain_and_upsert_docs([alpha.clone()]);
            dir.retain_and_upsert_docs([]);
            let err = dir
                .create_linked_doc("Alpha", EditorDocMode::Page, Some(intent))
                .expect_err("deleted doc must not be revived by replaying old intent");
            assert_eq!(err, DirectoryError::NotFound(alpha.id.clone()));
            let after = dir
                .query_linked_docs(&DocQueryRequest::new("Alpha", 10))
                .expect("query Alpha after rejected replay");
            assert!(
                after.items.is_empty(),
                "source_linked={source_linked}: rejected replay must not revive Alpha in picker: {:?}",
                after.items
            );
        }

        // Probe 4: mark_doc_root_registered closes the deletion window before any intermediate
        // retain_and_upsert_docs([doc]) refresh has occurred.
        let mut dir = InMemoryDocDirectory::new();
        let immediate = dir
            .create_linked_doc(
                "Immediate",
                EditorDocMode::Page,
                Some("intent-immediate-del"),
            )
            .expect("create Immediate");
        dir.mark_doc_root_registered(&immediate.id);
        dir.retain_and_upsert_docs([]);
        let query = dir
            .query_linked_docs(&DocQueryRequest::new("Immediate", 10))
            .expect("query Immediate after delete");
        assert!(query.items.is_empty());
        let err = dir
            .create_linked_doc(
                "Immediate",
                EditorDocMode::Page,
                Some("intent-immediate-del"),
            )
            .expect_err("deleted doc after mark_doc_root_registered must not revive");
        assert_eq!(err, DirectoryError::NotFound(immediate.id));
    }

    #[test]
    fn seeded_created_doc_exposes_its_blocks_as_a_snapshot() {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        let mut dir = InMemoryDocDirectory::new();
        let created = dir
            .create_linked_doc("Moved", EditorDocMode::Page, None)
            .expect("create");
        let mut page = PageDocSession::new(created.id.as_str(), 7).expect("page");
        page.add_block(
            "seed-root",
            BlockSpec::Page {
                title: "Moved".into(),
            },
            None,
            None,
            0,
        )
        .expect("root");
        page.add_block(
            "seed-p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Body".into(),
            },
            Some("seed-root"),
            None,
            1,
        )
        .expect("paragraph");
        let update = page.encode_update_v1().expect("update");

        let missing = EditorDocId::new("doc:absent");
        assert_eq!(
            dir.seed_created_doc(&missing, update.clone()),
            Err(DirectoryError::NotFound(missing))
        );
        dir.seed_created_doc(&created.id, update).expect("seed");
        let snapshot = dir.doc_snapshot(&created.id).expect("snapshot");
        assert!(snapshot.block("seed-p").is_some());
        assert_eq!(dir.snapshot_doc_ids(), [created.id]);
    }

    #[test]
    fn default_ensure_journal_doc_reuses_existing_date_without_duplicating() {
        struct DefaultJournalDir(InMemoryDocDirectory);
        impl WorkspaceDocDirectory for DefaultJournalDir {
            fn query_linked_docs(
                &self,
                req: &DocQueryRequest,
            ) -> Result<DocQueryPage, DirectoryError> {
                self.0.query_linked_docs(req)
            }
            fn rename_doc_title(
                &mut self,
                id: &EditorDocId,
                title: &str,
            ) -> Result<EditorDocSummary, DirectoryError> {
                self.0.rename_doc_title(id, title)
            }
            fn create_linked_doc(
                &mut self,
                title: &str,
                mode: EditorDocMode,
                intent_id: Option<&str>,
            ) -> Result<EditorDocSummary, DirectoryError> {
                self.0.create_linked_doc(title, mode, intent_id)
            }
            fn has_create_intent(&self, intent_id: &str) -> bool {
                self.0.has_create_intent(intent_id)
            }
            fn is_create_intent_linked(&self, intent_id: &str) -> bool {
                self.0.is_create_intent_linked(intent_id)
            }
            fn mark_create_intent_linked(&mut self, intent_id: &str) {
                self.0.mark_create_intent_linked(intent_id);
            }
            fn mark_doc_root_registered(&mut self, id: &EditorDocId) {
                self.0.mark_doc_root_registered(id);
            }
        }

        let mut dir = DefaultJournalDir(InMemoryDocDirectory::new());
        let first = dir
            .ensure_journal_doc("2026-12-14", JournalDay::Today)
            .expect("first journal");
        let second = dir
            .ensure_journal_doc("2026-12-14", JournalDay::Today)
            .expect("reused journal");
        assert_eq!(first.id, second.id);
        let matches = dir
            .query_linked_docs(&DocQueryRequest::new("2026-12-14", 10))
            .expect("query");
        assert_eq!(matches.items.len(), 1);
    }

    #[test]
    fn removed_member_excluded_from_search_and_resolves_removed() {
        let mut dir = InMemoryDocDirectory::new();
        dir.upsert_member(EditorMemberSummary {
            id: "u-lin".into(),
            name: "Lin Chen".into(),
            avatar_url: None,
        });
        dir.upsert_member(EditorMemberSummary {
            id: "u-alex".into(),
            name: "Alex Rivera".into(),
            avatar_url: None,
        });
        assert_eq!(dir.search_members("").len(), 2);
        dir.set_mention_user_state("u-lin", MentionUserState::Removed);
        let hits = dir.search_members("");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "u-alex");
        assert!(dir.search_members("Lin").is_empty());
        assert_eq!(dir.resolve_mention_user("u-lin"), MentionUserState::Removed);
    }
}

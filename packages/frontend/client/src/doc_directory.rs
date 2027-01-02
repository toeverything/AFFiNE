//! Production [`blocksuite_editor::WorkspaceDocDirectory`] backed by a shared
//! `Arc<Mutex<WorkspaceDirectory>>` (Single Root Writer).
//!
//! Enforces all four-reviewer locked invariants:
//! 1. Persists `root_registered = true` immediately upon root doc write success (decoupled from
//!    child page skeleton initialization).
//! 2. Replaying an `intent_id` whose root-registered document was deleted from `meta.pages`
//!    always returns `Err(DirectoryError::NotFound)` and never revives the deleted document (`F1`).
//! 3. Tracks in-session `intent_id` idempotent replay and retires confirmed intents.
//! 4. Ephemeral (`intent_id: None`) creations use a 128-bit CSPRNG replica seed (`getrandom`)
//!    + existence guard so offline replicas across processes never collide on `"ephemeral-1"`.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
};

use affine_store::{
    directory::{CreateDocId, CreateDocRequest, DocId, DocMode, WorkspaceDirectory},
    workspace_db::{PendingDocUpdate, derive_page_id_for_op},
};
use blocksuite_editor::{
    DirectoryError, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode, EditorDocPreview,
    EditorDocSummary, WorkspaceDocDirectory,
    directory::{RankedDocView, query_ranked_slice},
};
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    session::PageDocSession,
};
use serde::{Deserialize, Serialize};

fn generate_replica_seed_hex() -> Result<String, DirectoryError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|err| DirectoryError::Other(format!("CSPRNG failure: {err}")))?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Persisted state for a single linked-document creation intent.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIntentEntry {
    pub doc_id: String,
    pub mode: String,
    /// `true` immediately after `WorkspaceDb` writes `meta.pages` + `spaces[pageId]`.
    pub root_registered: bool,
    /// `true` once the caller inserted the source reference chip for this intent.
    pub source_linked: bool,
    /// `true` once the child page skeleton initialization has been confirmed.
    pub skeleton_initialized: bool,
}

/// Workspace-bound serializable create-intent ledger surviving restarts.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIntentLedger {
    pub space_id: String,
    pub intents: BTreeMap<String, CreateIntentEntry>,
}

#[derive(Default)]
struct CachedDocContent {
    revision: u64,
    snippet: Option<String>,
    snapshot: Option<Arc<PageSnapshot>>,
    synced_root_title: Option<(u64, String)>,
}

type DocUpdateLoader = Arc<dyn Fn(&str) -> Option<(u64, Vec<u8>)> + Send + Sync>;

fn extract_snapshot_snippet(snapshot: &PageSnapshot) -> String {
    let Some(root) = &snapshot.root else {
        return String::new();
    };
    let mut parts = Vec::new();
    for node in root.walk() {
        let text = match &node.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                text.plain.trim()
            }
            BlockContent::Callout { text, .. } => text.plain.trim(),
            BlockContent::Code { text, .. } => text.trim(),
            _ => "",
        };
        if !text.is_empty() {
            parts.push(text.replace("\r\n", " ").replace(['\r', '\n'], " "));
            if parts.len() >= 2 {
                break;
            }
        }
    }
    parts.join(" ")
}

/// Production [`WorkspaceDocDirectory`] backed by a shared [`WorkspaceDirectory`] and [`CreateIntentLedger`].
pub struct StoreBackedDocDirectory {
    directory: Arc<Mutex<WorkspaceDirectory>>,
    ledger: CreateIntentLedger,
    now_ms: i64,
    replica_seed: Option<String>,
    next_ephemeral_op: u64,
    page_cache: Mutex<BTreeMap<String, CachedDocContent>>,
    doc_loader: Option<DocUpdateLoader>,
}

impl StoreBackedDocDirectory {
    /// Wrap a newly owned [`WorkspaceDirectory`] in a shared single-root-writer handle.
    pub fn new(directory: WorkspaceDirectory, initial_now_ms: i64) -> Self {
        Self::from_shared(Arc::new(Mutex::new(directory)), initial_now_ms)
    }

    /// Attach to an existing shared [`WorkspaceDirectory`] (e.g. shared with [`crate::WorkspaceDomainService`]).
    pub fn from_shared(directory: Arc<Mutex<WorkspaceDirectory>>, initial_now_ms: i64) -> Self {
        let space_id = directory
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .db()
            .space_id()
            .to_string();
        let replica_seed = generate_replica_seed_hex().ok();
        Self {
            directory,
            ledger: CreateIntentLedger {
                space_id,
                intents: BTreeMap::new(),
            },
            now_ms: initial_now_ms,
            replica_seed,
            next_ephemeral_op: 0,
            page_cache: Mutex::new(BTreeMap::new()),
            doc_loader: None,
        }
    }

    /// Attach an on-demand `(revision, v1_update_bytes)` loader for child page documents so
    /// `doc_preview` and `doc_snapshot` resolve embedded linked/synced document cards directly
    /// from the host document store.
    pub fn with_doc_loader(
        mut self,
        loader: impl Fn(&str) -> Option<(u64, Vec<u8>)> + Send + Sync + 'static,
    ) -> Self {
        self.doc_loader = Some(Arc::new(loader));
        self
    }

    fn lock_page_cache(&self) -> MutexGuard<'_, BTreeMap<String, CachedDocContent>> {
        self.page_cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn with_page_cache_entry(&self, doc_id: &str, f: impl FnOnce(&mut CachedDocContent)) {
        let mut cache = self.lock_page_cache();
        match cache.get_mut(doc_id) {
            Some(entry) => f(entry),
            None => {
                let mut entry = CachedDocContent::default();
                f(&mut entry);
                cache.insert(doc_id.to_string(), entry);
            }
        }
    }

    /// Register or refresh a decoded child page snapshot for `id` (zero CRDT writeback).
    pub fn upsert_doc_snapshot(&self, id: &EditorDocId, snap: Arc<PageSnapshot>, revision: u64) {
        self.with_page_cache_entry(id.as_str(), |e| {
            e.revision = revision;
            e.snippet = None;
            e.snapshot = Some(snap);
        });
    }

    /// Drop the decoded page of a closed document. The search snippet and the title mark stay.
    pub(crate) fn evict_doc_snapshot(&self, doc_id: &str) {
        let snapshot = match self.lock_page_cache().get_mut(doc_id) {
            Some(entry) => {
                let snapshot = entry.snapshot.take();
                if entry.snippet.is_none() {
                    entry.snippet = snapshot.as_deref().map(extract_snapshot_snippet);
                }
                snapshot
            }
            None => None,
        };
        drop(snapshot);
    }

    /// Number of documents whose decoded page is in memory.
    pub fn cached_snapshot_count(&self) -> usize {
        self.lock_page_cache()
            .values()
            .filter(|entry| entry.snapshot.is_some())
            .count()
    }

    /// Write the page title and edit time together. A cached title cannot suppress a new date.
    pub(crate) fn sync_page_meta_if_present(
        &self,
        doc_id: &str,
        title: Option<&str>,
        updated_date_ms: Option<i64>,
    ) -> Result<Option<Vec<u8>>, affine_store::StoreError> {
        if updated_date_ms.is_none() {
            let Some(title) = title else {
                return Ok(None);
            };
            let root_rev = self.lock_directory().db().root().revision();
            if self
                .lock_page_cache()
                .get(doc_id)
                .and_then(|c| c.synced_root_title.as_ref())
                .is_some_and(|(rev, t)| *rev == root_rev && t == title)
            {
                return Ok(None);
            }
        }
        let (root_update, synced_rev) = {
            let mut dir = self.lock_directory();
            let update = match dir.db_mut().edit_page_meta(doc_id, title, updated_date_ms) {
                Err(affine_store::StoreError::DocNotFound(_)) => return Ok(None),
                result => result?,
            };
            (update, dir.db().root().revision())
        };
        let Some(page_title) = title else {
            return Ok(root_update);
        };
        self.with_page_cache_entry(doc_id, |e| {
            if e.synced_root_title
                .as_ref()
                .is_none_or(|(r, _)| synced_rev >= *r)
            {
                e.synced_root_title = Some((synced_rev, page_title.to_string()));
            }
        });
        Ok(root_update)
    }

    /// Decode and cache a child page's binary v1 CRDT update for embedded card previews.
    pub fn load_doc_update_v1(
        &self,
        id: &EditorDocId,
        update_v1: &[u8],
        revision: u64,
    ) -> Result<(), DirectoryError> {
        let mut session = PageDocSession::new(id.as_str(), 1)
            .map_err(|e| DirectoryError::Other(e.to_string()))?;
        if !update_v1.is_empty() {
            session
                .apply_remote_update_v1(update_v1)
                .map_err(|e| DirectoryError::Other(e.to_string()))?;
        }
        let snapshot = session
            .read_page_snapshot_arc()
            .map_err(|e| DirectoryError::Other(e.to_string()))?;
        self.upsert_doc_snapshot(id, snapshot, revision);
        Ok(())
    }

    fn ensure_doc_loaded(&self, doc_id: &str) {
        if let Some(loader) = &self.doc_loader
            && let Some((rev, bytes)) = loader(doc_id)
            && self
                .lock_page_cache()
                .get(doc_id)
                .is_none_or(|c| c.snapshot.is_none() || c.revision != rev)
        {
            let _ = self.load_doc_update_v1(&EditorDocId::new(doc_id), &bytes, rev);
        }
    }

    fn resolve_cached_snapshot(&self, doc_id: &str) -> Option<Arc<PageSnapshot>> {
        self.ensure_doc_loaded(doc_id);
        self.lock_page_cache()
            .get(doc_id)
            .and_then(|c| c.snapshot.as_ref().map(Arc::clone))
    }

    fn store_snippet(&self, id: &str, rev: u64, snap: &Arc<PageSnapshot>, snip: String) {
        if let Some(e) = self.lock_page_cache().get_mut(id)
            && e.revision == rev
            && e.snippet.is_none()
            && e.snapshot.as_ref().is_some_and(|s| Arc::ptr_eq(s, snap))
        {
            e.snippet = Some(snip);
        }
    }

    fn resolve_cached_preview(&self, doc_id: &str) -> Option<(u64, String)> {
        self.ensure_doc_loaded(doc_id);
        let (rev, snap) = {
            let cache = self.lock_page_cache();
            let entry = cache.get(doc_id)?;
            if let Some(snippet) = &entry.snippet {
                return Some((entry.revision, snippet.clone()));
            }
            (entry.revision, Arc::clone(entry.snapshot.as_ref()?))
        };
        let computed = extract_snapshot_snippet(&snap);
        self.store_snippet(doc_id, rev, &snap, computed.clone());
        Some((rev, computed))
    }

    pub fn shared_directory(&self) -> Arc<Mutex<WorkspaceDirectory>> {
        Arc::clone(&self.directory)
    }

    pub fn lock_directory(&self) -> MutexGuard<'_, WorkspaceDirectory> {
        self.directory.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(feature = "cloud-sync")]
    pub(crate) fn now_ms(&self) -> i64 {
        self.now_ms
    }

    pub fn set_now_ms(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
    }

    pub fn ledger(&self) -> &CreateIntentLedger {
        &self.ledger
    }

    pub fn drain_pending_updates(&mut self) -> Vec<PendingDocUpdate> {
        self.lock_directory().drain_pending_updates()
    }

    /// Record that the child page skeleton has finished initializing, and idempotently retire
    /// the intent from the in-session ledger once confirmed.
    pub fn confirm_child_skeleton_and_retire(&mut self, intent_id: &str) -> bool {
        let Some(entry) = self.ledger.intents.get_mut(intent_id) else {
            return false;
        };
        entry.skeleton_initialized = true;
        true
    }

    /// Return all intents whose child page skeleton has not yet been confirmed (for crash replay).
    pub fn unfinished_intents(&self) -> Vec<(&str, &CreateIntentEntry)> {
        self.ledger
            .intents
            .iter()
            .filter(|(_, entry)| !entry.skeleton_initialized)
            .map(|(k, v)| (k.as_str(), v))
            .collect()
    }

    fn next_unique_ephemeral_create_id(
        &mut self,
        dir: &WorkspaceDirectory,
    ) -> Result<CreateDocId, DirectoryError> {
        let space_id = dir.db().space_id();
        let seed = match &self.replica_seed {
            Some(s) => s.clone(),
            None => {
                let fresh = generate_replica_seed_hex()?;
                self.replica_seed = Some(fresh.clone());
                fresh
            }
        };

        loop {
            self.next_ephemeral_op = self.next_ephemeral_op.saturating_add(1);
            let op_key = format!("ephemeral-{seed}-{}", self.next_ephemeral_op);
            let candidate_id = derive_page_id_for_op(space_id, &op_key);
            let doc_id =
                DocId::new(&candidate_id).map_err(|e| DirectoryError::Other(e.to_string()))?;
            let exists = dir
                .get_doc(&doc_id)
                .map_err(|e| DirectoryError::Other(e.to_string()))?
                .is_some();
            if !exists {
                return CreateDocId::from_op(op_key)
                    .map_err(|e| DirectoryError::Other(e.to_string()));
            }
        }
    }
}

fn to_store_mode(mode: EditorDocMode) -> DocMode {
    match mode {
        EditorDocMode::Page => DocMode::Page,
        EditorDocMode::Edgeless => DocMode::Edgeless,
    }
}

fn to_editor_mode(mode: DocMode) -> EditorDocMode {
    match mode {
        DocMode::Page => EditorDocMode::Page,
        DocMode::Edgeless => EditorDocMode::Edgeless,
    }
}

impl WorkspaceDocDirectory for StoreBackedDocDirectory {
    fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        if req.cancel.is_cancelled() {
            return Ok(DocQueryPage {
                items: Vec::new(),
                next_cursor: None,
                cancelled: true,
            });
        }
        if let Some(raw) = &req.cursor
            && raw.parse::<usize>().is_err()
        {
            return Err(DirectoryError::InvalidCursor(raw.clone()));
        }

        self.lock_directory()
            .with_entries(|entries| {
                query_ranked_slice(
                    entries,
                    req,
                    |entry| {
                        (!entry.trashed).then(|| RankedDocView {
                            id: entry.id.as_str(),
                            title: entry.title.as_str(),
                            updated_at_ms: entry.updated_date_ms.unwrap_or(entry.create_date_ms),
                        })
                    },
                    |entry| EditorDocSummary {
                        id: EditorDocId::new(entry.id.as_str()),
                        title: entry.title.clone(),
                        mode: to_editor_mode(entry.mode),
                        updated_at_ms: entry.updated_date_ms.unwrap_or(entry.create_date_ms),
                    },
                )
            })
            .map_err(|e| DirectoryError::Other(e.to_string()))?
    }

    fn rename_doc_title(
        &mut self,
        id: &EditorDocId,
        title: &str,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let doc_id = DocId::new(id.as_str()).map_err(|e| DirectoryError::Other(e.to_string()))?;
        let mut dir = self.lock_directory();
        let existing = dir
            .get_doc(&doc_id)
            .map_err(|e| DirectoryError::Other(e.to_string()))?
            .ok_or_else(|| DirectoryError::NotFound(id.clone()))?;
        dir.rename_doc(&doc_id, title)
            .map_err(|e| DirectoryError::Other(e.to_string()))?;
        Ok(EditorDocSummary {
            id: id.clone(),
            title: title.to_string(),
            mode: to_editor_mode(existing.mode),
            updated_at_ms: existing.updated_date_ms.unwrap_or(existing.create_date_ms),
        })
    }

    fn create_linked_doc(
        &mut self,
        title: &str,
        mode: EditorDocMode,
        intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let store_mode = to_store_mode(mode);

        // Invariant 2 (F1): if this intent was already root-registered and is now absent from
        // `meta.pages`, it was deleted — return `Err(NotFound)` and NEVER revive it.
        if let Some(intent) = intent_id
            && let Some(rec) = self.ledger.intents.get(intent).cloned()
        {
            let dir = self.lock_directory();
            let doc_id =
                DocId::new(&rec.doc_id).map_err(|e| DirectoryError::Other(e.to_string()))?;
            if let Some(existing) = dir
                .get_doc(&doc_id)
                .map_err(|e| DirectoryError::Other(e.to_string()))?
            {
                return Ok(EditorDocSummary {
                    id: EditorDocId::new(existing.id.as_str()),
                    title: existing.title,
                    mode: to_editor_mode(existing.mode),
                    updated_at_ms: existing.updated_date_ms.unwrap_or(existing.create_date_ms),
                });
            }
            if rec.root_registered {
                return Err(DirectoryError::NotFound(EditorDocId::new(rec.doc_id)));
            }
        }

        let created = {
            let create_id = match intent_id {
                Some(intent) => CreateDocId::from_op(intent)
                    .map_err(|e| DirectoryError::Other(e.to_string()))?,
                None => {
                    let shared = Arc::clone(&self.directory);
                    let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    self.next_unique_ephemeral_create_id(&guard)?
                }
            };
            let mut dir = self.lock_directory();
            let outcome = dir
                .create_live_doc(CreateDocRequest {
                    id: create_id,
                    title: title.to_string(),
                    mode: store_mode,
                    now_ms: self.now_ms,
                })
                .map_err(|e| DirectoryError::Other(e.to_string()))?;
            let summary = dir
                .get_doc(&outcome.doc_id)
                .map_err(|e| DirectoryError::Other(e.to_string()))?
                .ok_or_else(|| {
                    DirectoryError::NotFound(EditorDocId::new(outcome.doc_id.as_str()))
                })?;
            (outcome, summary)
        };

        // Invariant 1: root write succeeded -> immediately persist `root_registered = true`.
        if let Some(intent) = intent_id {
            self.ledger
                .intents
                .entry(intent.to_string())
                .and_modify(|entry| {
                    entry.doc_id = created.0.doc_id.as_str().to_string();
                    entry.root_registered = true;
                })
                .or_insert_with(|| CreateIntentEntry {
                    doc_id: created.0.doc_id.as_str().to_string(),
                    mode: store_mode.as_str().to_string(),
                    root_registered: true,
                    source_linked: false,
                    skeleton_initialized: false,
                });
        }

        Ok(EditorDocSummary {
            id: EditorDocId::new(created.1.id.as_str()),
            title: created.1.title,
            mode: to_editor_mode(created.1.mode),
            updated_at_ms: created
                .1
                .updated_date_ms
                .unwrap_or(created.1.create_date_ms),
        })
    }

    fn seed_created_doc(
        &mut self,
        id: &EditorDocId,
        update_v1: Vec<u8>,
    ) -> Result<(), DirectoryError> {
        let doc_id = DocId::new(id.as_str()).map_err(|e| DirectoryError::Other(e.to_string()))?;
        let exists = self
            .lock_directory()
            .get_doc(&doc_id)
            .map_err(|e| DirectoryError::Other(e.to_string()))?
            .is_some();
        if !exists {
            return Err(DirectoryError::NotFound(id.clone()));
        }
        self.load_doc_update_v1(id, &update_v1, 1)?;
        self.lock_directory()
            .enqueue_pending_update(PendingDocUpdate {
                doc_id: id.as_str().to_string(),
                update: update_v1,
            });
        Ok(())
    }

    fn has_create_intent(&self, intent_id: &str) -> bool {
        self.ledger.intents.contains_key(intent_id)
    }

    fn is_create_intent_linked(&self, intent_id: &str) -> bool {
        self.ledger
            .intents
            .get(intent_id)
            .is_some_and(|rec| rec.source_linked)
    }

    fn mark_create_intent_linked(&mut self, intent_id: &str) {
        if let Some(rec) = self.ledger.intents.get_mut(intent_id) {
            rec.source_linked = true;
        }
    }

    fn mark_doc_root_registered(&mut self, id: &EditorDocId) {
        for rec in self.ledger.intents.values_mut() {
            if rec.doc_id == id.as_str() {
                rec.root_registered = true;
            }
        }
    }

    fn has_doc(&self, id: &EditorDocId) -> bool {
        let Ok(doc_id) = DocId::new(id.as_str()) else {
            return false;
        };
        self.lock_directory()
            .get_doc(&doc_id)
            .ok()
            .flatten()
            .is_some_and(|e| !e.trashed)
    }

    fn doc_presence(&self, id: &EditorDocId) -> blocksuite_editor::directory::DocPresence {
        let Ok(doc_id) = DocId::new(id.as_str()) else {
            return blocksuite_editor::directory::DocPresence::Unknown;
        };
        match self.lock_directory().get_doc(&doc_id) {
            Ok(Some(entry)) if !entry.trashed => blocksuite_editor::directory::DocPresence::Live,
            Ok(Some(_)) | Ok(None) => blocksuite_editor::directory::DocPresence::Deleted,
            Err(_) => blocksuite_editor::directory::DocPresence::Unknown,
        }
    }

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        let doc_id = DocId::new(id.as_str()).ok()?;
        let entry = self.lock_directory().get_doc(&doc_id).ok().flatten()?;
        let updated_at_ms = entry.updated_date_ms.unwrap_or(entry.create_date_ms);
        let (revision, snippet) = if entry.trashed {
            (1, String::new())
        } else {
            self.resolve_cached_preview(id.as_str())
                .unwrap_or((1, String::new()))
        };
        Some(EditorDocPreview {
            title: entry.title,
            snippet,
            updated_at_ms,
            revision,
        })
    }

    fn doc_snapshot(&self, id: &EditorDocId) -> Option<Arc<PageSnapshot>> {
        let doc_id = DocId::new(id.as_str()).ok()?;
        let exists = self
            .lock_directory()
            .get_doc(&doc_id)
            .ok()
            .flatten()
            .is_some_and(|e| !e.trashed);
        if !exists {
            return None;
        }
        self.resolve_cached_snapshot(id.as_str())
    }
}

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::WorkspaceDb;

    use super::*;

    fn new_store_backed_directory() -> StoreBackedDocDirectory {
        let mut db = WorkspaceDb::new("ws-s2", "u1", 1);
        db.initialize_meta().unwrap();
        let _ = db.drain_pending_updates();
        StoreBackedDocDirectory::new(WorkspaceDirectory::new(db), 1_000)
    }

    #[test]
    fn enforces_in_session_intent_idempotency_and_anti_resurrection_after_delete() {
        let mut dir = new_store_backed_directory();

        let created = dir
            .create_linked_doc("Architecture", EditorDocMode::Edgeless, Some("intent-1"))
            .unwrap();
        assert_eq!(created.mode, EditorDocMode::Edgeless);
        assert!(dir.ledger().intents["intent-1"].root_registered);
        assert!(!dir.ledger().intents["intent-1"].skeleton_initialized);
        assert_eq!(dir.unfinished_intents().len(), 1);

        let replayed = dir
            .create_linked_doc("Architecture", EditorDocMode::Edgeless, Some("intent-1"))
            .unwrap();
        assert_eq!(replayed.id, created.id);
        assert!(dir.confirm_child_skeleton_and_retire("intent-1"));
        assert!(dir.unfinished_intents().is_empty());

        let full = dir.lock_directory().db().root().encode_update_v1().unwrap();
        let mut peer = y_octo::DocOptions::from_identity(9, "ws-s2".to_string()).build();
        peer.apply_update_from_binary_v1(&full).unwrap();
        let sv = peer.get_state_vector();
        let meta = peer.get_or_create_map("meta").unwrap();
        let Some(y_octo::Value::Array(mut pages)) = meta.get("pages") else {
            panic!("meta.pages missing");
        };
        pages.remove(0, 1).unwrap();
        let diff = peer.encode_state_as_update_v1(&sv).unwrap();
        dir.lock_directory()
            .db_mut()
            .apply_remote_root_update(&diff)
            .unwrap();

        let err = dir
            .create_linked_doc("Architecture", EditorDocMode::Edgeless, Some("intent-1"))
            .expect_err("deleted doc must not revive on intent replay");
        assert_eq!(err, DirectoryError::NotFound(created.id));
    }

    #[test]
    fn ephemeral_none_intents_across_independent_instances_produce_distinct_ids() {
        let mut db = WorkspaceDb::new("ws-eph", "u1", 1);
        db.initialize_meta().unwrap();
        let shared = Arc::new(Mutex::new(WorkspaceDirectory::new(db)));

        let mut inst_a = StoreBackedDocDirectory::from_shared(Arc::clone(&shared), 100);
        let mut inst_b = StoreBackedDocDirectory::from_shared(Arc::clone(&shared), 200);

        let a = inst_a
            .create_linked_doc("First", EditorDocMode::Page, None)
            .unwrap();
        let b = inst_b
            .create_linked_doc("Second", EditorDocMode::Page, None)
            .unwrap();
        assert_ne!(a.id, b.id);

        // Explicit intent stays idempotent on the same instance.
        let exp1 = inst_a
            .create_linked_doc("Explicit", EditorDocMode::Page, Some("intent-x"))
            .unwrap();
        let exp2 = inst_a
            .create_linked_doc("Explicit", EditorDocMode::Page, Some("intent-x"))
            .unwrap();
        assert_eq!(exp1.id, exp2.id);
    }

    #[test]
    fn offline_replicas_from_same_snapshot_generate_distinct_ids_and_merge_cleanly() {
        let mut base = WorkspaceDb::new("ws-offline", "u1", 1);
        base.initialize_meta().unwrap();
        let root_snap = base.root().encode_update_v1().unwrap();

        let db_a =
            WorkspaceDb::from_root_update_v1("ws-offline", "u1", 10, &root_snap, &[]).unwrap();
        let db_b =
            WorkspaceDb::from_root_update_v1("ws-offline", "u2", 20, &root_snap, &[]).unwrap();
        let mut replica_a = StoreBackedDocDirectory::new(WorkspaceDirectory::new(db_a), 100);
        let mut replica_b = StoreBackedDocDirectory::new(WorkspaceDirectory::new(db_b), 100);

        let page_a = replica_a
            .create_linked_doc("Offline A", EditorDocMode::Page, None)
            .unwrap();
        let page_b = replica_b
            .create_linked_doc("Offline B", EditorDocMode::Page, None)
            .unwrap();
        assert_ne!(page_a.id, page_b.id);

        for upd in replica_a
            .drain_pending_updates()
            .into_iter()
            .chain(replica_b.drain_pending_updates())
        {
            if upd.doc_id == "ws-offline" {
                base.apply_remote_root_update(&upd.update).unwrap();
            }
        }
        let merged = WorkspaceDirectory::new(base);
        assert!(
            merged
                .get_doc(&DocId::new(page_a.id.as_str()).unwrap())
                .unwrap()
                .is_some()
        );
        assert!(
            merged
                .get_doc(&DocId::new(page_b.id.as_str()).unwrap())
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn doc_preview_and_snapshot_resolve_store_backed_linked_and_synced_cards() {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

        let mut dir = new_store_backed_directory();
        let created = dir
            .create_linked_doc("Mobile Spec", EditorDocMode::Page, Some("spec-1"))
            .unwrap();

        // Before child page bytes arrive, preview resolves title + timestamp while snapshot is None.
        let initial_preview = dir.doc_preview(&created.id).expect("store preview");
        assert_eq!(initial_preview.title, "Mobile Spec");
        assert_eq!(initial_preview.snippet, "");
        assert_eq!(initial_preview.updated_at_ms, 1_000);
        assert!(dir.doc_snapshot(&created.id).is_none());

        // Populate child page CRDT update and verify both snippet and snapshot resolve cleanly.
        let mut child = PageDocSession::new(created.id.as_str(), 7).unwrap();
        child
            .add_block(
                "r",
                BlockSpec::Page {
                    title: "Mobile Spec".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        child
            .add_block("n", BlockSpec::Note { xywh: None }, Some("r"), None, 2)
            .unwrap();
        child
            .add_block(
                "p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Synced content from StoreBackedDocDirectory.".into(),
                },
                Some("n"),
                None,
                3,
            )
            .unwrap();
        let update_bytes = child.encode_update_v1().unwrap();
        dir.load_doc_update_v1(&created.id, &update_bytes, 4)
            .unwrap();

        let full_preview = dir.doc_preview(&created.id).expect("rich preview");
        assert_eq!(full_preview.title, "Mobile Spec");
        assert_eq!(
            full_preview.snippet,
            "Synced content from StoreBackedDocDirectory."
        );
        assert_eq!(full_preview.revision, 4);
        let snap = dir.doc_snapshot(&created.id).expect("synced snapshot");
        assert!(snap.block("p1").is_some());

        // Trashing the document hides its snapshot and marks it Deleted, while retaining title
        // metadata (empty snippet) so deleted/trashed synced-doc cards preserve the doc title.
        let store_doc_id = DocId::new(created.id.as_str()).unwrap();
        dir.lock_directory()
            .trash_doc(&store_doc_id, 2_000)
            .unwrap();
        assert!(!dir.has_doc(&created.id));
        assert_eq!(
            dir.doc_presence(&created.id),
            blocksuite_editor::directory::DocPresence::Deleted
        );
        let trashed_preview = dir
            .doc_preview(&created.id)
            .expect("trashed title metadata");
        assert_eq!(trashed_preview.title, "Mobile Spec");
        assert!(trashed_preview.snippet.is_empty());
        assert!(dir.doc_snapshot(&created.id).is_none());
    }

    #[test]
    fn seeded_created_doc_resolves_its_snapshot_and_queues_its_content() {
        use blocksuite_playground_doc::schema::BlockSpec;

        let mut dir = new_store_backed_directory();
        let created = dir
            .create_linked_doc("Moved", EditorDocMode::Page, Some("seed-1"))
            .unwrap();
        let _ = dir.drain_pending_updates();
        let mut child = PageDocSession::new(created.id.as_str(), 9).unwrap();
        child
            .add_block(
                "seed-root",
                BlockSpec::Page {
                    title: "Moved".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        let update = child.encode_update_v1().unwrap();

        let missing = EditorDocId::new("absent");
        assert_eq!(
            dir.seed_created_doc(&missing, update.clone()),
            Err(DirectoryError::NotFound(missing))
        );
        dir.seed_created_doc(&created.id, update.clone()).unwrap();
        let snap = dir.doc_snapshot(&created.id).expect("seeded snapshot");
        assert!(snap.block("seed-root").is_some());
        let queued = dir.drain_pending_updates();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].doc_id, created.id.as_str());
        assert_eq!(queued[0].update, update);
        assert!(dir.drain_pending_updates().is_empty());
    }

    #[test]
    fn store_backed_query_linked_docs_matches_full_sort_across_1000_docs_and_boundaries() {
        use affine_store::directory::DocQuery;
        use blocksuite_editor::{
            DocQueryCancelToken, MatchedDocSummary, match_exact_substring_utf16,
        };

        let mut db = WorkspaceDb::new("ws-1k-parity", "u1", 1);
        db.initialize_meta().unwrap();
        let mut ws_dir = WorkspaceDirectory::new(db);
        for i in 0..1_000usize {
            let doc_id = DocId::new(format!("doc-{i:04}")).unwrap();
            let title = if i % 5 == 0 {
                match i % 20 {
                    0 => "Roadmap".to_string(),
                    5 => format!("🚀 Mobile Roadmap {i:04}"),
                    10 => "Roadmap Tie".to_string(),
                    _ => format!("2026 Engineering Roadmap & Milestones {i:04}"),
                }
            } else {
                format!("Design Spec {i:04}")
            };
            let mode = if i % 7 == 0 {
                DocMode::Edgeless
            } else {
                DocMode::Page
            };
            let now_ms = 1_700_000_000_000i64 + ((i / 10) as i64) * 1_000;
            ws_dir
                .create_doc(CreateDocRequest {
                    id: CreateDocId::explicit(doc_id.clone()),
                    title,
                    mode,
                    now_ms,
                })
                .unwrap();
            if i % 25 == 24 {
                ws_dir.trash_doc(&doc_id, now_ms + 500).unwrap();
            }
        }
        let _ = ws_dir.drain_pending_updates();
        let dir = StoreBackedDocDirectory::new(ws_dir, 1_700_001_000_000);

        // Reference full-sort implementation reading directly from `WorkspaceDirectory::query_docs`.
        let reference = |req: &DocQueryRequest| -> DocQueryPage {
            let offset = req
                .cursor
                .as_deref()
                .map(|raw| raw.parse::<usize>().expect("valid offset"))
                .unwrap_or(0);
            let store_page = dir
                .lock_directory()
                .query_docs(
                    &DocQuery {
                        include_trashed: false,
                        ..DocQuery::default()
                    },
                    None,
                )
                .unwrap();
            let mut matches: Vec<MatchedDocSummary> = store_page
                .entries
                .into_iter()
                .filter_map(|entry| {
                    let (score, title_highlights) =
                        match_exact_substring_utf16(&entry.title, &req.query)?;
                    Some(MatchedDocSummary {
                        doc: EditorDocSummary {
                            id: EditorDocId::new(entry.id.as_str()),
                            title: entry.title,
                            mode: to_editor_mode(entry.mode),
                            updated_at_ms: entry.updated_date_ms.unwrap_or(entry.create_date_ms),
                        },
                        score,
                        title_highlights,
                    })
                })
                .collect();
            matches.sort_by(|a, b| {
                a.score
                    .total_cmp(&b.score)
                    .then_with(|| b.doc.updated_at_ms.cmp(&a.doc.updated_at_ms))
                    .then_with(|| a.doc.id.cmp(&b.doc.id))
            });
            let limit = req.limit.max(1);
            let start = offset.min(matches.len());
            let end = start.saturating_add(limit).min(matches.len());
            let next_cursor = (end < matches.len()).then(|| end.to_string());
            DocQueryPage {
                items: matches[start..end].to_vec(),
                next_cursor,
                cancelled: false,
            }
        };

        let cases: &[(&str, Option<&str>, usize)] = &[
            ("", None, 20),
            ("", Some("40"), 20),
            ("", Some("940"), 20),       // end == total (960)
            ("", Some("960"), 20),       // offset == total
            ("", Some("2000"), 20),      // offset > total
            ("", None, 0),               // limit == 0 clamps to 1
            ("", Some("0"), usize::MAX), // saturating_add guard
            ("roadmap", None, 20),
            ("roadmap", Some("80"), 20),
            ("roadmap", Some("180"), 20), // end == total (200)
            ("roadmap", Some("200"), 20), // offset == total
            ("🚀", None, 10),
            ("zzz-no-match", None, 20),
        ];

        for &(query, cursor, limit) in cases {
            let req = DocQueryRequest::new(query, limit).with_cursor(cursor.map(str::to_string));
            let expected = reference(&req);
            let actual = dir.query_linked_docs(&req).expect("query_linked_docs");
            assert_eq!(
                actual, expected,
                "store parity mismatch for query={query:?} cursor={cursor:?} limit={limit}"
            );
        }

        // `usize::MAX` offset must not overflow.
        let max_offset = usize::MAX.to_string();
        let overflow_page = dir
            .query_linked_docs(&DocQueryRequest::new("roadmap", 20).with_cursor(Some(max_offset)))
            .expect("usize::MAX offset");
        assert!(overflow_page.items.is_empty());
        assert_eq!(overflow_page.next_cursor, None);
        assert!(!overflow_page.cancelled);

        // Invalid cursor and pre-cancelled token.
        assert_eq!(
            dir.query_linked_docs(
                &DocQueryRequest::new("roadmap", 20).with_cursor(Some("bad".into()))
            ),
            Err(DirectoryError::InvalidCursor("bad".into()))
        );
        let cancel = DocQueryCancelToken::new();
        cancel.cancel();
        let cancelled = dir
            .query_linked_docs(&DocQueryRequest::new("roadmap", 20).with_cancel(cancel))
            .expect("cancelled");
        assert!(cancelled.cancelled);
        assert!(cancelled.items.is_empty());
        assert_eq!(cancelled.next_cursor, None);
    }

    fn make_page_session(doc_id: &str, client_id: u64, title: &str, body: &str) -> PageDocSession {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

        let mut page = PageDocSession::new(doc_id, client_id).unwrap();
        page.add_block(
            "r",
            BlockSpec::Page {
                title: title.into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n", BlockSpec::Note { xywh: None }, Some("r"), None, 2)
            .unwrap();
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: body.into(),
            },
            Some("n"),
            None,
            3,
        )
        .unwrap();
        page
    }

    #[test]
    fn upsert_preserves_synced_root_title_handles_orphans_and_invalidates_on_root_changes() {
        let mut dir = new_store_backed_directory();
        let created = dir
            .create_linked_doc("Initial", EditorDocMode::Page, Some("title-sync-1"))
            .unwrap();
        let doc_id = created.id.as_str();

        // Pre-upsert sync populates synced_root_title while leaving snapshot absent.
        assert!(
            dir.sync_page_meta_if_present(doc_id, Some("Initial"), None)
                .unwrap()
                .is_none()
        );
        let root_rev = dir.lock_directory().db().root().revision();
        {
            let cache = dir.lock_page_cache();
            let entry = cache.get(doc_id).expect("cached entry");
            assert!(entry.snapshot.is_none());
            assert_eq!(
                entry.synced_root_title,
                Some((root_rev, "Initial".to_string()))
            );
        }
        assert!(dir.doc_snapshot(&created.id).is_none());
        assert_eq!(dir.doc_preview(&created.id).unwrap().snippet, "");

        // Upserting a snapshot preserves synced_root_title instead of wiping it.
        let page = make_page_session(doc_id, 2, "Initial", "Body text");
        let snap = page.read_page_snapshot_arc().unwrap();
        dir.upsert_doc_snapshot(&created.id, Arc::clone(&snap), 10);
        {
            let cache = dir.lock_page_cache();
            let entry = cache.get(doc_id).expect("cached entry");
            assert!(entry.snippet.is_none());
            assert_eq!(
                entry.synced_root_title,
                Some((root_rev, "Initial".to_string()))
            );
        }

        // Fast-path proof: a matching (root_rev, title) skips root decoding and rename.
        {
            let mut cache = dir.lock_page_cache();
            cache.get_mut(doc_id).unwrap().synced_root_title =
                Some((root_rev, "SyntheticHit".to_string()));
        }
        assert!(
            dir.sync_page_meta_if_present(doc_id, Some("SyntheticHit"), None)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            dir.lock_directory()
                .db()
                .root()
                .get_page(doc_id)
                .unwrap()
                .unwrap()
                .title,
            "Initial"
        );

        // Orphan open doc not in meta.pages never throws DocNotFound and never caches title.
        assert!(
            dir.sync_page_meta_if_present("orphan-page", Some("Orphan"), None)
                .unwrap()
                .is_none()
        );
        assert!(
            dir.lock_page_cache()
                .get("orphan-page")
                .and_then(|e| e.synced_root_title.as_ref())
                .is_none()
        );

        // Trashing increments root revision and invalidates the cached title.
        let store_id = DocId::new(doc_id).unwrap();
        dir.lock_directory().trash_doc(&store_id, 2_000).unwrap();
        assert!(
            dir.sync_page_meta_if_present(doc_id, Some("Trashed Title"), None)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            dir.lock_directory()
                .db()
                .root()
                .get_page(doc_id)
                .unwrap()
                .unwrap()
                .title,
            "Trashed Title"
        );
        let trashed_rev = dir.lock_directory().db().root().revision();
        assert_eq!(
            dir.lock_page_cache().get(doc_id).unwrap().synced_root_title,
            Some((trashed_rev, "Trashed Title".to_string()))
        );

        // Remote root update increments root revision and invalidates the cached title.
        let root_full = dir.lock_directory().db().root().encode_update_v1().unwrap();
        let mut peer_db =
            WorkspaceDb::from_root_update_v1("ws-s2", "u2", 99, &root_full, &[]).unwrap();
        let remote_rename = peer_db
            .rename_page(doc_id, "Remote Title")
            .unwrap()
            .expect("remote rename");
        dir.lock_directory()
            .db_mut()
            .apply_remote_root_update(&remote_rename)
            .unwrap();
        assert!(
            dir.sync_page_meta_if_present(doc_id, Some("Trashed Title"), None)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            dir.lock_directory()
                .db()
                .root()
                .get_page(doc_id)
                .unwrap()
                .unwrap()
                .title,
            "Trashed Title"
        );

        // Deleting the page from meta.pages invalidates cache and returns Ok(None).
        dir.lock_directory().db_mut().delete_page(doc_id).unwrap();
        assert!(
            dir.sync_page_meta_if_present(doc_id, Some("After Delete"), None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn lazy_snippet_skips_doc_snapshot_and_rejects_stale_backfill() {
        let mut dir = new_store_backed_directory();
        let created = dir
            .create_linked_doc("Lazy Spec", EditorDocMode::Page, Some("lazy-1"))
            .unwrap();
        let doc_id = created.id.as_str();

        let page_v1 = make_page_session(doc_id, 3, "Lazy Spec", "First revision snippet");
        let snap_v1 = page_v1.read_page_snapshot_arc().unwrap();
        dir.upsert_doc_snapshot(&created.id, Arc::clone(&snap_v1), 1);

        // doc_snapshot shares the Arc directly and never triggers snippet extraction.
        let fetched = dir.doc_snapshot(&created.id).expect("cached snapshot");
        assert!(Arc::ptr_eq(&fetched, &snap_v1));
        assert!(dir.lock_page_cache().get(doc_id).unwrap().snippet.is_none());

        // Simulate a concurrent revision landing before v1 snippet finishes computing.
        let page_v2 = make_page_session(doc_id, 4, "Lazy Spec", "Second revision snippet");
        let snap_v2 = page_v2.read_page_snapshot_arc().unwrap();
        dir.upsert_doc_snapshot(&created.id, Arc::clone(&snap_v2), 2);
        dir.store_snippet(doc_id, 1, &snap_v1, "First revision snippet".into());
        assert!(dir.lock_page_cache().get(doc_id).unwrap().snippet.is_none());

        // Same revision with a replaced Arc also refuses stale snippet backfill.
        let page_v2_alt = make_page_session(doc_id, 5, "Lazy Spec", "Alternate v2 snippet");
        let snap_v2_alt = page_v2_alt.read_page_snapshot_arc().unwrap();
        dir.upsert_doc_snapshot(&created.id, Arc::clone(&snap_v2_alt), 2);
        dir.store_snippet(doc_id, 2, &snap_v2, "Second revision snippet".into());
        assert!(dir.lock_page_cache().get(doc_id).unwrap().snippet.is_none());

        // First doc_preview computes and caches the latest snippet; second call reads cache.
        let preview = dir.doc_preview(&created.id).expect("lazy preview");
        assert_eq!(preview.revision, 2);
        assert_eq!(preview.snippet, "Alternate v2 snippet");
        assert_eq!(
            dir.lock_page_cache()
                .get(doc_id)
                .unwrap()
                .snippet
                .as_deref(),
            Some("Alternate v2 snippet")
        );
        let preview_again = dir.doc_preview(&created.id).expect("cached preview");
        assert_eq!(preview_again, preview);

        // Pre-populated synced_root_title placeholder (snapshot: None) still triggers doc_loader.
        let created2 = dir
            .create_linked_doc("Loader Doc", EditorDocMode::Page, Some("lazy-loader"))
            .unwrap();
        let loader_bytes = make_page_session(created2.id.as_str(), 6, "Loader Doc", "Loaded body")
            .encode_update_v1()
            .unwrap();
        let dir_with_loader = StoreBackedDocDirectory::from_shared(dir.shared_directory(), 1_000)
            .with_doc_loader(move |_| Some((0, loader_bytes.clone())));
        assert!(
            dir_with_loader
                .sync_page_meta_if_present(created2.id.as_str(), Some("Loader Doc"), None)
                .unwrap()
                .is_none()
        );
        let loaded_snap = dir_with_loader
            .doc_snapshot(&created2.id)
            .expect("loader snapshot");
        assert!(loaded_snap.block("p1").is_some());
        assert!(
            dir_with_loader
                .lock_page_cache()
                .get(created2.id.as_str())
                .unwrap()
                .snippet
                .is_none()
        );
        assert!(
            dir_with_loader
                .lock_page_cache()
                .get(created2.id.as_str())
                .unwrap()
                .synced_root_title
                .is_some()
        );
        assert_eq!(
            dir_with_loader.doc_preview(&created2.id).unwrap().snippet,
            "Loaded body"
        );
    }

    #[test]
    fn session_hot_paths_share_snapshot_arcs_and_skip_unopened_cache() {
        use crate::{HostKind, session::WorkspaceSession};

        let mut db = WorkspaceDb::new("ws-arc", "u-1", 1);
        db.initialize_meta().unwrap();
        let mut session =
            WorkspaceSession::from_local_workspace_db(db, 1, HostKind::Native, 1_000).unwrap();
        let (doc, _) = session
            .create_document("Arc Doc", EditorDocMode::Page, Some("arc-1"), 1_010)
            .unwrap();
        let doc_id = doc.id.as_str().to_string();

        // create_document shares PageDocSession's cached Arc with StoreBackedDocDirectory.
        let create_dir_snap = session.directory().doc_snapshot(&doc.id).unwrap();
        let create_page_snap = session
            .open_document(&doc_id)
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        assert!(Arc::ptr_eq(&create_dir_snap, &create_page_snap));
        assert!(
            session
                .directory()
                .lock_page_cache()
                .get(&doc_id)
                .unwrap()
                .snippet
                .is_none()
        );

        // merge_local_doc_update shares Arc, preserves synced_root_title, and skips snippet.
        let base = session.doc_update_v1(&doc_id).unwrap();
        let mut peer = PageDocSession::new(&doc_id, 2).unwrap();
        peer.apply_remote_update_v1(&base).unwrap();
        let edit1 = peer
            .insert_text("p-1", "prop:text", 0, "hello ", 2_000)
            .unwrap()
            .unwrap()
            .update;
        let edit2 = peer
            .insert_text("p-1", "prop:text", 6, "world", 2_001)
            .unwrap()
            .unwrap()
            .update;
        assert!(
            session
                .merge_local_doc_update(&doc_id, &edit1, 2_000)
                .unwrap()
        );
        let root_rev = session.directory().lock_directory().db().root().revision();
        assert_eq!(
            session
                .directory()
                .lock_page_cache()
                .get(&doc_id)
                .unwrap()
                .synced_root_title,
            Some((root_rev, "Arc Doc".to_string()))
        );
        assert!(
            session
                .merge_local_doc_update(&doc_id, &edit2, 2_001)
                .unwrap()
        );
        let merge_dir_snap = session.directory().doc_snapshot(&doc.id).unwrap();
        let merge_page_snap = session
            .open_document(&doc_id)
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        assert!(Arc::ptr_eq(&merge_dir_snap, &merge_page_snap));
        assert_eq!(
            session
                .directory()
                .lock_page_cache()
                .get(&doc_id)
                .unwrap()
                .synced_root_title,
            Some((root_rev, "Arc Doc".to_string()))
        );
        assert!(
            session
                .directory()
                .lock_page_cache()
                .get(&doc_id)
                .unwrap()
                .snippet
                .is_none()
        );

        // apply_remote_update_bytes and rename_document also share Arc without cloning.
        let remote_edit = peer
            .insert_text("p-1", "prop:text", 11, "!", 2_002)
            .unwrap()
            .unwrap()
            .update;
        assert!(
            session
                .apply_remote_update_bytes(&doc_id, &remote_edit, 2_002)
                .unwrap()
        );
        let remote_dir_snap = session.directory().doc_snapshot(&doc.id).unwrap();
        let remote_page_snap = session
            .open_document(&doc_id)
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        assert!(Arc::ptr_eq(&remote_dir_snap, &remote_page_snap));

        assert!(
            session
                .rename_document(&doc_id, "Renamed Arc", 2_003)
                .unwrap()
        );
        let rename_dir_snap = session.directory().doc_snapshot(&doc.id).unwrap();
        let rename_page_snap = session
            .open_document(&doc_id)
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        assert!(Arc::ptr_eq(&rename_dir_snap, &rename_page_snap));

        // Orphan open doc merged locally does not fail with DocNotFound.
        let orphan_page = make_page_session("orphan-open", 10, "Orphan Title", "Hi");
        let orphan_base = orphan_page.encode_update_v1().unwrap();
        session.register_loaded_doc("orphan-open", orphan_page);
        let mut orphan_peer = PageDocSession::new("orphan-open", 11).unwrap();
        orphan_peer.apply_remote_update_v1(&orphan_base).unwrap();
        let orphan_edit = orphan_peer
            .insert_text("p1", "prop:text", 2, "!", 2_004)
            .unwrap()
            .unwrap()
            .update;
        assert!(
            session
                .merge_local_doc_update("orphan-open", &orphan_edit, 2_004)
                .unwrap()
        );
        assert!(
            session
                .directory()
                .lock_page_cache()
                .get("orphan-open")
                .unwrap()
                .synced_root_title
                .is_none()
        );

        // Unopened unpushed docs never enter page_cache.
        #[cfg(not(target_family = "wasm"))]
        {
            let mut unopened = PageDocSession::new("unopened-doc", 12).unwrap();
            unopened.apply_remote_update_v1(&base).unwrap();
            session.register_unopened_unpushed_doc("unopened-doc".to_string(), unopened);
            assert!(
                session
                    .merge_local_doc_update("unopened-doc", &edit1, 2_005)
                    .unwrap()
            );
            assert!(
                !session
                    .directory()
                    .lock_page_cache()
                    .contains_key("unopened-doc")
            );
        }

        assert!(session.directory().has_doc(&doc.id));
        assert_eq!(
            session.directory().doc_presence(&doc.id),
            blocksuite_editor::directory::DocPresence::Live
        );
        let missing_id = EditorDocId::new("missing-doc-id");
        assert!(!session.directory().has_doc(&missing_id));
        assert_eq!(
            session.directory().doc_presence(&missing_id),
            blocksuite_editor::directory::DocPresence::Deleted
        );
        assert!(
            session.directory().doc_preview(&missing_id).is_none(),
            "hard-deleted unknown ID must have no preview"
        );
        assert_eq!(
            session.directory().doc_presence(&EditorDocId::new("")),
            blocksuite_editor::directory::DocPresence::Unknown
        );
        session.trash_document(&doc_id, 2_006).unwrap();
        assert!(!session.directory().has_doc(&doc.id));
        assert_eq!(
            session.directory().doc_presence(&doc.id),
            blocksuite_editor::directory::DocPresence::Deleted
        );
        assert_eq!(
            session
                .directory()
                .doc_preview(&doc.id)
                .map(|preview| preview.title),
            Some("Renamed Arc".to_string()),
            "trashed document must keep title metadata in doc_preview"
        );
        assert!(
            session.directory().doc_snapshot(&doc.id).is_none(),
            "trashed document must hide doc_snapshot"
        );
        session.restore_document(&doc_id, 2_007).unwrap();
        assert!(session.directory().has_doc(&doc.id));
        assert_eq!(
            session.directory().doc_presence(&doc.id),
            blocksuite_editor::directory::DocPresence::Live
        );
    }
}

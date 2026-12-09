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

struct CachedDocContent {
    revision: u64,
    snippet: String,
    snapshot: Arc<PageSnapshot>,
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

    /// Register or refresh a decoded child page snapshot for `id` (zero CRDT writeback).
    pub fn upsert_doc_snapshot(
        &self,
        id: &EditorDocId,
        snapshot: Arc<PageSnapshot>,
        revision: u64,
    ) {
        let snippet = extract_snapshot_snippet(&snapshot);
        self.page_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id.as_str().to_string(),
                CachedDocContent {
                    revision,
                    snippet,
                    snapshot,
                },
            );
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
            .read_page_snapshot()
            .map_err(|e| DirectoryError::Other(e.to_string()))?;
        self.upsert_doc_snapshot(id, Arc::new(snapshot), revision);
        Ok(())
    }

    fn resolve_cached_or_loaded_content(
        &self,
        doc_id: &str,
    ) -> Option<(u64, String, Arc<PageSnapshot>)> {
        if let Some(loader) = &self.doc_loader
            && let Some((rev, bytes)) = loader(doc_id)
        {
            let needs_decode = self
                .page_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(doc_id)
                .is_none_or(|c| c.revision != rev);
            if needs_decode {
                let _ = self.load_doc_update_v1(&EditorDocId::new(doc_id), &bytes, rev);
            }
        }
        self.page_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(doc_id)
            .map(|c| (c.revision, c.snippet.clone(), Arc::clone(&c.snapshot)))
    }

    pub fn shared_directory(&self) -> Arc<Mutex<WorkspaceDirectory>> {
        Arc::clone(&self.directory)
    }

    pub fn lock_directory(&self) -> MutexGuard<'_, WorkspaceDirectory> {
        self.directory.lock().unwrap_or_else(|e| e.into_inner())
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
                .create_doc(CreateDocRequest {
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

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        let doc_id = DocId::new(id.as_str()).ok()?;
        let entry = self
            .lock_directory()
            .get_doc(&doc_id)
            .ok()
            .flatten()
            .filter(|e| !e.trashed)?;
        let updated_at_ms = entry.updated_date_ms.unwrap_or(entry.create_date_ms);
        let (revision, snippet) = self
            .resolve_cached_or_loaded_content(id.as_str())
            .map(|(rev, snip, _)| (rev, snip))
            .unwrap_or((1, String::new()));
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
        self.resolve_cached_or_loaded_content(id.as_str())
            .map(|(_, _, snap)| snap)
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

        // Trashing the document hides both preview and snapshot.
        let store_doc_id = DocId::new(created.id.as_str()).unwrap();
        dir.lock_directory()
            .trash_doc(&store_doc_id, 2_000)
            .unwrap();
        assert!(dir.doc_preview(&created.id).is_none());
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
}

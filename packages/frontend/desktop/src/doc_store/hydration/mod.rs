//! Hydration of stored workspaces and updates to live document replicas.

mod merge;

pub(crate) use merge::DocEditImpact;
mod text_projection;

use std::collections::BTreeMap;

use affine_client::{HostKind, WorkspaceSession};
use affine_store::workspace_db::{
    LOCAL_USER_ID, PendingDocUpdate, USERDATA_TABLE_NAMES, UserdataTableName,
    WORKSPACE_DB_TABLE_NAMES, WorkspaceDb, WorkspaceDbTableName,
};
use anyhow::{Context as _, Result, anyhow};
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    session::PageDocSession,
    try_random_client_id,
};

use crate::StoredDocs;

pub(super) use super::{
    DesktopDocStore, DocHydrationState, DocMap, EMPTY_SNAPSHOT, LiveDocEntry, WorkspaceKind,
    load::{
        self, LoadedWorkspaceMetadata, has_deferred_session_doc, hydrated_doc_entry,
        load_workspace_metadata, record_deferred_session_docs, take_deferred_session_doc_revision,
        unhydrated_doc_entry,
    },
    mutations::{self, adopt_client_if_required, sync_entry_links},
    populate_note_and_surface_ids,
};

/// The documents of one workspace, merged: the root, the `db$*` tables, and the pages.
struct MergedWorkspace {
    root: Vec<u8>,
    tables: Vec<(WorkspaceDbTableName, Vec<u8>)>,
    userdata: Vec<(UserdataTableName, String, Vec<u8>)>,
    pages: BTreeMap<String, Vec<u8>>,
}

impl MergedWorkspace {
    fn decode(
        space_id: &str,
        stored: &StoredDocs,
        merge_frames: impl Fn(&[Vec<u8>]) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let mut merged = BTreeMap::new();
        for (doc_id, frames) in stored {
            let bytes = merge_frames(frames)
                .with_context(|| format!("failed to merge stored updates of `{doc_id}`"))?;
            merged.insert(doc_id.clone(), bytes);
        }
        let root = merged
            .remove(space_id)
            .ok_or_else(|| anyhow!("stored workspace has no root document `{space_id}`"))?;
        let tables = WORKSPACE_DB_TABLE_NAMES
            .iter()
            .copied()
            .filter_map(|table| merged.remove(&table.local_doc_id()).map(|b| (table, b)))
            .collect();
        // User tables of this shell come first, then those of a `0.27.5` local workspace.
        let mut users = affine_client::collect_btree_map(
            merged.extract_if(.., |id, _| id.starts_with("userdata$")),
        );
        let userdata = if users.is_empty() {
            Vec::new()
        } else {
            USERDATA_TABLE_NAMES
                .iter()
                .copied()
                .filter_map(|table| {
                    if users.is_empty() {
                        return None;
                    }
                    let ids = [LOCAL_USER_ID, "local-user"].map(|u| table.local_doc_id(u));
                    let key = ids
                        .into_iter()
                        .find(|id| users.contains_key(id))
                        .or_else(|| {
                            if table != UserdataTableName::Settings {
                                return None;
                            }
                            let suffix = format!("${}", table.as_str());
                            users.keys().find(|id| id.ends_with(&suffix)).cloned()
                        })?;
                    users.remove(&key).map(|bytes| (table, key, bytes))
                })
                .collect()
        };
        Ok(Self {
            root,
            tables,
            userdata,
            pages: merged,
        })
    }

    fn encode_metadata(db: &WorkspaceDb) -> Result<Self> {
        let root = db.root().encode_update_v1()?;
        let mut tables = Vec::new();
        for &table in WORKSPACE_DB_TABLE_NAMES {
            if let Some(doc) = db.db_table(table) {
                tables.push((table, doc.encode_update_v1()?));
            }
        }
        let mut userdata = Vec::new();
        for &table in USERDATA_TABLE_NAMES {
            if let Some(doc) = db.userdata_table(table) {
                userdata.push((
                    table,
                    table.local_doc_id(LOCAL_USER_ID),
                    doc.encode_update_v1()?,
                ));
            }
        }
        Ok(Self {
            root,
            tables,
            userdata,
            pages: BTreeMap::new(),
        })
    }

    fn workspace_db(&self, space_id: &str, client_id: u64) -> Result<WorkspaceDb> {
        let tables: Vec<_> = self
            .tables
            .iter()
            .map(|(table, bytes)| (*table, bytes.as_slice()))
            .collect();
        let mut db = WorkspaceDb::from_root_update_v1(
            space_id,
            LOCAL_USER_ID,
            client_id,
            &self.root,
            &tables,
        )
        .with_context(|| format!("failed to decode workspace root `{space_id}`"))?;
        for (table, doc_id, bytes) in &self.userdata {
            db.load_userdata_table_from(*table, doc_id, bytes)?;
        }
        Ok(db)
    }

    /// A session that holds the root and metadata tables without duplicating page replicas.
    fn metadata_session(&self, space_id: &str, now_ms: i64) -> Result<WorkspaceSession> {
        let client_id = try_random_client_id()?;
        let db = self.workspace_db(space_id, client_id)?;
        WorkspaceSession::from_local_workspace_db(db, client_id, HostKind::Web, now_ms)
            .map_err(anyhow::Error::from)
    }

    /// A session that holds the root, the tables, and every page.
    fn session_with_pages(&self, space_id: &str, now_ms: i64) -> Result<WorkspaceSession> {
        let mut session = self.metadata_session(space_id, now_ms)?;
        let client_id = session.client_id();
        for (id, bytes) in &self.pages {
            let mut page = PageDocSession::new(id, client_id)?;
            page.apply_remote_update_v1(bytes)?;
            session.register_loaded_doc(id.clone(), page);
        }
        Ok(session)
    }

    /// Every document as one update, for a store that holds nothing of the workspace yet.
    fn updates(self, space_id: &str) -> Vec<PendingDocUpdate> {
        let doc = |doc_id: String, update| PendingDocUpdate { doc_id, update };
        let mut out = vec![doc(space_id.to_owned(), self.root)];
        out.extend(
            self.tables
                .into_iter()
                .map(|(t, b)| doc(t.local_doc_id(), b)),
        );
        out.extend(
            self.userdata
                .into_iter()
                .map(|(_, id, bytes)| doc(id, bytes)),
        );
        out.extend(self.pages.into_iter().map(|(id, b)| doc(id, b)));
        out
    }
}

impl DesktopDocStore {
    /// Use a separate workspace ID sequence in each window.
    pub fn start_local_workspace_ids(&mut self) {
        if let Ok(sequence) = try_random_client_id() {
            self.next_seq = sequence;
        }
    }

    fn encode_workspace(&self) -> Result<MergedWorkspace> {
        let mut merged = MergedWorkspace::encode_metadata(self.directory.db())?;
        for (id, entry) in &self.docs {
            merged.pages.insert(id.clone(), entry.encode_update_v1()?);
        }
        Ok(merged)
    }

    #[cfg(test)]
    pub(crate) fn encode_local_workspace(&self) -> Result<Vec<PendingDocUpdate>> {
        Ok(self
            .encode_workspace()?
            .updates(&self.active_workspace().id))
    }

    /// Load the active workspace of `store` from `stored`, or queue its current content for the
    /// store when `stored` holds none. Returns the session that writes the workspace.
    pub(crate) fn open_local_session(
        &mut self,
        stored: Option<&StoredDocs>,
        now_ms: i64,
        merge: impl Fn(&[Vec<u8>]) -> Result<Vec<u8>>,
    ) -> Result<WorkspaceSession> {
        let space_id = self.active_workspace().id.clone();
        let Some(stored) = stored.filter(|docs| !docs.is_empty()) else {
            let merged = self.encode_workspace()?;
            let mut session = merged.session_with_pages(&space_id, now_ms)?;
            session.enqueue_pending_persist_updates(merged.updates(&space_id));
            let existing_folder_ids: std::collections::BTreeSet<String> = self
                .directory
                .db()
                .db_table(affine_store::workspace_db::WorkspaceDbTableName::Folders)
                .and_then(|table| {
                    table
                        .list_rows::<affine_store::workspace_db::FolderRow>()
                        .ok()
                })
                .into_iter()
                .flatten()
                .map(|row| row.id)
                .collect();
            for row in &self.folder_rows {
                if !existing_folder_ids.contains(&row.id) {
                    session.upsert_folder_row(row, now_ms)?;
                }
            }
            for entry in self.docs.values() {
                if let Some(date) = &entry.meta.journal_date {
                    session.set_doc_journal_date(&entry.meta.id, date.as_str(), now_ms)?;
                }
                if !entry.meta.tags.is_empty() {
                    session.set_document_tags(&entry.meta.id, &entry.meta.tags, now_ms)?;
                }
            }
            return Ok(session);
        };
        let mut merged = MergedWorkspace::decode(&space_id, stored, merge)?;
        let client_id = try_random_client_id()?;
        let LoadedWorkspaceMetadata {
            directory,
            docs: metas,
            folder_rows,
        } = load_workspace_metadata(merged.workspace_db(&space_id, client_id)?)?;
        let mut docs = DocMap::new();
        let mut deferred_docs = BTreeMap::new();
        for (id, meta) in metas {
            let entry = if let Some(bytes) = merged.pages.remove(&id) {
                let entry = hydrated_doc_entry(meta, client_id, &bytes)?;
                deferred_docs.insert(id.clone(), entry.revision);
                entry
            } else {
                unhydrated_doc_entry(meta, client_id)?
            };
            docs.insert(id, entry);
        }
        self.derived.workspace_visit = self.derived.workspace_visit.wrapping_add(1);
        self.directory = directory;
        self.docs = docs;
        self.folder_rows = folder_rows;
        self.reindex_all();
        let session = merged.metadata_session(&space_id, now_ms)?;
        let shared_dir = session.directory().shared_directory();
        record_deferred_session_docs(session.client_id(), &shared_dir, deferred_docs);
        Ok(session)
    }
}

/// The first non-empty paragraph or list text of `snapshot`, cut to 120 characters.
pub(crate) fn snapshot_summary(snapshot: &PageSnapshot) -> String {
    let Some(root) = &snapshot.root else {
        return String::new();
    };
    for node in root.walk() {
        match &node.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                let t = text.plain.trim();
                if !t.is_empty() {
                    return t.chars().take(120).collect();
                }
            }
            _ => {}
        }
    }
    String::new()
}

impl DesktopDocStore {
    /// Whether the active workspace is read-only.
    pub fn is_readonly_sqlite(&self) -> bool {
        self.has_readonly_sqlite_backing()
            || self.frozen_workspace_id.as_deref() == Some(self.active_workspace().id.as_str())
    }

    /// Whether the active workspace can start a move to the cloud.
    pub(crate) fn can_enable_cloud(&self) -> bool {
        self.active_workspace().kind == WorkspaceKind::Local && !self.is_readonly_sqlite()
    }

    pub(crate) fn set_workspace_frozen(&mut self, workspace_id: Option<String>) {
        self.frozen_workspace_id = workspace_id;
    }

    pub(crate) fn has_readonly_sqlite_backing(&self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        {
            self.sqlite_backing.is_some()
        }
        #[cfg(target_family = "wasm")]
        {
            false
        }
    }

    /// Open a real `.affine` / `<spaceId>.db` SQLite workspace in place with lazy hydration.
    #[cfg(not(target_family = "wasm"))]
    pub fn open_sqlite_file(
        path: impl AsRef<std::path::Path>,
    ) -> anyhow::Result<(Self, crate::sqlite_loader::SqliteLoadStats)> {
        crate::sqlite_loader::open_sqlite_workspace(path)
    }

    /// Lazily hydrate one document's CRDT state from its SQLite backing store if not yet loaded.
    ///
    /// Distinguishes confirmed local documents from uncached remote documents: when SQLite has no
    /// row for `doc_id`, marks the entry as [`DocHydrationState::DocumentLoading`] and returns
    /// `Err` so callers never render an unhydrated remote document as an editable blank page.
    pub fn ensure_doc_hydrated(&mut self, doc_id: &str) -> Result<bool, String> {
        let Some(entry) = self.docs.get(doc_id) else {
            return Ok(false);
        };
        if entry.is_hydrated() {
            return Ok(true);
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(backing) = self.sqlite_backing.clone() {
            let bytes = backing
                .load_doc_update(doc_id)
                .map_err(|e| format!("failed to read SQLite doc `{doc_id}`: {e}"))?;
            return self.hydrate_doc(doc_id, bytes);
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(result) = self.open_stored_doc(doc_id) {
            return result;
        }
        let now = self.writer_now();
        if let Some(result) = self.with_session(now, |session| Ok(session.doc_update_v1(doc_id))) {
            let bytes =
                result.map_err(|e| format!("failed to read session doc `{doc_id}`: {e}"))?;
            if bytes.is_some() || self.active_workspace().kind == WorkspaceKind::Cloud {
                return self.hydrate_doc(doc_id, bytes);
            }
        }
        if let Some(entry) = self.docs.get_mut(doc_id) {
            entry
                .ensure_session()
                .map_err(|e| format!("failed to initialize session for `{doc_id}`: {e}"))?;
            entry.hydration = DocHydrationState::Hydrated;
            let (refs_changed, edges) = sync_entry_links(entry);
            let trashed = entry.meta.trashed;
            let rev = entry.revision;
            self.update_link_graph(doc_id, edges, trashed, rev, refs_changed);
            if refs_changed {
                self.touch_meta();
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Merge the stored state of `doc_id` into its entry and mark the entry hydrated. With no
    /// stored state, marks it [`DocHydrationState::DocumentLoading`] and returns `Err`.
    pub(crate) fn hydrate_doc(
        &mut self,
        doc_id: &str,
        bytes: Option<Vec<u8>>,
    ) -> Result<bool, String> {
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return Ok(false);
        };
        let Some(bytes) = bytes.filter(|bytes| !bytes.is_empty() && bytes != &[0, 0]) else {
            if !entry.is_hydrated() {
                entry.hydration = DocHydrationState::DocumentLoading;
            }
            return Err(format!("DocumentLoading: `{doc_id}` has no local data"));
        };
        let session = entry
            .ensure_session()
            .map_err(|e| format!("failed to initialize session for `{doc_id}`: {e}"))?;
        session
            .apply_remote_update_v1(&bytes)
            .map_err(|e| format!("failed to apply CRDT update for `{doc_id}`: {e}"))?;
        adopt_client_if_required(session);
        let snap = session
            .read_page_snapshot_arc()
            .map_err(|e| format!("failed to read page snapshot for `{doc_id}`: {e}"))?;
        let rev = session.revision();
        // A page without a root is not complete yet: an editor would show it as an empty page.
        if snap.root.is_none() && !entry.is_hydrated() {
            entry.hydration = DocHydrationState::DocumentLoading;
            return Err(format!("DocumentLoading: `{doc_id}` has no page root"));
        }
        populate_note_and_surface_ids(entry, &snap);
        let mut summary_filled = false;
        if entry.meta.summary.is_empty() {
            let summary = snapshot_summary(&snap);
            if !summary.is_empty() {
                entry.meta.summary = summary;
                summary_filled = true;
            }
        }
        entry.set_snapshot(snap);
        entry.revision = rev;
        entry.hydration = DocHydrationState::Hydrated;
        let (refs_changed, edges) = sync_entry_links(entry);
        let trashed = entry.meta.trashed;
        let rev = entry.revision;
        self.update_link_graph(doc_id, edges, trashed, rev, true);
        if summary_filled || refs_changed {
            self.touch_meta();
        }
        Ok(true)
    }

    pub(super) fn ensure_local_session_doc_loaded(&mut self, doc_id: &str) {
        if self.active_workspace().kind != WorkspaceKind::Local
            || self.is_readonly_sqlite()
            || !self.saves_active_workspace()
            || !has_deferred_session_doc(doc_id)
        {
            return;
        }
        let now = self.writer_now();
        let expected_rev = match self.with_session(now, |session| {
            let dir = session.directory().shared_directory();
            let rev = take_deferred_session_doc_revision(session.client_id(), &dir, doc_id);
            Ok(if session.is_doc_loaded(doc_id) {
                None
            } else {
                rev
            })
        }) {
            Some(Ok(Some(rev))) => rev,
            _ => return,
        };
        let Some(entry) = self
            .docs
            .get(doc_id)
            .filter(|entry| entry.is_hydrated() && entry.revision == expected_rev)
        else {
            return;
        };
        let Ok(base) = entry.encode_update_v1() else {
            return;
        };
        let registered = self.with_session(now, |session| {
            if session.is_doc_loaded(doc_id) {
                return Ok(false);
            }
            let mut page = PageDocSession::new(doc_id, session.client_id())
                .map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
            if !base.is_empty() && base.as_slice() != [0, 0] {
                page.apply_remote_update_v1(&base)
                    .map_err(|err| affine_client::ClientError::Store(err.to_string()))?;
            }
            session.register_loaded_doc(doc_id.to_owned(), page);
            Ok(true)
        });
        if matches!(registered, Some(Ok(true))) {
            self.mark_writer_started(doc_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use affine_store::{
        directory::DocMode,
        workspace_db::{PageIdSource, WorkspaceDb},
    };
    use blocksuite_playground_doc::{
        client_id_from_seed,
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::doc_store::load_workspace;

    fn ref_op(target: &str) -> TextDeltaOp {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some(TextAttributes::from([(
                "reference".into(),
                Any::Object(Box::new(
                    [
                        ("type".into(), Any::String("LinkedPage".into())),
                        ("pageId".into(), Any::String(target.into())),
                    ]
                    .into_iter()
                    .collect(),
                )),
            )])),
        }
    }

    #[test]
    fn forward_and_backlinks_sync_across_edits_undo_trash_and_hydration() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let src_id = store.create_doc("Source", DocMode::Page, None, 10_000);
        let target_a = store.create_doc("Target A", DocMode::Page, None, 10_010);
        let target_b = store.create_doc("Target B", DocMode::Page, None, 10_020);
        let block_id = store
            .append_paragraph(&src_id, "See ", 10_030)
            .expect("append paragraph");

        let mut editor = PageDocSession::new(&src_id, client_id_from_seed(91)).expect("peer");
        let init = store
            .get_doc(&src_id)
            .expect("source")
            .try_session()
            .unwrap()
            .encode_update_v1()
            .expect("encode");
        editor.apply_remote_update_v1(&init).expect("sync peer");
        let mut sv = editor.encode_state_vector_v1().expect("sv");

        // 1. Add inline `@target_a` reference.
        editor
            .apply_text_delta(
                &block_id,
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 4,
                        format: None,
                    },
                    ref_op(&target_a),
                ],
                11_000,
            )
            .expect("insert ref a");
        let delta = editor.encode_diff_v1(&sv).expect("diff a");
        sv = editor.encode_state_vector_v1().expect("sv a");
        assert!(store.apply_remote_doc_update(&src_id, &delta));

        assert_eq!(
            store.get_doc(&src_id).expect("src").meta.outgoing_refs,
            vec![target_a.clone()]
        );
        assert!(
            store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert_eq!(
            store.link_graph.outbound_edges(&src_id).len(),
            1,
            "link_graph must track newly inserted ref"
        );

        // 2. Replace `@target_a` with `@target_b` (with separate undo step).
        editor
            .apply_text_delta(
                &block_id,
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 4,
                        format: None,
                    },
                    TextDeltaOp::Delete { delete: 1 },
                    ref_op(&target_b),
                ],
                12_000,
            )
            .expect("replace ref b");
        let delta = editor.encode_diff_v1(&sv).expect("diff b");
        sv = editor.encode_state_vector_v1().expect("sv b");
        assert!(store.apply_remote_doc_update(&src_id, &delta));

        assert_eq!(
            store.get_doc(&src_id).expect("src").meta.outgoing_refs,
            vec![target_b.clone()]
        );
        assert!(
            !store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert!(
            store
                .backlinks_for(&target_b)
                .iter()
                .any(|m| m.id == src_id)
        );

        // 3. Undo back to `@target_a`, then undo again to remove all refs.
        editor.undo().expect("undo b->a");
        let delta = editor.encode_diff_v1(&sv).expect("undo diff 1");
        sv = editor.encode_state_vector_v1().expect("sv undo 1");
        assert!(store.apply_remote_doc_update(&src_id, &delta));
        assert_eq!(
            store.get_doc(&src_id).expect("src").meta.outgoing_refs,
            vec![target_a.clone()]
        );
        assert!(
            store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert!(
            !store
                .backlinks_for(&target_b)
                .iter()
                .any(|m| m.id == src_id)
        );

        editor.undo().expect("undo a->none");
        let delta = editor.encode_diff_v1(&sv).expect("undo diff 2");
        assert!(store.apply_remote_doc_update(&src_id, &delta));
        assert!(
            store
                .get_doc(&src_id)
                .expect("src")
                .meta
                .outgoing_refs
                .is_empty()
        );
        assert!(
            !store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert!(store.link_graph.outbound_edges(&src_id).is_empty());

        // 4. Re-add ref and test trash / restore edge detachment.
        let sv = editor.encode_state_vector_v1().expect("sv readd");
        editor
            .apply_text_delta(
                &block_id,
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 4,
                        format: None,
                    },
                    ref_op(&target_a),
                ],
                13_000,
            )
            .expect("readd ref");
        let delta = editor.encode_diff_v1(&sv).expect("diff readd");
        assert!(store.apply_remote_doc_update(&src_id, &delta));
        assert!(store.trash_doc(&src_id, 13_100));
        assert!(
            !store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert!(store.link_graph.outbound_edges(&src_id).is_empty());
        assert!(store.restore_doc(&src_id, 13_200));
        assert!(
            store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert_eq!(store.link_graph.outbound_edges(&src_id).len(), 1);

        // 5. Cold load + lazy hydrate_doc immediately populates outgoing_refs and backlinks.
        let bytes = store
            .get_doc(&src_id)
            .expect("src")
            .try_session()
            .unwrap()
            .encode_update_v1()
            .expect("encode src");
        let mut db = WorkspaceDb::new("ws-cold", "u", client_id_from_seed(92));
        db.initialize_meta().expect("init");
        db.create_page(PageIdSource::Explicit(&src_id), "Source", 100)
            .expect("p1");
        db.create_page(PageIdSource::Explicit(&target_a), "Target A", 101)
            .expect("p2");
        let loaded = load_workspace(db, client_id_from_seed(93)).expect("load");
        store.directory = loaded.directory;
        store.docs = loaded.docs;
        store.reindex_all();
        assert!(
            store
                .get_doc(&src_id)
                .expect("cold src")
                .meta
                .outgoing_refs
                .is_empty()
        );
        assert!(
            !store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert_eq!(store.hydrate_doc(&src_id, Some(bytes)), Ok(true));
        assert_eq!(
            store
                .get_doc(&src_id)
                .expect("hydrated src")
                .meta
                .outgoing_refs,
            vec![target_a.clone()]
        );
        assert!(
            store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert_eq!(store.link_graph.outbound_edges(&src_id).len(), 1);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn ensure_doc_hydrated_hydrates_trashed_sqlite_doc_without_leaking_backlinks() {
        use affine_store::sqlite::SqliteDocStorage;

        let dir = std::env::temp_dir().join(format!(
            "affine-desktop-trashed-hydrate-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("trashed.affine");

        let mut ws_db = WorkspaceDb::new("ws-trash-hyd", "u", client_id_from_seed(77));
        ws_db.initialize_meta().expect("init");
        ws_db
            .create_page(PageIdSource::Explicit("doc-live"), "Live Doc", 100)
            .expect("live page");
        ws_db
            .create_page(PageIdSource::Explicit("doc-trashed"), "Trashed Doc", 101)
            .expect("trashed page");
        ws_db.trash_page("doc-trashed", 102).expect("trash");

        let mut trashed_doc =
            PageDocSession::new("doc-trashed", client_id_from_seed(78)).expect("session");
        trashed_doc
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Trashed Doc".into(),
                },
                None,
                None,
                1,
            )
            .expect("root");
        trashed_doc
            .add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .expect("note");
        trashed_doc
            .add_block(
                "p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Archived trashed content".into(),
                },
                Some("note"),
                None,
                3,
            )
            .expect("p1");
        trashed_doc
            .apply_text_delta(
                "p1",
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 24,
                        format: None,
                    },
                    ref_op("doc-live"),
                ],
                4,
            )
            .expect("ref");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await.expect("connect");
            storage.set_space_id("ws-trash-hyd").await.expect("space");
            storage
                .push_update(
                    "ws-trash-hyd",
                    ws_db.root().encode_update_v1().expect("root"),
                    100,
                )
                .await
                .expect("push root");
            storage
                .push_update(
                    "doc-trashed",
                    trashed_doc.encode_update_v1().expect("doc"),
                    102,
                )
                .await
                .expect("push trashed");
            storage.checkpoint().await.expect("checkpoint");
            storage.close().await;
        });

        let (mut store, _) = DesktopDocStore::open_sqlite_file(&db_path).expect("open sqlite");
        let before = store.get_doc("doc-trashed").expect("trashed entry");
        assert!(before.meta.trashed);
        assert!(!before.is_hydrated());

        assert_eq!(store.ensure_doc_hydrated("doc-trashed"), Ok(true));
        let after = store.get_doc("doc-trashed").expect("hydrated trashed");
        assert!(after.is_hydrated());
        assert_eq!(after.meta.outgoing_refs, vec!["doc-live".to_string()]);
        let has_archived_text = after
            .snapshot()
            .root
            .as_ref()
            .expect("root")
            .walk()
            .any(|node| matches!(&node.content, BlockContent::Paragraph { text, .. } if text.plain.contains("Archived trashed content")));
        assert!(has_archived_text);
        assert!(store.backlinks_for("doc-live").is_empty());
        let res = store
            .link_graph
            .backlinks("doc-live", &BTreeMap::new(), true, None);
        assert!(res.items.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_remote_doc_update_preserves_link_graph_when_snapshot_read_fails() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let src_id = store.create_doc("Source", DocMode::Page, None, 20_000);
        let target_id = store.create_doc("Target", DocMode::Page, None, 20_010);
        let block_id = store
            .append_paragraph(&src_id, "Ref ", 20_020)
            .expect("append");

        let mut peer = PageDocSession::new(&src_id, client_id_from_seed(95)).expect("peer");
        let init = store
            .get_doc(&src_id)
            .expect("src")
            .try_session()
            .unwrap()
            .encode_update_v1()
            .expect("encode");
        peer.apply_remote_update_v1(&init).expect("sync");
        let sv = peer.encode_state_vector_v1().expect("sv");
        peer.apply_text_delta(
            &block_id,
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: 4,
                    format: None,
                },
                ref_op(&target_id),
            ],
            20_030,
        )
        .expect("insert ref");
        let ref_delta = peer.encode_diff_v1(&sv).expect("diff");
        assert!(store.apply_remote_doc_update(&src_id, &ref_delta));
        let live_docs = BTreeMap::from([(src_id.clone(), 0)]);
        assert_eq!(store.link_graph.outbound_edges(&src_id).len(), 1);
        assert_eq!(
            store
                .link_graph
                .backlinks(&target_id, &live_docs, true, None)
                .items
                .len(),
            1
        );

        // Swap the inner DocSession so the `"blocks"` root has an incompatible CRDT kind
        // (`Text` instead of `Map`), causing `read_page_snapshot()` to return `Err` even
        // after `merge_into_replica` succeeds on a valid remote update.
        let mut extra_peer = y_octo::DocSession::<()>::with_config(
            y_octo::DocOptions::from_identity(client_id_from_seed(96), src_id.clone()),
            y_octo::SessionConfig {
                undo: y_octo::SessionUndoConfig::Custom,
            },
        );
        let peer_blocks = extra_peer
            .ensure_root("blocks", y_octo::YTypeKind::Text)
            .expect("peer text root");
        extra_peer
            .text_insert(&y_octo::TypeTarget::Identity(peer_blocks), 0, "corrupt")
            .expect("insert text");
        let extra_update = extra_peer.encode_update_v1().expect("extra update");

        let mut broken = y_octo::DocSession::with_config(
            y_octo::DocOptions::from_identity(client_id_from_seed(97), src_id.clone()),
            y_octo::SessionConfig {
                undo: y_octo::SessionUndoConfig::Custom,
            },
        );
        broken
            .ensure_root("blocks", y_octo::YTypeKind::Text)
            .expect("broken text root");
        *store
            .docs
            .get_mut(&src_id)
            .expect("src")
            .try_session_mut()
            .unwrap()
            .inner_mut() = broken;
        assert!(
            store
                .get_doc(&src_id)
                .expect("src")
                .try_session()
                .unwrap()
                .read_page_snapshot()
                .is_err()
        );
        assert!(store.apply_remote_doc_update(&src_id, &extra_update));
        assert_eq!(
            store.get_doc(&src_id).expect("src").meta.outgoing_refs,
            vec![target_id.clone()]
        );
        assert_eq!(store.link_graph.outbound_edges(&src_id).len(), 1);
        assert_eq!(
            store
                .link_graph
                .backlinks(&target_id, &live_docs, true, None)
                .items
                .len(),
            1
        );
    }

    fn merge_test_frames(frames: &[Vec<u8>]) -> Result<Vec<u8>> {
        match frames {
            [single] => Ok(single.clone()),
            many => y_octo::merge_updates_v1(many)
                .and_then(|u| u.encode_v1())
                .map_err(|err| anyhow!("{err}")),
        }
    }

    fn build_page_bytes(doc_id: &str, title: &str, body: &str, seed: u64) -> Vec<u8> {
        let mut page = PageDocSession::new(doc_id, client_id_from_seed(seed)).expect("page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: title.to_owned(),
            },
            None,
            None,
            10,
        )
        .expect("root");
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 11)
            .expect("surface");
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            12,
        )
        .expect("note");
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: body.to_owned(),
            },
            Some("note"),
            None,
            13,
        )
        .expect("p1");
        page.encode_update_v1().expect("encode page")
    }

    fn paragraph_texts(entry: &crate::doc_store::LiveDocEntry) -> Vec<String> {
        entry
            .snapshot()
            .root
            .as_ref()
            .into_iter()
            .flat_map(|r| r.walk())
            .filter_map(|node| match &node.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn project_stored_workspace_preserves_existing_sessions_hydrates_added_and_cleans_deleted_links()
     {
        use affine_store::workspace_db::{
            FavoriteKind, FavoritePosition, FavoriteRef, LOCAL_USER_ID, UserdataTableName,
        };

        const SPACE: &str = "ws-proj-regression";
        const DOC_COUNT: usize = 120;
        const NOW_MS: i64 = 1_764_500_000_000;

        let mut peer_db = WorkspaceDb::new(SPACE, LOCAL_USER_ID, client_id_from_seed(301));
        peer_db.initialize_meta().expect("init meta");
        let mut stored = StoredDocs::new();
        for i in 0..DOC_COUNT {
            let id = format!("doc-{i:03}");
            let title = format!("Doc {i:03}");
            peer_db
                .create_page(PageIdSource::Explicit(&id), &title, NOW_MS + i as i64)
                .expect("create page");
            stored.insert(
                id.clone(),
                vec![build_page_bytes(
                    &id,
                    &title,
                    &format!("Body {i:03}"),
                    400 + i as u64,
                )],
            );
        }
        // Add inline references from doc-002 (explicitly deleted), doc-003 (removed from root
        // without a None deletion entry), and doc-004 (trashed then restored) to doc-000.
        for (idx, seed) in [(2usize, 901u64), (3, 902), (4, 903)] {
            let id = format!("doc-{idx:03}");
            let mut page = PageDocSession::new(&id, client_id_from_seed(seed)).expect("ref page");
            page.apply_remote_update_v1(&stored[&id][0]).expect("base");
            page.apply_text_delta(
                "p1",
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 8,
                        format: None,
                    },
                    ref_op("doc-000"),
                ],
                20,
            )
            .expect("insert ref");
            stored.insert(id, vec![page.encode_update_v1().expect("encode ref page")]);
        }
        let fav_doc_id = UserdataTableName::Favorite.local_doc_id(LOCAL_USER_ID);
        let init_fav = peer_db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-000"),
                FavoritePosition::First,
            )
            .expect("fav")
            .expect("fav bytes");
        stored.insert(
            SPACE.to_owned(),
            vec![peer_db.root().encode_update_v1().expect("root")],
        );
        stored.insert(fav_doc_id.clone(), vec![init_fav]);

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.workspaces[0].id = SPACE.to_owned();
        let mut session = store
            .open_local_session(Some(&stored), NOW_MS, merge_test_frames)
            .expect("open local");
        assert_eq!(store.docs.len(), DOC_COUNT);
        assert_eq!(session.loaded_doc_count(), 0);
        assert_eq!(store.backlinks_for("doc-000").len(), 3);

        // Record original session client IDs and write an unsaved local edit into doc-001.
        let original_client_ids: BTreeMap<String, u64> = store
            .docs
            .iter()
            .map(|(id, entry)| (id.clone(), entry.try_session().unwrap().client_id()))
            .collect();
        store
            .append_paragraph("doc-001", "Unsaved local edit must survive", NOW_MS + 500)
            .expect("local edit");
        let mut deleted = BTreeSet::new();

        // 1. Star-only remote table push updates is_favorite without rebuilding any PageDocSession.
        let fav_diff = peer_db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-001"),
                FavoritePosition::First,
            )
            .expect("star")
            .expect("fav diff");
        assert!(store.merge_stored_workspace(
            &mut session,
            BTreeMap::from([(fav_doc_id.clone(), Some(fav_diff))]),
            &mut deleted,
        ));
        assert!(store.get_doc("doc-001").unwrap().meta.is_favorite);
        assert!(
            paragraph_texts(store.get_doc("doc-001").unwrap())
                .contains(&"Unsaved local edit must survive".to_owned())
        );

        // 2. Root rename + remote added doc + explicit delete (doc-002) + root-only removal
        //    (doc-003) + remote trash (doc-004).
        let rename_diff = peer_db
            .rename_page("doc-001", "Renamed Doc 001")
            .expect("rename")
            .expect("rename diff");
        let add_root_diff = peer_db
            .create_page(
                PageIdSource::Explicit("doc-added"),
                "Remote Added",
                NOW_MS + 600,
            )
            .expect("add page")
            .update
            .expect("add root diff");
        let del_002_diff = peer_db
            .delete_page("doc-002")
            .expect("del 002")
            .expect("del 002 diff");
        let del_003_diff = peer_db
            .delete_page("doc-003")
            .expect("del 003")
            .expect("del 003 diff");
        let trash_004_diff = peer_db
            .trash_page("doc-004", NOW_MS + 601)
            .expect("trash 004")
            .expect("trash 004 diff");
        let merged_root = merge_test_frames(&[
            rename_diff,
            add_root_diff,
            del_002_diff,
            del_003_diff,
            trash_004_diff,
        ])
        .expect("merge root");
        let added_page_bytes =
            build_page_bytes("doc-added", "Remote Added", "Fresh remote content", 999);

        assert!(store.merge_stored_workspace(
            &mut session,
            BTreeMap::from([
                ("doc-added".to_owned(), Some(added_page_bytes)),
                ("doc-002".to_owned(), None),
                (SPACE.to_owned(), Some(merged_root)),
            ]),
            &mut deleted,
        ));

        // Existing docs kept their exact PageDocSession instances and unsaved local edit.
        for (id, entry) in &store.docs {
            if let Some(&orig_cid) = original_client_ids.get(id) {
                assert_eq!(
                    entry.try_session().unwrap().client_id(),
                    orig_cid,
                    "existing doc `{id}` rebuilt PageDocSession"
                );
            }
        }
        let doc_001 = store.get_doc("doc-001").expect("doc-001");
        assert_eq!(doc_001.meta.title, "Renamed Doc 001");
        assert!(doc_001.meta.is_favorite);
        assert!(paragraph_texts(doc_001).contains(&"Unsaved local edit must survive".to_owned()));

        // Remote added doc is hydrated with full body.
        let added = store.get_doc("doc-added").expect("doc-added");
        assert!(added.is_hydrated());
        assert_eq!(added.meta.title, "Remote Added");
        assert!(paragraph_texts(added).contains(&"Fresh remote content".to_owned()));

        // Both explicitly deleted (doc-002) and root-removed (doc-003) docs are gone from docs
        // and link_graph, and trashed doc-004 has its backlink detached.
        assert!(store.get_doc("doc-002").is_none());
        assert!(store.get_doc("doc-003").is_none());
        assert!(store.link_graph.outbound_edges("doc-002").is_empty());
        assert!(store.link_graph.outbound_edges("doc-003").is_empty());
        assert!(store.link_graph.outbound_edges("doc-004").is_empty());
        assert!(store.backlinks_for("doc-000").is_empty());

        // 3. Restoring doc-004 remotely re-attaches its backlink to doc-000.
        let restore_004 = peer_db
            .restore_page("doc-004")
            .expect("restore 004")
            .expect("restore diff");
        assert!(store.merge_stored_workspace(
            &mut session,
            BTreeMap::from([(SPACE.to_owned(), Some(restore_004))]),
            &mut deleted,
        ));
        assert!(!store.get_doc("doc-004").unwrap().meta.trashed);
        assert_eq!(store.backlinks_for("doc-000").len(), 1);
        assert_eq!(store.backlinks_for("doc-000")[0].id, "doc-004");
    }

    #[test]
    fn open_local_session_avoids_duplicate_yrs_and_preserves_edit_and_cross_tab_semantics() {
        use std::sync::{Arc, Mutex};

        use crate::doc_store::{PendingUpdates, SessionWriter, merge_pending_updates};

        const SPACE: &str = "ws-local-lazy-yrs";
        const NOW_MS: i64 = 1_764_600_000_000;

        let mut peer_db = WorkspaceDb::new(SPACE, LOCAL_USER_ID, client_id_from_seed(501));
        peer_db.initialize_meta().expect("init meta");
        let mut stored = StoredDocs::new();
        for i in 0..20 {
            let id = format!("doc-{i:02}");
            let title = format!("Page {i:02}");
            peer_db
                .create_page(PageIdSource::Explicit(&id), &title, NOW_MS + i as i64)
                .expect("create page");
            stored.insert(
                id.clone(),
                vec![build_page_bytes(
                    &id,
                    &title,
                    &format!("Original {i:02}"),
                    600 + i as u64,
                )],
            );
        }
        stored.insert(
            SPACE.to_owned(),
            vec![peer_db.root().encode_update_v1().expect("root")],
        );

        // Cold open hydrates all 20 docs in store.docs while leaving session.open_docs empty.
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.workspaces[0].id = SPACE.to_owned();
        let session = store
            .open_local_session(Some(&stored), NOW_MS, merge_test_frames)
            .expect("cold open");
        assert_eq!(store.docs.len(), 20);
        assert_eq!(session.loaded_doc_count(), 0);
        for i in 0..20 {
            let id = format!("doc-{i:02}");
            let entry = store.get_doc(&id).expect("doc");
            assert!(entry.is_hydrated());
            assert_eq!(entry.meta.title, format!("Page {i:02}"));
            assert!(paragraph_texts(entry).contains(&format!("Original {i:02}")));
        }

        let shared_session = Arc::new(Mutex::new(session));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            SPACE,
            shared_session.clone(),
            pending.clone(),
            NOW_MS,
        ));

        // Cross-tab update on an unopened doc (doc-02) merges into store.docs without duplicating
        // a PageDocSession inside WorkspaceSession.open_docs.
        let mut peer_02 = PageDocSession::new("doc-02", client_id_from_seed(701)).expect("peer 02");
        peer_02
            .apply_remote_update_v1(&stored["doc-02"][0])
            .expect("sync peer 02");
        let sv_02 = peer_02.encode_state_vector_v1().expect("sv 02");
        peer_02
            .add_block(
                "p-tab-b",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "From other tab".to_owned(),
                },
                Some("note"),
                None,
                30,
            )
            .expect("add tab b paragraph");
        let tab_b_delta = peer_02.encode_diff_v1(&sv_02).expect("tab b diff");
        let mut deleted = BTreeSet::new();
        {
            let mut guard = shared_session.lock().unwrap();
            assert!(store.merge_stored_workspace(
                &mut guard,
                BTreeMap::from([("doc-02".to_owned(), Some(tab_b_delta))]),
                &mut deleted,
            ));
            assert_eq!(guard.loaded_doc_count(), 0);
        }
        assert!(
            paragraph_texts(store.get_doc("doc-02").unwrap())
                .contains(&"From other tab".to_owned())
        );

        // Editing doc-01 via apply_remote_doc_update lazily loads ONLY doc-01 into session and
        // persists both body and root title updates across cold reopen.
        let mut editor = PageDocSession::new("doc-01", client_id_from_seed(702)).expect("editor");
        editor
            .apply_remote_update_v1(
                &store
                    .get_doc("doc-01")
                    .unwrap()
                    .try_session()
                    .unwrap()
                    .encode_update_v1()
                    .unwrap(),
            )
            .expect("sync editor");
        let sv = editor.encode_state_vector_v1().expect("sv");
        editor
            .set_block_title_text("root", "Edited Title 01", 40)
            .expect("edit title");
        editor
            .add_block(
                "p-edited",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Edited body 01".to_owned(),
                },
                Some("note"),
                None,
                41,
            )
            .expect("add edited body");
        let edit_diff = editor.encode_diff_v1(&sv).expect("edit diff");
        assert!(store.apply_remote_doc_update("doc-01", &edit_diff));
        assert_eq!(shared_session.lock().unwrap().loaded_doc_count(), 1);
        assert!(shared_session.lock().unwrap().is_doc_loaded("doc-01"));

        let persisted = {
            let mut guard = shared_session.lock().unwrap();
            merge_pending_updates(&pending, &mut guard, NOW_MS + 100).expect("merge pending");
            guard.drain_persist_updates()
        };
        for item in persisted {
            stored.entry(item.doc_id).or_default().push(item.update);
        }

        let mut reopened = DesktopDocStore::seed_showcase("2026-12-09");
        reopened.workspaces[0].id = SPACE.to_owned();
        let reopened_session = reopened
            .open_local_session(Some(&stored), NOW_MS + 200, merge_test_frames)
            .expect("reopen");
        assert_eq!(reopened_session.loaded_doc_count(), 0);
        let doc_01 = reopened.get_doc("doc-01").expect("reopened doc-01");
        assert_eq!(doc_01.meta.title, "Edited Title 01");
        assert!(paragraph_texts(doc_01).contains(&"Edited body 01".to_owned()));
        assert_eq!(reopened.get_doc("doc-19").unwrap().meta.title, "Page 19");
    }

    #[test]
    fn connect_empty_session_persists_full_base_on_first_remote_doc_update() {
        use std::sync::{Arc, Mutex};

        use crate::doc_store::{PendingUpdates, SessionWriter, merge_pending_updates};

        const DOC: &str = "doc-arch";
        const NOW_MS: i64 = 1_764_700_000_000;

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let space_id = store.active_workspace().id.clone();
        let mut db = WorkspaceDb::new(&space_id, LOCAL_USER_ID, client_id_from_seed(801));
        db.initialize_meta().expect("init meta");
        let empty_session = Arc::new(Mutex::new(
            WorkspaceSession::from_local_workspace_db(
                db,
                client_id_from_seed(801),
                HostKind::Native,
                NOW_MS,
            )
            .expect("empty session"),
        ));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            &space_id,
            empty_session.clone(),
            pending.clone(),
            NOW_MS,
        ));

        let mut editor = PageDocSession::new(DOC, client_id_from_seed(802)).expect("editor");
        let init = store
            .get_doc(DOC)
            .expect("doc-arch")
            .try_session()
            .unwrap()
            .encode_update_v1()
            .expect("encode init");
        editor.apply_remote_update_v1(&init).expect("sync editor");
        let sv = editor.encode_state_vector_v1().expect("sv");
        editor
            .insert_text("p-1", "prop:text", 0, "Typed prefix: ", 50)
            .expect("edit p-1");
        let diff = editor.encode_diff_v1(&sv).expect("diff");
        assert!(store.apply_remote_doc_update(DOC, &diff));

        // The empty session must NOT have silently registered doc-arch without persisting its base.
        assert!(!empty_session.lock().unwrap().is_doc_loaded(DOC));
        let persisted = {
            let mut guard = empty_session.lock().unwrap();
            merge_pending_updates(&pending, &mut guard, NOW_MS + 10).expect("merge pending");
            guard.drain_persist_updates()
        };
        let mut replayed = PageDocSession::new(DOC, client_id_from_seed(803)).expect("replayed");
        for item in persisted.into_iter().filter(|u| u.doc_id == DOC) {
            replayed
                .apply_remote_update_v1(&item.update)
                .expect("replay update");
        }
        let snap = replayed.read_page_snapshot().expect("snapshot");
        let BlockContent::Paragraph { text, .. } =
            &snap.block("p-1").expect("p-1 preserved").content
        else {
            panic!("expected paragraph p-1");
        };
        assert!(
            text.plain.starts_with("Typed prefix: "),
            "unexpected p-1 text: {:?}",
            text.plain
        );
    }

    #[test]
    fn open_local_session_loads_all_legacy_userdata_tables_and_snapshots_first_write() {
        use affine_store::workspace_db::{
            DocIntegrationRefRow, FavoriteKind, FavoritePosition, FavoriteRef, SettingsRow,
        };
        use serde_json::json;

        const SPACE: &str = "ws-legacy-userdata";
        const NOW_MS: i64 = 1_764_710_000_000;

        let mut legacy = WorkspaceDb::new(SPACE, "local-user", client_id_from_seed(811));
        legacy.initialize_meta().expect("init");
        legacy
            .create_page(PageIdSource::Explicit("doc-a"), "Doc A", NOW_MS)
            .expect("doc-a");
        legacy
            .create_page(PageIdSource::Explicit("doc-b"), "Doc B", NOW_MS + 1)
            .expect("doc-b");
        legacy
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "workspace:theme".into(),
                    value: json!({"mode": "dark"}),
                },
            )
            .expect("settings");
        legacy
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-a"),
                FavoritePosition::First,
            )
            .expect("favorite");
        legacy
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-legacy".into(),
                    integration_type: "readwise".into(),
                    integration_id: "rw-1".into(),
                    ref_meta: json!({"origin": "legacy"}),
                },
            )
            .expect("ref");

        let mut stored = StoredDocs::new();
        for upd in legacy.drain_pending_updates() {
            stored.entry(upd.doc_id).or_default().push(upd.update);
        }

        let mut other = WorkspaceDb::new(SPACE, "alice", client_id_from_seed(812));
        let other_ref = other
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-alice".into(),
                    integration_type: "calendar".into(),
                    integration_id: "cal-alice".into(),
                    ref_meta: json!({}),
                },
            )
            .expect("other ref");
        stored.insert(
            UserdataTableName::DocIntegrationRef.local_doc_id("alice"),
            vec![other_ref],
        );

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.workspaces[0].id = SPACE.to_owned();
        let session = store
            .open_local_session(Some(&stored), NOW_MS, merge_test_frames)
            .expect("open local");

        let mut dir = session.directory().lock_directory();
        let db = dir.db_mut();
        let settings_upd = db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "editor:extra".into(),
                    value: json!(1),
                },
            )
            .expect("settings write");
        let fav_upd = db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-b"),
                FavoritePosition::Last,
            )
            .expect("fav write")
            .expect("fav bytes");
        let ref_upd = db
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-new".into(),
                    integration_type: "calendar".into(),
                    integration_id: "cal-2".into(),
                    ref_meta: json!({}),
                },
            )
            .expect("ref write");
        drop(dir);

        let mut cold = WorkspaceDb::new(SPACE, LOCAL_USER_ID, client_id_from_seed(813));
        cold.load_userdata_table(UserdataTableName::Settings, &settings_upd)
            .expect("load settings");
        cold.load_userdata_table(UserdataTableName::Favorite, &fav_upd)
            .expect("load fav");
        cold.load_userdata_table(UserdataTableName::DocIntegrationRef, &ref_upd)
            .expect("load ref");

        let settings = cold.userdata_table(UserdataTableName::Settings).unwrap();
        assert!(
            settings
                .get_row::<SettingsRow>("workspace:theme")
                .unwrap()
                .is_some()
        );
        assert!(
            settings
                .get_row::<SettingsRow>("editor:extra")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            cold.favorites()
                .into_iter()
                .map(|r| r.target)
                .collect::<Vec<_>>(),
            vec![
                FavoriteRef::new(FavoriteKind::Doc, "doc-a"),
                FavoriteRef::new(FavoriteKind::Doc, "doc-b"),
            ]
        );
        let refs = cold
            .userdata_table(UserdataTableName::DocIntegrationRef)
            .unwrap()
            .list_rows::<DocIntegrationRefRow>()
            .unwrap();
        assert_eq!(
            refs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["ref-legacy", "ref-new"]
        );
    }

    fn build_page_bytes_with_ref(
        doc_id: &str,
        title: &str,
        body: &str,
        target: &str,
        seed: u64,
    ) -> Vec<u8> {
        let mut page = PageDocSession::new(doc_id, client_id_from_seed(seed)).expect("page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: title.to_owned(),
            },
            None,
            None,
            10,
        )
        .expect("root");
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            11,
        )
        .expect("note");
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: body.to_owned(),
            },
            Some("note"),
            None,
            12,
        )
        .expect("p1");
        let retain = body.encode_utf16().count() as u64;
        let mut ops = Vec::new();
        if retain > 0 {
            ops.push(TextDeltaOp::Retain {
                retain,
                format: None,
            });
        }
        ops.push(ref_op(target));
        page.apply_text_delta("p1", "prop:text", &ops, 13)
            .expect("insert ref");
        page.encode_update_v1().expect("encode ref page")
    }

    #[test]
    fn hydrate_doc_meta_rev_and_boundary_semantics_table() {
        struct Case {
            name: &'static str,
            initial_summary: &'static str,
            trashed: bool,
            bytes: Option<Vec<u8>>,
            expect_ok: bool,
            expect_meta_delta: u64,
            expect_summary: &'static str,
            expect_refs: &'static [&'static str],
            expect_backlink: bool,
            expect_hydrated: bool,
            expect_loading: bool,
            expect_link_update: bool,
            expect_paragraph: Option<&'static str>,
        }

        let cases = [
            Case {
                name: "empty_bytes_mark_document_loading",
                initial_summary: "",
                trashed: false,
                bytes: Some(Vec::new()),
                expect_ok: false,
                expect_meta_delta: 0,
                expect_summary: "",
                expect_refs: &[],
                expect_backlink: false,
                expect_hydrated: false,
                expect_loading: true,
                expect_link_update: false,
                expect_paragraph: None,
            },
            Case {
                name: "empty_yjs_frame_marks_document_loading",
                initial_summary: "",
                trashed: false,
                bytes: Some(vec![0, 0]),
                expect_ok: false,
                expect_meta_delta: 0,
                expect_summary: "",
                expect_refs: &[],
                expect_backlink: false,
                expect_hydrated: false,
                expect_loading: true,
                expect_link_update: false,
                expect_paragraph: None,
            },
            Case {
                name: "whitespace_only_body",
                initial_summary: "",
                trashed: false,
                bytes: Some(build_page_bytes("doc-src", "Blank", "   \n\t  ", 101)),
                expect_ok: true,
                expect_meta_delta: 0,
                expect_summary: "",
                expect_refs: &[],
                expect_backlink: false,
                expect_hydrated: true,
                expect_loading: false,
                expect_link_update: true,
                expect_paragraph: Some("   \n\t  "),
            },
            Case {
                name: "empty_to_non_empty_summary",
                initial_summary: "",
                trashed: false,
                bytes: Some(build_page_bytes("doc-src", "Filled", "First line", 102)),
                expect_ok: true,
                expect_meta_delta: 1,
                expect_summary: "First line",
                expect_refs: &[],
                expect_backlink: false,
                expect_hydrated: true,
                expect_loading: false,
                expect_link_update: true,
                expect_paragraph: Some("First line"),
            },
            Case {
                name: "refs_only_change",
                initial_summary: "",
                trashed: false,
                bytes: Some(build_page_bytes_with_ref(
                    "doc-src",
                    "Refs Only",
                    "",
                    "doc-target",
                    103,
                )),
                expect_ok: true,
                expect_meta_delta: 1,
                expect_summary: "",
                expect_refs: &["doc-target"],
                expect_backlink: true,
                expect_hydrated: true,
                expect_loading: false,
                expect_link_update: true,
                expect_paragraph: Some(" "),
            },
            Case {
                name: "summary_and_refs_change",
                initial_summary: "",
                trashed: false,
                bytes: Some(build_page_bytes_with_ref(
                    "doc-src",
                    "Both",
                    "See ",
                    "doc-target",
                    104,
                )),
                expect_ok: true,
                expect_meta_delta: 1,
                expect_summary: "See",
                expect_refs: &["doc-target"],
                expect_backlink: true,
                expect_hydrated: true,
                expect_loading: false,
                expect_link_update: true,
                expect_paragraph: Some("See  "),
            },
            Case {
                name: "existing_non_empty_summary_preserved",
                initial_summary: "Existing summary",
                trashed: false,
                bytes: Some(build_page_bytes("doc-src", "Keep", "New body", 105)),
                expect_ok: true,
                expect_meta_delta: 0,
                expect_summary: "Existing summary",
                expect_refs: &[],
                expect_backlink: false,
                expect_hydrated: true,
                expect_loading: false,
                expect_link_update: true,
                expect_paragraph: Some("New body"),
            },
            Case {
                name: "trashed_page_without_content_stays_loading",
                initial_summary: "",
                trashed: true,
                bytes: Some(vec![0, 0]),
                expect_ok: false,
                expect_meta_delta: 0,
                expect_summary: "",
                expect_refs: &[],
                expect_backlink: false,
                expect_hydrated: false,
                expect_loading: true,
                expect_link_update: false,
                expect_paragraph: None,
            },
            Case {
                name: "trashed_doc_with_ref_does_not_leak_backlink",
                initial_summary: "",
                trashed: true,
                bytes: Some(build_page_bytes_with_ref(
                    "doc-src",
                    "Trashed Ref",
                    "Archived ",
                    "doc-target",
                    106,
                )),
                expect_ok: true,
                expect_meta_delta: 1,
                expect_summary: "Archived",
                expect_refs: &["doc-target"],
                expect_backlink: false,
                expect_hydrated: true,
                expect_loading: false,
                expect_link_update: true,
                expect_paragraph: Some("Archived  "),
            },
            Case {
                name: "missing_row_marks_document_loading",
                initial_summary: "",
                trashed: false,
                bytes: None,
                expect_ok: false,
                expect_meta_delta: 0,
                expect_summary: "",
                expect_refs: &[],
                expect_backlink: false,
                expect_hydrated: false,
                expect_loading: true,
                expect_link_update: false,
                expect_paragraph: None,
            },
            Case {
                name: "corrupt_update_bytes_fail_without_bumping_meta",
                initial_summary: "",
                trashed: false,
                bytes: Some(vec![0xff, 0xff, 0xff]),
                expect_ok: false,
                expect_meta_delta: 0,
                expect_summary: "",
                expect_refs: &[],
                expect_backlink: false,
                expect_hydrated: false,
                expect_loading: false,
                expect_link_update: false,
                expect_paragraph: None,
            },
        ];

        for case in cases {
            let mut db = WorkspaceDb::new("ws-hydrate-table", "u", client_id_from_seed(201));
            db.initialize_meta().expect("init meta");
            db.create_page(PageIdSource::Explicit("doc-src"), "Source", 1_000)
                .expect("create src");
            db.create_page(PageIdSource::Explicit("doc-target"), "Target", 1_001)
                .expect("create target");
            if case.trashed {
                db.trash_page("doc-src", 1_002).expect("trash src");
            }
            let loaded = load_workspace(db, client_id_from_seed(202)).expect("load");
            let mut store = DesktopDocStore::seed_showcase("2026-12-20");
            store.directory = loaded.directory;
            store.docs = loaded.docs;
            if !case.initial_summary.is_empty() {
                store.docs.get_mut("doc-src").expect("src").meta.summary =
                    case.initial_summary.to_owned();
            }
            store.reindex_all();
            let _ = store.visible_docs();

            let rev_before = store.derived.meta_rev;
            let cursor_before = store.docs.cursor();
            let work_before = store.derived_work();

            let res = store.hydrate_doc("doc-src", case.bytes);
            assert_eq!(res.is_ok(), case.expect_ok, "case `{}`: {res:?}", case.name);
            assert_eq!(
                store.derived.meta_rev - rev_before,
                case.expect_meta_delta,
                "case `{}` meta_rev delta",
                case.name
            );
            assert!(
                store.docs.cursor().1 > cursor_before.1,
                "case `{}` must advance DocMap cursor",
                case.name
            );
            assert_eq!(
                store.derived_work().link_index_updates - work_before.link_index_updates,
                u64::from(case.expect_link_update),
                "case `{}` link_index_updates delta",
                case.name
            );

            let entry = store.get_doc("doc-src").expect("src entry");
            assert_eq!(
                entry.is_hydrated(),
                case.expect_hydrated,
                "case `{}`",
                case.name
            );
            assert_eq!(
                entry.hydration == DocHydrationState::DocumentLoading,
                case.expect_loading,
                "case `{}` loading state",
                case.name
            );
            assert_eq!(
                entry.meta.summary, case.expect_summary,
                "case `{}` summary",
                case.name
            );
            let expected_refs: Vec<String> =
                case.expect_refs.iter().map(|s| (*s).to_owned()).collect();
            assert_eq!(
                entry.meta.outgoing_refs, expected_refs,
                "case `{}` refs",
                case.name
            );
            if let Some(expected_para) = case.expect_paragraph {
                assert!(
                    paragraph_texts(entry).iter().any(|t| t == expected_para),
                    "case `{}` expected paragraph `{expected_para:?}` in {:?}",
                    case.name,
                    paragraph_texts(entry)
                );
            }
            assert_eq!(
                store
                    .backlinks_for("doc-target")
                    .iter()
                    .any(|m| m.id == "doc-src"),
                case.expect_backlink,
                "case `{}` backlink presence",
                case.name
            );
            if case.expect_meta_delta == 0 {
                let _ = store.visible_docs();
                assert_eq!(
                    store.derived_work().view_builds,
                    work_before.view_builds,
                    "case `{}` must not rebuild derived views",
                    case.name
                );
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn cold_open_empty_first_page_builds_derived_views_once_without_meta_bump() {
        use std::sync::atomic::{AtomicU64, Ordering};

        use affine_store::sqlite::SqliteDocStorage;
        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions,
            point, px, size,
        };
        use ui_tokens::ThemeMode;

        use crate::{DesktopAppState, DesktopShellView};

        struct TempDirGuard(std::path::PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        static NEXT_TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);
        let base_temp = std::env::temp_dir();
        let pid = std::process::id();
        let dir = loop {
            let seq = NEXT_TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = base_temp.join(format!("affine-desktop-cold-hydrate-noop-{pid}-{seq}"));
            match std::fs::create_dir(&candidate) {
                Ok(()) => break TempDirGuard(candidate),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!(
                    "failed to create unique temp dir `{}`: {err}",
                    candidate.display()
                ),
            }
        };
        let db_path = dir.0.join("cold-empty-first.affine");

        let mut ws_db = WorkspaceDb::new("ws-cold-noop", "u", client_id_from_seed(301));
        ws_db.initialize_meta().expect("init");
        let doc_count = 64usize;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await.expect("connect");
            storage.set_space_id("ws-cold-noop").await.expect("space");
            for i in 0..doc_count {
                let id = format!("cold-{i:04}");
                let title = format!("Cold Doc {i:04}");
                ws_db
                    .create_page(
                        PageIdSource::Explicit(&id),
                        &title,
                        1_764_400_000 + i as i64,
                    )
                    .expect("page");
                let mut page =
                    PageDocSession::new(&id, client_id_from_seed(400 + i as u64)).expect("session");
                page.add_block("root", BlockSpec::Page { title }, None, None, 1)
                    .expect("root");
                storage
                    .push_update(
                        &id,
                        &page.encode_update_v1().expect("encode"),
                        1_764_400_001,
                    )
                    .await
                    .expect("push doc");
            }
            storage
                .push_update(
                    "ws-cold-noop",
                    &ws_db.root().encode_update_v1().expect("root"),
                    1_764_400_000,
                )
                .await
                .expect("push root");
            storage.checkpoint().await.expect("checkpoint");
            storage.close().await;
        });

        let (store, _) = DesktopDocStore::open_sqlite_file(&db_path).expect("open sqlite");
        let state =
            DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, "2026-12-20");
        let active_doc_id = match state.split.active().active_route() {
            crate::DesktopRoute::Doc(id) => id.clone(),
            other => panic!("expected initial Doc route, got {other:?}"),
        };
        assert!(
            !state
                .store
                .get_doc(&active_doc_id)
                .expect("active doc")
                .is_hydrated(),
            "first page must start unhydrated on SQLite cold open"
        );
        let meta_rev_before = state.store.derived.meta_rev;
        let builds_before = state.store.derived_work().view_builds;

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_desktop_fonts(cx).expect("register desktop fonts");
        });
        let handle = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("open window")
        });
        let window = platform.windows().into_iter().next().expect("window");

        // Frame 1: lazy-hydrating the empty first page must not bump meta_rev or trigger a second
        // `DocViews::build` (`derived_work().view_builds`).
        window.request_frame();
        platform.run_until_parked();
        let (hydrated, rev_after_first, builds_after_first) = app
            .update(|cx| {
                handle.update(cx, |shell, _, _| {
                    (
                        shell
                            .state
                            .store
                            .get_doc(&active_doc_id)
                            .expect("active doc")
                            .is_hydrated(),
                        shell.state.store.derived.meta_rev,
                        shell.state.store.derived_work().view_builds,
                    )
                })
            })
            .expect("frame 1 state");
        assert!(hydrated, "first page must hydrate on cold open frame");
        assert_eq!(
            rev_after_first, meta_rev_before,
            "cold hydrating an empty first page must not bump meta_rev"
        );
        assert_eq!(
            builds_after_first - builds_before,
            1,
            "cold open frame must build derived store views (DocViews::build) once instead of twice"
        );

        // Frame 2: warm frame keeps meta_rev and view_builds unchanged.
        window.request_frame();
        platform.run_until_parked();
        let (rev_after_warm, builds_after_warm) = app
            .update(|cx| {
                handle.update(cx, |shell, _, _| {
                    (
                        shell.state.store.derived.meta_rev,
                        shell.state.store.derived_work().view_builds,
                    )
                })
            })
            .expect("warm state");
        assert_eq!(rev_after_warm, meta_rev_before);
        assert_eq!(builds_after_warm, builds_after_first);
    }
}

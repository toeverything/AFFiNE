//! Hydration of stored workspaces and updates to live document replicas.

use std::collections::{BTreeMap, BTreeSet};

use affine_client::{HostKind, WorkspaceSession};
use affine_store::workspace_db::{
    LOCAL_USER_ID, PendingDocUpdate, USERDATA_TABLE_NAMES, UserdataTableName,
    WORKSPACE_DB_TABLE_NAMES, WorkspaceDb, WorkspaceDbTableName,
};
use anyhow::{Context as _, Result, anyhow};
use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};

use crate::StoredDocs;

use super::{
    DesktopDocStore, DocHydrationState, LoadedWorkspace, load_workspace,
    mutations::{adopt_client_if_required, merge_into_replica, sync_entry_links},
    populate_note_and_surface_ids,
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};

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
        let mut users: BTreeMap<_, _> = merged
            .extract_if(.., |id, _| id.starts_with("userdata$"))
            .collect();
        let userdata = USERDATA_TABLE_NAMES
            .iter()
            .copied()
            .filter_map(|table| {
                let ids = [LOCAL_USER_ID, "local-user"].map(|u| table.local_doc_id(u));
                let suffix = format!("${}", table.as_str());
                let key = ids
                    .into_iter()
                    .find(|id| users.contains_key(id))
                    .or_else(|| {
                        users
                            .keys()
                            .find(|id| {
                                table == UserdataTableName::Settings && id.ends_with(&suffix)
                            })
                            .cloned()
                    })?;
                users.remove(&key).map(|bytes| (table, key, bytes))
            })
            .collect();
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
            if *table == UserdataTableName::Favorite {
                db.load_favorite_table(doc_id, bytes)?;
            } else {
                db.load_userdata_table(*table, bytes)?;
            }
        }
        Ok(db)
    }

    /// A session that holds the root, the tables, and every page.
    fn session(&self, space_id: &str, now_ms: i64) -> Result<WorkspaceSession> {
        let client_id = try_random_client_id()?;
        let db = self.workspace_db(space_id, client_id)?;
        let mut session =
            WorkspaceSession::from_local_workspace_db(db, client_id, HostKind::Web, now_ms)?;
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
            merged
                .pages
                .insert(id.clone(), entry.session.encode_update_v1()?);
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
            let mut session = merged.session(&space_id, now_ms)?;
            session.enqueue_pending_persist_updates(merged.updates(&space_id));
            for row in &self.folder_rows {
                session.upsert_folder_row(row, now_ms)?;
            }
            for entry in self.docs.values() {
                if let Some(date) = &entry.meta.journal_date {
                    session.set_doc_journal_date(&entry.meta.id, date.as_str(), now_ms)?;
                }
                session.set_document_tags(&entry.meta.id, &entry.meta.tags, now_ms)?;
            }
            return Ok(session);
        };
        let merged = MergedWorkspace::decode(&space_id, stored, merge)?;
        let client_id = try_random_client_id()?;
        let LoadedWorkspace {
            directory,
            docs,
            folder_rows,
        } = load_workspace(merged.workspace_db(&space_id, client_id)?, client_id)?;
        self.directory = directory;
        self.docs = docs;
        self.folder_rows = folder_rows;
        for (id, bytes) in &merged.pages {
            if self.docs.contains_key(id) {
                self.hydrate_doc(id, Some(bytes.clone()))
                    .map_err(|err| anyhow!(err))?;
            }
        }
        self.reindex_all();
        merged.session(&space_id, now_ms)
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
        if let Some(entry) = self.docs.get_mut(doc_id) {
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
        let Some(bytes) = bytes else {
            entry.hydration = DocHydrationState::DocumentLoading;
            return Err(format!("DocumentLoading: `{doc_id}` has no local data"));
        };
        if !bytes.is_empty() && bytes.as_slice() != [0, 0] {
            entry
                .session
                .apply_remote_update_v1(&bytes)
                .map_err(|e| format!("failed to apply CRDT update for `{doc_id}`: {e}"))?;
            adopt_client_if_required(&mut entry.session);
        }
        let snap = entry
            .session
            .read_page_snapshot()
            .map_err(|e| format!("failed to read page snapshot for `{doc_id}`: {e}"))?;
        populate_note_and_surface_ids(entry, &snap);
        let summary_filled = entry.meta.summary.is_empty();
        if summary_filled {
            entry.meta.summary = snapshot_summary(&snap);
        }
        entry.snapshot = snap;
        entry.revision = entry.session.revision();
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

    /// Apply a Yjs V1 update originated by a mounted `Entity<PlaygroundView>` into the shared doc
    /// and queue it for the connected session.
    pub fn apply_remote_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        if !self.merge_doc_update(doc_id, update) {
            return false;
        }
        self.enqueue_doc_update(doc_id, update.to_vec());
        true
    }

    /// Merge a Yjs V1 update that another writer of the workspace already stored, such as
    /// another window of the app. The session of this store does not write the update. When
    /// the update adds to the document, the next write of the document carries its complete
    /// state, so the session never holds an edit without the update under it.
    pub fn apply_stored_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        let state = |store: &Self| {
            let entry = store.docs.get(doc_id)?;
            entry.session.encode_state_vector_v1().ok()
        };
        let before = state(self);
        if !self.merge_doc_update(doc_id, update) {
            return false;
        }
        if state(self) != before {
            self.forget_writer_started(doc_id);
        }
        if let Some(entry) = self.docs.get_mut(doc_id) {
            let summary = snapshot_summary(&entry.snapshot);
            if entry.meta.summary != summary {
                entry.meta.summary = summary;
                self.touch_meta();
            }
        }
        true
    }

    /// Merge the committed metadata and pages into the local writer and its UI projection.
    pub(crate) fn merge_stored_workspace(
        &mut self,
        session: &mut WorkspaceSession,
        changed: BTreeMap<String, Option<Vec<u8>>>,
        deleted: &mut BTreeSet<String>,
    ) -> bool {
        let mut metadata_changed = false;
        let mut pages_changed = false;
        for (id, update) in changed {
            let mut directory = session.directory().lock_directory();
            let db = directory.db_mut();
            let root = id == db.space_id();
            let table = db.table_doc_id(&id);
            if let Some(update) = update {
                if root {
                    metadata_changed |= db.apply_remote_root_update(&update).is_ok();
                } else if let Some(table) = table {
                    metadata_changed |= db.load_table_doc(table, &update).is_ok();
                } else {
                    drop(directory);
                    if let Ok(client_id) = try_random_client_id()
                        && let Ok(mut page) = PageDocSession::new(&id, client_id)
                        && merge_into_replica(&mut page, &update)
                        && session
                            .doc_update_v1(&id)
                            .is_none_or(|local| merge_into_replica(&mut page, &local))
                    {
                        session.register_loaded_doc(id.clone(), page);
                        pages_changed |= self.apply_stored_doc_update(&id, &update);
                    }
                }
            } else if !root && table.is_none() {
                deleted.insert(id.clone());
                pages_changed |= self.docs.remove(&id).is_some();
                self.link_graph.remove_doc(&id);
            }
        }
        if metadata_changed {
            if let Err(error) = self.project_stored_workspace(session, deleted) {
                eprintln!("AFFiNE could not update workspace metadata: {error:#}");
            }
        } else if pages_changed {
            self.folder_rows
                .retain(|row| row.folder_type != "doc" || !deleted.contains(&row.data));
            self.folders_changed();
        }
        metadata_changed || pages_changed
    }

    fn project_stored_workspace(
        &mut self,
        session: &WorkspaceSession,
        deleted: &BTreeSet<String>,
    ) -> Result<()> {
        let metadata = MergedWorkspace::encode_metadata(session.directory().lock_directory().db())?;
        let client_id = try_random_client_id()?;
        let LoadedWorkspace {
            directory,
            mut docs,
            folder_rows,
        } = load_workspace(
            metadata.workspace_db(session.space_id(), client_id)?,
            client_id,
        )?;
        docs.retain(|id, _| !deleted.contains(id));
        let mut moved_to_or_from_trash = Vec::new();
        for (id, loaded) in &mut docs {
            if let Some(mut entry) = self.docs.remove(id) {
                if entry.meta.trashed != loaded.meta.trashed {
                    moved_to_or_from_trash.push(id.clone());
                }
                loaded.meta.summary = std::mem::take(&mut entry.meta.summary);
                loaded.meta.outgoing_refs = std::mem::take(&mut entry.meta.outgoing_refs);
                std::mem::swap(&mut loaded.meta, &mut entry.meta);
                *loaded = entry;
            }
        }
        for id in self.docs.keys() {
            self.link_graph.remove_doc(id);
        }
        self.directory = directory;
        self.docs = docs;
        self.folder_rows = folder_rows;
        self.folder_rows
            .retain(|row| row.folder_type != "doc" || !deleted.contains(&row.data));
        for id in moved_to_or_from_trash {
            self.index_doc_links(&id);
        }
        let to_hydrate: Vec<_> = self
            .docs
            .iter()
            .filter(|(_, entry)| !entry.is_hydrated())
            .map(|(id, _)| id.clone())
            .collect();
        for id in to_hydrate {
            if let Some(update) = session.doc_update_v1(&id) {
                let _ = self.apply_stored_doc_update(&id, &update);
            }
        }
        self.load_navigation();
        self.sync_active_workspace_name_from_root();
        self.folders_changed();
        Ok(())
    }

    fn merge_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        if update.is_empty() {
            return false;
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        if !merge_into_replica(&mut entry.session, update) {
            return false;
        }
        let mut title_changed = false;
        let mut refs_changed = false;
        let snap_edges = if let Ok(snap) = entry.session.read_page_snapshot() {
            populate_note_and_surface_ids(entry, &snap);
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
                && entry.meta.title != title.plain
            {
                entry.meta.title = title.plain.clone();
                title_changed = true;
            }
            entry.snapshot = snap;
            let (changed, edges) = sync_entry_links(entry);
            refs_changed = changed;
            Some(edges)
        } else {
            None
        };
        entry.revision = entry.session.revision();
        entry.hydration = DocHydrationState::Hydrated;
        let trashed = entry.meta.trashed;
        let rev = entry.revision;
        if let Some(edges) = snap_edges {
            self.update_link_graph(doc_id, edges, trashed, rev, refs_changed);
        }
        if title_changed || refs_changed {
            self.touch_meta();
        }
        true
    }

    /// Apply a full Yjs V1 snapshot produced by a committed history restore without
    /// re-enqueueing it to the local push queue. Reuses `merge_into_replica` so the
    /// replica adopts a writable client ID and refreshes snapshot, revision, title
    /// (including empty titles), summary, note/surface IDs, and backlinks.
    pub(crate) fn apply_restored_doc_state(&mut self, doc_id: &str, full_update_v1: &[u8]) -> bool {
        if full_update_v1.is_empty() {
            return false;
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        if !merge_into_replica(&mut entry.session, full_update_v1) {
            return false;
        }
        let mut refs_changed = false;
        let snap_edges = if let Ok(snap) = entry.session.read_page_snapshot() {
            populate_note_and_surface_ids(entry, &snap);
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
            {
                entry.meta.title = title.plain.clone();
            }
            entry.meta.summary = snapshot_summary(&snap);
            entry.snapshot = snap;
            let (changed, edges) = sync_entry_links(entry);
            refs_changed = changed;
            Some(edges)
        } else {
            None
        };
        entry.revision = entry.session.revision();
        entry.hydration = DocHydrationState::Hydrated;
        let trashed = entry.meta.trashed;
        let rev = entry.revision;
        if let Some(edges) = snap_edges {
            self.update_link_graph(doc_id, edges, trashed, rev, refs_changed);
        }
        self.touch_meta();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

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
            .session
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
            .session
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
            .snapshot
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
            .session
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
            .session
            .inner_mut() = broken;
        assert!(
            store
                .get_doc(&src_id)
                .expect("src")
                .session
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
}

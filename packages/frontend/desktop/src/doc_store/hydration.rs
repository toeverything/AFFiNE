//! Hydration of stored workspaces and updates to live document replicas.

use std::collections::{BTreeMap, BTreeSet};

use affine_client::{HostKind, WorkspaceSession};
use affine_store::workspace_db::{
    LOCAL_USER_ID, PendingDocUpdate, TableDocId, USERDATA_TABLE_NAMES, UserdataTableName,
    WORKSPACE_DB_TABLE_NAMES, WorkspaceDb, WorkspaceDbTableName,
};
use anyhow::{Context as _, Result, anyhow};
use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};

use crate::StoredDocs;

use super::{
    DesktopDocStore, DocHydrationState, WorkspaceKind,
    load::{
        LoadedWorkspaceMetadata, WorkspaceMetadataProjection, has_deferred_session_doc,
        hydrated_doc_entry, load_workspace_metadata, project_doc_properties_into,
        project_favorites_into, read_folder_rows, read_workspace_metadata,
        record_deferred_session_docs, remove_deferred_session_doc,
        take_deferred_session_doc_revision, unhydrated_doc_entry, upsert_deferred_session_doc,
    },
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
            let mut session = merged.session_with_pages(&space_id, now_ms)?;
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
        let mut merged = MergedWorkspace::decode(&space_id, stored, merge)?;
        let client_id = try_random_client_id()?;
        let LoadedWorkspaceMetadata {
            directory,
            docs: metas,
            folder_rows,
        } = load_workspace_metadata(merged.workspace_db(&space_id, client_id)?)?;
        let mut docs = BTreeMap::new();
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
        let now = self.writer_now();
        if let Some(result) = self.with_session(now, |session| Ok(session.doc_update_v1(doc_id))) {
            let bytes =
                result.map_err(|e| format!("failed to read session doc `{doc_id}`: {e}"))?;
            if bytes.is_some() || self.active_workspace().kind == WorkspaceKind::Cloud {
                return self.hydrate_doc(doc_id, bytes);
            }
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
        let Ok(base) = entry.session.encode_update_v1() else {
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

    /// Apply a Yjs V1 update originated by a mounted `Entity<PlaygroundView>` into the shared doc
    /// and queue it for the connected session.
    pub fn apply_remote_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        if update.is_empty() {
            return false;
        }
        self.ensure_local_session_doc_loaded(doc_id);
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
        let mut root_changed = false;
        let mut folders_changed = false;
        let mut doc_properties_changed = false;
        let mut favorites_changed = false;
        let mut other_table_changed = false;
        let mut pages_changed = false;
        let mut directory_synced = {
            let session_dir = session.directory().lock_directory();
            let sdb = session_dir.db();
            let ldb = self.directory.db();
            ldb.space_id() == sdb.space_id()
                && ldb.user_id() == sdb.user_id()
                && ldb.root().is_meta_initialized()
        };
        for (id, update) in changed {
            let mut directory = session.directory().lock_directory();
            let db = directory.db_mut();
            let root = id == db.space_id();
            let table = db.table_doc_id(&id);
            if let Some(update) = update {
                if root {
                    if db.apply_remote_root_update(&update).is_ok() {
                        root_changed = true;
                        if directory_synced {
                            directory_synced = self
                                .directory
                                .db_mut()
                                .apply_remote_root_update(&update)
                                .is_ok();
                        }
                    }
                } else if let Some(table) = table {
                    if db.load_table_doc(table, &update).is_ok() {
                        match table {
                            TableDocId::Db(WorkspaceDbTableName::Folders) => {
                                folders_changed = true;
                            }
                            TableDocId::Db(WorkspaceDbTableName::DocProperties) => {
                                doc_properties_changed = true;
                            }
                            TableDocId::Userdata(UserdataTableName::Favorite) => {
                                favorites_changed = true;
                            }
                            _ => {
                                other_table_changed = true;
                            }
                        }
                        if directory_synced {
                            directory_synced = self
                                .directory
                                .db_mut()
                                .load_table_doc(table, &update)
                                .is_ok();
                        }
                    }
                } else {
                    drop(directory);
                    if !session.is_doc_loaded(&id) && self.docs.contains_key(&id) {
                        if self.apply_stored_doc_update(&id, &update) {
                            pages_changed = true;
                            if let Some(entry) = self.docs.get(&id) {
                                let shared_dir = session.directory().shared_directory();
                                upsert_deferred_session_doc(
                                    session.client_id(),
                                    &shared_dir,
                                    id.clone(),
                                    entry.revision,
                                );
                            }
                        }
                    } else if let Ok(client_id) = try_random_client_id()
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
                drop(directory);
                let shared_dir = session.directory().shared_directory();
                remove_deferred_session_doc(session.client_id(), &shared_dir, &id);
                deleted.insert(id.clone());
                pages_changed |= self.docs.remove(&id).is_some();
                self.link_graph.remove_doc(&id);
            }
        }
        let table_changed =
            folders_changed || doc_properties_changed || favorites_changed || other_table_changed;
        let metadata_changed = root_changed || table_changed;
        if root_changed || (table_changed && !directory_synced) {
            if let Err(error) = self.project_stored_workspace(session, deleted, directory_synced) {
                eprintln!("AFFiNE could not update workspace metadata: {error:#}");
            }
        } else if table_changed {
            let result: Result<()> = (|| {
                let session_dir = session.directory().lock_directory();
                let db = session_dir.db();
                if folders_changed {
                    self.folder_rows = read_folder_rows(db)?;
                }
                if doc_properties_changed {
                    project_doc_properties_into(db, &mut self.docs)?;
                }
                if favorites_changed || doc_properties_changed {
                    project_favorites_into(db, &mut self.docs);
                }
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("AFFiNE could not update workspace metadata: {error:#}");
            } else {
                self.folder_rows
                    .retain(|row| row.folder_type != "doc" || !deleted.contains(&row.data));
                self.derived.properties_key.set(None);
                self.folders_changed();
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
        directory_synced: bool,
    ) -> Result<()> {
        let (rebuilt_directory, metas, folder_rows) = if directory_synced {
            let session_dir = session.directory().lock_directory();
            let WorkspaceMetadataProjection { docs, folder_rows } =
                read_workspace_metadata(session_dir.db())?;
            (None, docs, folder_rows)
        } else {
            let metadata =
                MergedWorkspace::encode_metadata(session.directory().lock_directory().db())?;
            let client_id = try_random_client_id()?;
            let LoadedWorkspaceMetadata {
                directory,
                docs,
                folder_rows,
            } = load_workspace_metadata(metadata.workspace_db(session.space_id(), client_id)?)?;
            (Some(directory), docs, folder_rows)
        };
        let mut existing_metas = Vec::with_capacity(metas.len());
        let mut docs = BTreeMap::new();
        let mut new_client_id = None;
        for (id, meta) in metas {
            if deleted.contains(&id) {
                continue;
            }
            if self.docs.contains_key(&id) {
                existing_metas.push((id, meta));
            } else {
                let client_id = match new_client_id {
                    Some(cid) => cid,
                    None => {
                        let cid = try_random_client_id()?;
                        new_client_id = Some(cid);
                        cid
                    }
                };
                docs.insert(id, unhydrated_doc_entry(meta, client_id)?);
            }
        }
        let mut moved_to_or_from_trash = Vec::new();
        for (id, mut meta) in existing_metas {
            if let Some(mut entry) = self.docs.remove(&id) {
                if entry.meta.trashed != meta.trashed {
                    moved_to_or_from_trash.push(id.clone());
                }
                meta.summary = std::mem::take(&mut entry.meta.summary);
                meta.outgoing_refs = std::mem::take(&mut entry.meta.outgoing_refs);
                entry.meta = meta;
                docs.insert(id, entry);
            }
        }
        let shared_dir = session.directory().shared_directory();
        for id in self.docs.keys() {
            remove_deferred_session_doc(session.client_id(), &shared_dir, id);
            self.link_graph.remove_doc(id);
        }
        if let Some(directory) = rebuilt_directory {
            self.directory = directory;
        }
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
            .snapshot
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
            .map(|(id, entry)| (id.clone(), entry.session.client_id()))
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
                    entry.session.client_id(),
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
                    .session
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
            .session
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
}

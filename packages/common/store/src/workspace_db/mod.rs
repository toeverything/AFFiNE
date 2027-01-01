mod favorites;
pub mod root_doc;
mod root_doc_page_tags;
mod root_doc_pages;
mod root_doc_readonly;
pub mod share_destinations;
mod table_serde;
pub mod tables;
mod tables_batch;
#[cfg(test)]
use blocksuite_playground_doc::session::any_to_normalized_json;
#[cfg(test)]
#[path = "../../../../../blocksuite/crates/doc/tests/support/yjs.rs"]
mod yjs;

pub use crate::LOCAL_USER_ID;

pub use favorites::{FavoriteKind, FavoritePosition, FavoriteRecord, FavoriteRef};
pub use root_doc::{
    CreatePageOutcome, PageIdSource, PageMetaEntry, RemoteRootApply, WorkspaceRootDoc,
    derive_page_id_for_op, rotate_doc_session_client_if_required,
};
pub use share_destinations::{CollectionFilter, NavigationEdit, WorkspaceCollection, WorkspaceTag};
pub use tables::{
    DELETED_FLAG_KEY, DocCustomPropertyInfoRow, DocIntegrationRefRow, DocPropertiesRow,
    ExplorerIconRow, FavoriteRow, FolderRow, PinnedCollectionRow, SettingsRow, TableDocId,
    USERDATA_TABLE_NAMES, UserdataTableName, WORKSPACE_DB_TABLE_NAMES, WorkspaceDbTableName,
    YjsTableDoc,
};

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::{
    error::{StoreError, StoreResult},
    id_converter::merge_crdt_updates_v1,
};

/// Pending encoded v1 update produced by a local `WorkspaceDb` mutation, ready for host
/// persistence and sync enqueueing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingDocUpdate {
    pub doc_id: String,
    pub update: Vec<u8>,
}

/// Authoritative writer for a single workspace's root document and its 8 metadata Yjs tables
/// (5 `db$` workspace tables + 3 `userdata$` user tables).
pub struct WorkspaceDb {
    space_id: String,
    user_id: String,
    client_id: u64,
    root: WorkspaceRootDoc,
    db_tables: BTreeMap<WorkspaceDbTableName, YjsTableDoc>,
    userdata_tables: BTreeMap<UserdataTableName, YjsTableDoc>,
    userdata_needs_snapshot: BTreeSet<UserdataTableName>,
    pending_updates: Vec<PendingDocUpdate>,
}

impl WorkspaceDb {
    /// Create a fresh in-memory workspace DB coordinator with an uninitialized root document.
    pub fn new(space_id: impl Into<String>, user_id: impl Into<String>, client_id: u64) -> Self {
        Self::with_root(
            WorkspaceRootDoc::new(space_id, client_id),
            user_id,
            client_id,
        )
    }

    /// Wrap a loaded root document with no `db$` or `userdata$` tables yet.
    pub fn with_root(root: WorkspaceRootDoc, user_id: impl Into<String>, client_id: u64) -> Self {
        Self {
            space_id: root.space_id().to_owned(),
            user_id: user_id.into(),
            client_id,
            root,
            db_tables: BTreeMap::new(),
            userdata_tables: BTreeMap::new(),
            userdata_needs_snapshot: BTreeSet::new(),
            pending_updates: Vec::new(),
        }
    }

    /// Load an existing root document snapshot together with any persisted companion `db$` tables
    /// in a single construction step with zero writeback.
    ///
    /// Tables omitted from `initial_db_tables` are treated as confirmed absent in local storage.
    pub fn from_root_update_v1(
        space_id: impl Into<String>,
        user_id: impl Into<String>,
        client_id: u64,
        root_update: &[u8],
        initial_db_tables: &[(WorkspaceDbTableName, &[u8])],
    ) -> StoreResult<Self> {
        let root = WorkspaceRootDoc::from_update_v1(space_id, client_id, root_update)?;
        let mut db = Self::with_root(root, user_id, client_id);
        for &(table, update) in initial_db_tables {
            db.load_db_table(table, update)?;
        }
        Ok(db)
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn root(&self) -> &WorkspaceRootDoc {
        &self.root
    }

    /// Inspect pending local updates queued for persistence and remote sync.
    pub fn pending_updates(&self) -> &[PendingDocUpdate] {
        &self.pending_updates
    }

    /// Drain all pending local updates in FIFO order for host persistence and sync enqueueing.
    pub fn drain_pending_updates(&mut self) -> Vec<PendingDocUpdate> {
        std::mem::take(&mut self.pending_updates)
    }

    /// Queue `update`, written outside this database (such as the first state of a new
    /// document), with the pending updates for host persistence and sync.
    pub fn enqueue_pending_update(&mut self, update: PendingDocUpdate) {
        self.pending_updates.push(update);
    }

    fn record_update(&mut self, doc_id: String, update: Vec<u8>) {
        if !update.is_empty() && update != [0, 0] {
            self.pending_updates
                .push(PendingDocUpdate { doc_id, update });
        }
    }

    /// Apply a remote update to the root document without enqueuing it in `pending_updates`.
    pub fn apply_remote_root_update(&mut self, bytes: &[u8]) -> StoreResult<RemoteRootApply> {
        self.root.apply_remote_update(bytes)
    }

    /// Apply an untrusted remote root update under an explicit integration step budget.
    pub fn apply_remote_root_update_with_budget(
        &mut self,
        bytes: &[u8],
        max_steps: usize,
    ) -> StoreResult<RemoteRootApply> {
        self.root.apply_remote_update_with_budget(bytes, max_steps)
    }

    /// Drain commits retained from a partially committed remote root update that returned `Err`.
    pub fn drain_unclaimed_root_commits(&mut self) -> StoreResult<Vec<y_octo::SessionCommit<()>>> {
        self.root.drain_unclaimed_commits()
    }

    /// Apply a tag or collection edit and record the root update for persistence.
    pub fn edit_navigation(
        &mut self,
        edit: &NavigationEdit,
        now_ms: i64,
    ) -> StoreResult<Option<Vec<u8>>> {
        let update = self.root.edit_workspace_navigation(edit, now_ms)?;
        if let Some(bytes) = &update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(update)
    }

    /// Explicitly initialize `meta.pages = []` for a new local workspace and record the update.
    pub fn initialize_meta(&mut self) -> StoreResult<Option<Vec<u8>>> {
        let update = self.root.initialize_meta()?;
        if let Some(ref bytes) = update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(update)
    }

    /// Atomically create a page in the root doc and record any emitted update.
    pub fn create_page(
        &mut self,
        id_source: PageIdSource<'_>,
        title: &str,
        create_date_ms: i64,
    ) -> StoreResult<CreatePageOutcome> {
        self.create_page_with_dates(id_source, title, create_date_ms, None)
    }

    pub(crate) fn create_page_with_dates(
        &mut self,
        id_source: PageIdSource<'_>,
        title: &str,
        create_date_ms: i64,
        updated_date_ms: Option<i64>,
    ) -> StoreResult<CreatePageOutcome> {
        let outcome =
            self.root
                .create_page_with_dates(id_source, title, create_date_ms, updated_date_ms)?;
        if let Some(ref bytes) = outcome.update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(outcome)
    }

    /// Return `true` when `table` already contains an active or soft-deleted row entry for
    /// `primary_key` (used to distinguish "row was never persisted before crash" from "row exists
    /// and user later cleared or changed a field").
    pub fn has_db_row_entry(
        &self,
        table: WorkspaceDbTableName,
        primary_key: &str,
    ) -> StoreResult<bool> {
        let Some(doc) = self.db_tables.get(&table) else {
            return Ok(false);
        };
        Ok(doc.get_raw_row(primary_key).is_some() || doc.is_soft_deleted(primary_key)?)
    }

    /// Rename a page in the root doc and record any emitted update.
    pub fn rename_page(&mut self, page_id: &str, new_title: &str) -> StoreResult<Option<Vec<u8>>> {
        self.edit_page_meta(page_id, Some(new_title), None)
    }

    /// Commit the title and edit time of one page in a single root update.
    pub fn edit_page_meta(
        &mut self,
        page_id: &str,
        title: Option<&str>,
        updated_date_ms: Option<i64>,
    ) -> StoreResult<Option<Vec<u8>>> {
        let update = self.root.edit_page_meta(page_id, title, updated_date_ms)?;
        if let Some(ref bytes) = update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(update)
    }

    /// Update only `createDate` on a page in the root doc and record any emitted update.
    pub fn set_page_create_date(
        &mut self,
        page_id: &str,
        create_date_ms: i64,
    ) -> StoreResult<Option<Vec<u8>>> {
        let update = self.root.set_page_create_date(page_id, create_date_ms)?;
        if let Some(ref bytes) = update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(update)
    }

    /// Set the tag set of a page in the root doc and record any emitted update.
    pub fn set_page_tags(
        &mut self,
        page_id: &str,
        tags: &[String],
    ) -> StoreResult<Option<Vec<u8>>> {
        let update = self.root.set_page_tags(page_id, tags)?;
        if let Some(ref bytes) = update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(update)
    }

    /// Soft-delete a page in the root doc and record any emitted update.
    pub fn trash_page(
        &mut self,
        page_id: &str,
        trash_date_ms: i64,
    ) -> StoreResult<Option<Vec<u8>>> {
        let update = self.root.trash_page(page_id, trash_date_ms)?;
        if let Some(ref bytes) = update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(update)
    }

    /// Restore a trashed page in the root doc and record any emitted update.
    pub fn restore_page(&mut self, page_id: &str) -> StoreResult<Option<Vec<u8>>> {
        let update = self.root.restore_page(page_id)?;
        if let Some(ref bytes) = update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(update)
    }

    /// Permanently delete a page from the root doc and record any emitted update.
    pub fn delete_page(&mut self, page_id: &str) -> StoreResult<Option<Vec<u8>>> {
        let update = self.root.delete_page(page_id)?;
        if let Some(ref bytes) = update {
            self.record_update(self.space_id.clone(), bytes.clone());
        }
        Ok(update)
    }

    /// Load or CRDT-merge a workspace `db$` table document from encoded v1 bytes.
    ///
    /// If local writes occurred before the snapshot arrived, merges via CRDT `apply_update_v1`
    /// instead of overwriting and losing local mutations.
    pub fn load_db_table(&mut self, table: WorkspaceDbTableName, update: &[u8]) -> StoreResult<()> {
        if let Some(existing) = self.db_tables.get_mut(&table) {
            existing.apply_update_v1(update)?;
        } else {
            let doc = YjsTableDoc::from_update_v1(
                table.local_doc_id(),
                table.primary_key_field(),
                table.known_fields(),
                self.client_id,
                update,
            )?;
            self.db_tables.insert(table, doc);
        }
        Ok(())
    }

    /// Load or CRDT-merge a `userdata$` table document from encoded v1 bytes.
    pub fn load_userdata_table(
        &mut self,
        table: UserdataTableName,
        update: &[u8],
    ) -> StoreResult<()> {
        if let Some(existing) = self.userdata_tables.get_mut(&table) {
            existing.apply_update_v1(update)?;
            return Ok(());
        }
        let doc = YjsTableDoc::from_update_v1(
            table.local_doc_id(&self.user_id),
            table.primary_key_field(),
            table.known_fields(),
            self.client_id,
            update,
        )?;
        self.userdata_tables.insert(table, doc);
        Ok(())
    }

    /// Load or CRDT-merge a stored `userdata$` table document. If `source_doc_id` belongs to
    /// another user, the first write emits a full snapshot under this user's document ID.
    pub fn load_userdata_table_from(
        &mut self,
        table: UserdataTableName,
        source_doc_id: &str,
        update: &[u8],
    ) -> StoreResult<()> {
        self.load_userdata_table(table, update)?;
        if source_doc_id != table.local_doc_id(&self.user_id) {
            self.userdata_needs_snapshot.insert(table);
        } else {
            self.userdata_needs_snapshot.remove(&table);
        }
        Ok(())
    }

    /// Merge a remote update into the current user's `userdata$` table and return a snapshot if
    /// this is the first write after loading a fallback document.
    pub fn merge_remote_userdata_table(
        &mut self,
        table: UserdataTableName,
        update: &[u8],
    ) -> StoreResult<Option<Vec<u8>>> {
        self.load_userdata_table(table, update)?;
        self.take_userdata_snapshot(table)
    }

    /// Merge an untrusted remote update into the current user's `userdata$` table under an
    /// explicit integration step budget, returning any committed prefix on error.
    pub fn merge_remote_userdata_table_with_budget(
        &mut self,
        table: UserdataTableName,
        update: &[u8],
        max_steps: usize,
    ) -> Result<Option<Vec<u8>>, (StoreError, Option<Vec<u8>>)> {
        let res = self
            .userdata_table_mut(table)
            .apply_remote_update_v1_with_budget(update, max_steps);
        match res {
            Ok(()) => self
                .take_userdata_snapshot(table)
                .map_err(|err| (err, None)),
            Err((err, partial)) => {
                let persist = if partial.is_some() {
                    self.take_userdata_snapshot(table)
                        .ok()
                        .flatten()
                        .or(partial)
                } else {
                    None
                };
                Err((err, persist))
            }
        }
    }

    pub(crate) fn take_userdata_snapshot(
        &mut self,
        table: UserdataTableName,
    ) -> StoreResult<Option<Vec<u8>>> {
        if !self.userdata_needs_snapshot.contains(&table) {
            return Ok(None);
        }
        let Some(doc) = self.userdata_table(table) else {
            return Ok(None);
        };
        let snapshot = doc.encode_update_v1()?;
        self.userdata_needs_snapshot.remove(&table);
        Ok(Some(snapshot))
    }

    /// Upsert a row in a `db$` table and record the emitted update in `pending_updates`.
    pub fn upsert_db_row<T: Serialize>(
        &mut self,
        table: WorkspaceDbTableName,
        row: &T,
    ) -> StoreResult<Vec<u8>> {
        let doc_id = table.local_doc_id();
        let diff = self.db_table_mut(table).upsert_row(row)?;
        self.record_update(doc_id, diff.clone());
        Ok(diff)
    }

    /// Upsert multiple rows in a `db$` table in a single CRDT transaction and record the emitted
    /// update in `pending_updates`.
    pub fn upsert_db_rows<T: Serialize>(
        &mut self,
        table: WorkspaceDbTableName,
        rows: &[T],
    ) -> StoreResult<Vec<u8>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let doc_id = table.local_doc_id();
        let diff = self.db_table_mut(table).upsert_rows(rows)?;
        self.record_update(doc_id, diff.clone());
        Ok(diff)
    }

    /// Upsert a row and patch its neighbors. Queue the same update that the caller pushes.
    pub fn upsert_db_row_with_patches<'a, T: Serialize>(
        &mut self,
        table: WorkspaceDbTableName,
        row: &T,
        patches: impl IntoIterator<Item = (&'a str, &'a [(&'a str, Option<JsonValue>)])>,
    ) -> StoreResult<Vec<u8>> {
        let doc_id = table.local_doc_id();
        let table = self.db_table_mut(table);
        let inserted = table.upsert_row(row)?;
        let patched = table.patch_rows_fields(patches).inspect_err(|_| {
            self.record_update(doc_id.clone(), inserted.clone());
        })?;
        let update = if let Some(patched) = patched {
            merge_crdt_updates_v1(&[&inserted, &patched]).inspect_err(|_| {
                self.record_update(doc_id.clone(), inserted.clone());
                self.record_update(doc_id.clone(), patched.clone());
            })?
        } else {
            inserted
        };
        self.record_update(doc_id, update.clone());
        Ok(update)
    }

    /// Partially patch fields on an existing non-deleted `db$` row and record any emitted update.
    pub fn patch_db_row_fields(
        &mut self,
        table: WorkspaceDbTableName,
        primary_key: &str,
        patches: &[(&str, Option<JsonValue>)],
    ) -> StoreResult<Option<Vec<u8>>> {
        self.patch_db_rows_fields(table, [(primary_key, patches)])
    }

    /// Patch existing rows in one table transaction and record its update.
    pub fn patch_db_rows_fields<'a>(
        &mut self,
        table: WorkspaceDbTableName,
        rows: impl IntoIterator<Item = (&'a str, &'a [(&'a str, Option<JsonValue>)])>,
    ) -> StoreResult<Option<Vec<u8>>> {
        let doc_id = table.local_doc_id();
        let diff = self.db_table_mut(table).patch_rows_fields(rows)?;
        if let Some(ref bytes) = diff {
            self.record_update(doc_id, bytes.clone());
        }
        Ok(diff)
    }

    /// Soft-delete a row in a `db$` table and record any emitted update.
    pub fn soft_delete_db_row(
        &mut self,
        table: WorkspaceDbTableName,
        primary_key: &str,
    ) -> StoreResult<Option<Vec<u8>>> {
        let doc_id = table.local_doc_id();
        let diff = self.db_table_mut(table).soft_delete(primary_key)?;
        if let Some(ref bytes) = diff {
            self.record_update(doc_id, bytes.clone());
        }
        Ok(diff)
    }

    /// Upsert a row in a `userdata$` table and record the emitted update.
    pub fn upsert_userdata_row<T: Serialize>(
        &mut self,
        table: UserdataTableName,
        row: &T,
    ) -> StoreResult<Vec<u8>> {
        let doc_id = table.local_doc_id(&self.user_id);
        let diff = self.userdata_table_mut(table).upsert_row(row)?;
        let update = self.take_userdata_snapshot(table)?.unwrap_or(diff);
        self.record_update(doc_id, update.clone());
        Ok(update)
    }

    /// Partially patch fields on an existing non-deleted `userdata$` row and record any update.
    pub fn patch_userdata_row_fields(
        &mut self,
        table: UserdataTableName,
        primary_key: &str,
        patches: &[(&str, Option<JsonValue>)],
    ) -> StoreResult<Option<Vec<u8>>> {
        let doc_id = table.local_doc_id(&self.user_id);
        let Some(diff) = self
            .userdata_table_mut(table)
            .patch_row_fields(primary_key, patches)?
        else {
            return Ok(None);
        };
        let update = self.take_userdata_snapshot(table)?.unwrap_or(diff);
        self.record_update(doc_id, update.clone());
        Ok(Some(update))
    }

    /// Soft-delete a row in a `userdata$` table and record any emitted update.
    pub fn soft_delete_userdata_row(
        &mut self,
        table: UserdataTableName,
        primary_key: &str,
    ) -> StoreResult<Option<Vec<u8>>> {
        let doc_id = table.local_doc_id(&self.user_id);
        let Some(diff) = self.userdata_table_mut(table).soft_delete(primary_key)? else {
            return Ok(None);
        };
        let update = self.take_userdata_snapshot(table)?.unwrap_or(diff);
        self.record_update(doc_id, update.clone());
        Ok(Some(update))
    }

    /// The table document `doc_id` names when it is a `db$` table or a `userdata$` table of
    /// this user.
    pub fn table_doc_id(&self, doc_id: &str) -> Option<TableDocId> {
        TableDocId::parse(doc_id, &self.user_id)
    }

    /// Access a loaded `db$` or `userdata$` table without creating or mutating it.
    pub fn table_doc(&self, table: TableDocId) -> Option<&YjsTableDoc> {
        match table {
            TableDocId::Db(table) => self.db_table(table),
            TableDocId::Userdata(table) => self.userdata_table(table),
        }
    }

    /// Load or CRDT-merge a `db$` or `userdata$` table document from encoded v1 bytes.
    pub fn load_table_doc(&mut self, table: TableDocId, update: &[u8]) -> StoreResult<()> {
        match table {
            TableDocId::Db(table) => self.load_db_table(table, update),
            TableDocId::Userdata(table) => self.load_userdata_table(table, update),
        }
    }

    /// CRDT-merge an untrusted remote `db$` or `userdata$` table update under an explicit
    /// integration step budget, returning any committed prefix on error.
    pub fn load_table_doc_with_budget(
        &mut self,
        table: TableDocId,
        update: &[u8],
        max_steps: usize,
    ) -> Result<(), (StoreError, Option<Vec<u8>>)> {
        match table {
            TableDocId::Db(table) => self
                .db_table_mut(table)
                .apply_remote_update_v1_with_budget(update, max_steps),
            TableDocId::Userdata(table) => self
                .userdata_table_mut(table)
                .apply_remote_update_v1_with_budget(update, max_steps),
        }
    }

    /// The stored IDs from which to load the `userdata$` `table` of this user, in order of
    /// preference: the table of this user, then the table of a local workspace. A workspace that
    /// `0.27.5` created locally keeps its user tables under [`LOCAL_USER_ID`].
    pub fn userdata_load_ids(&self, table: UserdataTableName) -> Vec<String> {
        let mut ids = vec![table.local_doc_id(&self.user_id)];
        if self.user_id != LOCAL_USER_ID {
            ids.push(table.local_doc_id(LOCAL_USER_ID));
        }
        ids
    }

    /// Access a loaded `db$` table without creating or mutating it.
    pub fn db_table(&self, table: WorkspaceDbTableName) -> Option<&YjsTableDoc> {
        self.db_tables.get(&table)
    }

    /// Access or lazily initialize a `db$` table for crate-internal writes.
    pub(crate) fn db_table_mut(&mut self, table: WorkspaceDbTableName) -> &mut YjsTableDoc {
        let client_id = self.client_id;
        self.db_tables.entry(table).or_insert_with(|| {
            YjsTableDoc::new(
                table.local_doc_id(),
                table.primary_key_field(),
                table.known_fields(),
                client_id,
            )
        })
    }

    /// Access a loaded `userdata$` table without creating or mutating it.
    pub fn userdata_table(&self, table: UserdataTableName) -> Option<&YjsTableDoc> {
        self.userdata_tables.get(&table)
    }

    /// Access or lazily initialize a `userdata$` table for crate-internal writes.
    pub(crate) fn userdata_table_mut(&mut self, table: UserdataTableName) -> &mut YjsTableDoc {
        let client_id = self.client_id;
        let doc_id = table.local_doc_id(&self.user_id);
        self.userdata_tables.entry(table).or_insert_with(|| {
            YjsTableDoc::new(
                doc_id,
                table.primary_key_field(),
                table.known_fields(),
                client_id,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn load_db_table_merges_remote_snapshot_without_losing_prior_local_writes() {
        let mut db = WorkspaceDb::new("ws-1", "u1", 1);

        db.upsert_db_row(
            WorkspaceDbTableName::Folders,
            &FolderRow {
                id: "local-folder".into(),
                parent_id: None,
                data: "Local".into(),
                folder_type: "folder".into(),
                index: "a0".into(),
            },
        )
        .unwrap();
        assert_eq!(db.pending_updates().len(), 1);
        assert_eq!(db.pending_updates()[0].doc_id, "db$folders");

        let mut remote = YjsTableDoc::new(
            WorkspaceDbTableName::Folders.local_doc_id(),
            WorkspaceDbTableName::Folders.primary_key_field(),
            WorkspaceDbTableName::Folders.known_fields(),
            2,
        );
        remote
            .upsert_row(&FolderRow {
                id: "remote-folder".into(),
                parent_id: None,
                data: "Remote".into(),
                folder_type: "folder".into(),
                index: "a1".into(),
            })
            .unwrap();
        let remote_bytes = remote.encode_update_v1().unwrap();

        db.load_db_table(WorkspaceDbTableName::Folders, &remote_bytes)
            .unwrap();
        let rows = db
            .db_table(WorkspaceDbTableName::Folders)
            .unwrap()
            .list_rows::<FolderRow>()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r.id == "local-folder"));
        assert!(rows.iter().any(|r| r.id == "remote-folder"));
    }

    #[test]
    fn p4_patch_keeps_soft_deleted_row_deleted_and_does_not_create_missing_row() {
        let mut db = WorkspaceDb::new("ws", "u1", 1);
        db.upsert_db_row(
            WorkspaceDbTableName::Folders,
            &FolderRow {
                id: "f1".into(),
                parent_id: None,
                data: "Alpha".into(),
                folder_type: "folder".into(),
                index: "a0".into(),
            },
        )
        .unwrap();
        db.soft_delete_db_row(WorkspaceDbTableName::Folders, "f1")
            .unwrap();
        let _ = db.drain_pending_updates();

        assert!(
            db.patch_db_row_fields(
                WorkspaceDbTableName::Folders,
                "f1",
                &[("data", Some(json!("Renamed")))],
            )
            .unwrap()
            .is_none()
        );
        assert!(
            db.patch_db_row_fields(
                WorkspaceDbTableName::Folders,
                "never-existed",
                &[("data", Some(json!("Ghost")))],
            )
            .unwrap()
            .is_none()
        );
        assert!(db.pending_updates().is_empty());
        let table = db.db_table(WorkspaceDbTableName::Folders).unwrap();
        assert!(table.get_raw_row("never-existed").is_none());
        assert!(table.is_soft_deleted("f1").unwrap());
    }

    #[test]
    fn load_userdata_table_from_local_user_emits_full_snapshot_on_first_write() {
        let mut local_db = WorkspaceDb::new("ws", LOCAL_USER_ID, 1);
        local_db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "workspace:theme".into(),
                    value: json!({"mode": "dark"}),
                },
            )
            .unwrap();
        local_db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "editor:template-docs".into(),
                    value: json!({"enable": false}),
                },
            )
            .unwrap();
        let local_settings_bytes = local_db
            .userdata_table(UserdataTableName::Settings)
            .unwrap()
            .encode_update_v1()
            .unwrap();

        let mut db = WorkspaceDb::new("ws", "u1", 2);
        let local_source_id = UserdataTableName::Settings.local_doc_id(LOCAL_USER_ID);
        db.load_userdata_table_from(
            UserdataTableName::Settings,
            &local_source_id,
            &local_settings_bytes,
        )
        .unwrap();

        // A no-op patch or delete must not consume the pending snapshot flag.
        assert!(
            db.patch_userdata_row_fields(
                UserdataTableName::Settings,
                "absent-key",
                &[("value", Some(json!(1)))],
            )
            .unwrap()
            .is_none()
        );
        assert!(
            db.soft_delete_userdata_row(UserdataTableName::Settings, "absent-key")
                .unwrap()
                .is_none()
        );
        assert!(db.pending_updates().is_empty());

        // First real edit must emit a full snapshot under u1's doc ID preserving sibling keys.
        let first_update = db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "editor:template-docs".into(),
                    value: json!({"enable": true, "page": "tpl-1"}),
                },
            )
            .unwrap();
        let pending = db.drain_pending_updates();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].doc_id,
            UserdataTableName::Settings.local_doc_id("u1")
        );
        assert_eq!(pending[0].update, first_update);

        let mut cold = WorkspaceDb::new("ws", "u1", 3);
        cold.load_userdata_table_from(
            UserdataTableName::Settings,
            &pending[0].doc_id,
            &pending[0].update,
        )
        .unwrap();
        let settings = cold.userdata_table(UserdataTableName::Settings).unwrap();
        assert_eq!(
            settings
                .get_row::<SettingsRow>("workspace:theme")
                .unwrap()
                .unwrap()
                .value,
            json!({"mode": "dark"})
        );
        assert_eq!(
            settings
                .get_row::<SettingsRow>("editor:template-docs")
                .unwrap()
                .unwrap()
                .value,
            json!({"enable": true, "page": "tpl-1"})
        );

        // Subsequent edits emit incremental diffs instead of re-snapshotting borrowed rows.
        let second_update = db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "editor:extra".into(),
                    value: json!(42),
                },
            )
            .unwrap();
        let full_snapshot = db
            .userdata_table(UserdataTableName::Settings)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        assert!(second_update.len() < full_snapshot.len());
        let mut isolated = WorkspaceDb::new("ws", "u1", 4);
        isolated
            .load_userdata_table(UserdataTableName::Settings, &second_update)
            .unwrap();
        assert!(
            isolated
                .userdata_table(UserdataTableName::Settings)
                .unwrap()
                .get_row::<SettingsRow>("workspace:theme")
                .unwrap()
                .is_none()
        );
        cold.load_userdata_table(UserdataTableName::Settings, &second_update)
            .unwrap();
        assert_eq!(
            cold.userdata_table(UserdataTableName::Settings)
                .unwrap()
                .get_row::<SettingsRow>("editor:extra")
                .unwrap()
                .unwrap()
                .value,
            json!(42)
        );
    }

    #[test]
    fn merge_remote_userdata_table_snapshots_once_after_local_borrow() {
        let mut local_db = WorkspaceDb::new("ws", LOCAL_USER_ID, 1);
        local_db
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "local-ref".into(),
                    integration_type: "readwise".into(),
                    integration_id: "i-local".into(),
                    ref_meta: json!({"origin": "local"}),
                },
            )
            .unwrap();
        let local_bytes = local_db
            .userdata_table(UserdataTableName::DocIntegrationRef)
            .unwrap()
            .encode_update_v1()
            .unwrap();

        let mut remote_db = WorkspaceDb::new("ws", "u1", 2);
        let remote_update = remote_db
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "remote-ref".into(),
                    integration_type: "calendar".into(),
                    integration_id: "i-remote".into(),
                    ref_meta: json!({"origin": "remote"}),
                },
            )
            .unwrap();

        let mut db = WorkspaceDb::new("ws", "u1", 3);
        let local_source_id = UserdataTableName::DocIntegrationRef.local_doc_id(LOCAL_USER_ID);
        db.load_userdata_table_from(
            UserdataTableName::DocIntegrationRef,
            &local_source_id,
            &local_bytes,
        )
        .unwrap();

        let snapshot = db
            .merge_remote_userdata_table(UserdataTableName::DocIntegrationRef, &remote_update)
            .unwrap()
            .expect("first remote merge after LOCAL_USER_ID borrow must emit snapshot");
        assert!(
            db.merge_remote_userdata_table(UserdataTableName::DocIntegrationRef, &remote_update)
                .unwrap()
                .is_none()
        );

        let mut cold = WorkspaceDb::new("ws", "u1", 4);
        cold.load_userdata_table(UserdataTableName::DocIntegrationRef, &snapshot)
            .unwrap();
        let rows = cold
            .userdata_table(UserdataTableName::DocIntegrationRef)
            .unwrap()
            .list_rows::<DocIntegrationRefRow>()
            .unwrap();
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["local-ref", "remote-ref"]);
    }
}

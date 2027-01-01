//! Page tags in `meta.pages`, journal binding and folder placement in the `db$docProperties`
//! and `db$folders` workspace tables, and favorites in the `userdata$<uid>$favorite` table.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};

use affine_store::{
    PushIntent,
    workspace_db::{
        FavoriteKind, FavoritePosition, FavoriteRecord, FavoriteRef, FolderRow,
        PinnedCollectionRow, UserdataTableName, WorkspaceDb, WorkspaceDbTableName,
    },
};

use crate::{
    ClientError, ClientResult,
    doc_sync::driver::is_non_empty_update,
    organize::{FolderDrop, FolderLinkDrop, LinkKind, plan_link_drop},
    session::WorkspaceSession,
};

impl WorkspaceSession {
    /// Edit workspace tag or collection metadata, then queue the root update for sync and storage.
    pub fn edit_workspace_navigation(
        &mut self,
        edit: &affine_store::workspace_db::NavigationEdit,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let update = self
            .directory
            .lock_directory()
            .db_mut()
            .edit_navigation(edit, now_ms)
            .map_err(|err| ClientError::Store(err.to_string()))?;
        if let Some(bytes) = &update {
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes.as_slice(),
                PushIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
        }
        Ok(update.is_some())
    }

    /// Pushes a local `db$*` table delta through the per-document sync coordinator and stamps
    /// the drained directory updates with its watermark for SQLite WAL persistence.
    pub(crate) fn push_db_table_update(
        &mut self,
        table: WorkspaceDbTableName,
        diff: Vec<u8>,
        now_ms: i64,
    ) -> ClientResult<()> {
        if is_non_empty_update(&diff) {
            let wm =
                self.push_local_doc_update(table.local_doc_id(), diff, PushIntent::Update, now_ms)?;
            self.drain_directory_updates_stamped(wm);
        }
        Ok(())
    }

    /// Set the tag set of `doc_id` in `meta.pages` and queue the root update for
    /// the document peer and SQLite WAL. Returns `false` when the tags are unchanged.
    pub fn set_document_tags(
        &mut self,
        doc_id: &str,
        tags: &[String],
        now_ms: i64,
    ) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .set_page_tags(doc_id, tags)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        let Some(bytes) = root_update else {
            return Ok(false);
        };
        let push =
            self.push_local_doc_update(self.space_id.clone(), bytes, PushIntent::Update, now_ms)?;
        self.drain_directory_updates_stamped(push);
        Ok(true)
    }

    /// Update only `createDate` on `doc_id` in `meta.pages` using this session's single
    /// authoritative `client_id`, and queue the root update for sync and SQLite WAL.
    pub fn set_document_create_date(
        &mut self,
        doc_id: &str,
        create_date_ms: i64,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .set_page_create_date(doc_id, create_date_ms)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        let Some(bytes) = root_update else {
            return Ok(false);
        };
        let push =
            self.push_local_doc_update(self.space_id.clone(), bytes, PushIntent::Update, now_ms)?;
        self.drain_directory_updates_stamped(push);
        Ok(true)
    }

    /// Bind `doc_id` to a journal `date` in `db$docProperties` while preserving any existing
    /// properties on that row, and queue the table update for the document peer and SQLite WAL.
    pub fn set_doc_journal_date<'a>(
        &mut self,
        doc_id: &str,
        date: impl Into<Option<&'a str>>,
        now_ms: i64,
    ) -> ClientResult<()> {
        self.set_doc_property(doc_id, "journal", date.into().map(Value::from), now_ms)?;
        Ok(())
    }

    /// Set the page width override and queue the table update for sync and storage.
    pub fn set_doc_page_width(
        &mut self,
        doc_id: &str,
        page_width: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        self.set_doc_property(doc_id, "pageWidth", Some(Value::from(page_width)), now_ms)
    }

    /// Set the document's primary mode and queue the table update for sync and storage.
    pub fn set_doc_primary_mode(
        &mut self,
        doc_id: &str,
        primary_mode: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        self.set_doc_property(
            doc_id,
            "primaryMode",
            Some(Value::from(primary_mode)),
            now_ms,
        )
    }

    /// Set the document's edgeless color theme and queue the table update for sync and storage.
    pub fn set_doc_edgeless_theme(
        &mut self,
        doc_id: &str,
        theme: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        self.set_doc_property(
            doc_id,
            "edgelessColorTheme",
            Some(Value::from(theme)),
            now_ms,
        )
    }

    /// Set whether the document is marked as a template and queue the table update for sync and
    /// storage.
    pub fn set_doc_is_template(
        &mut self,
        doc_id: &str,
        is_template: bool,
        now_ms: i64,
    ) -> ClientResult<bool> {
        self.set_doc_property(doc_id, "isTemplate", Some(Value::from(is_template)), now_ms)
    }

    fn set_doc_property(
        &mut self,
        doc_id: &str,
        field: &str,
        value: Option<Value>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let table = WorkspaceDbTableName::DocProperties;
        let diff = {
            let mut dir = self.directory.lock_directory();
            let db = dir.db_mut();
            if db
                .db_table(table)
                .and_then(|t| t.get_raw_row(doc_id))
                .as_ref()
                .and_then(|row| row.get(field))
                == value.as_ref()
            {
                return Ok(false);
            }
            match db.patch_db_row_fields(table, doc_id, &[(field, value.clone())])? {
                Some(diff) => diff,
                None => match value {
                    Some(value) => db.upsert_db_row(
                        table,
                        &json!({"id": doc_id, "primaryMode": "page", (field): value}),
                    )?,
                    None => return Ok(false),
                },
            }
        };
        self.push_db_table_update(table, diff, now_ms)?;
        Ok(true)
    }

    /// Upsert a folder placement row in `db$folders` and queue the table update for
    /// the document peer and SQLite WAL persistence.
    pub fn upsert_folder_row(&mut self, row: &FolderRow, now_ms: i64) -> ClientResult<()> {
        let diff = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .upsert_db_row(WorkspaceDbTableName::Folders, row)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        self.push_db_table_update(WorkspaceDbTableName::Folders, diff, now_ms)
    }

    /// Move a live folder row and queue all affected indices in one update.
    pub fn move_folder_row(
        &mut self,
        id: &str,
        drop: crate::organize::FolderDrop<'_>,
        now_ms: i64,
    ) -> ClientResult<Option<Vec<FolderRow>>> {
        let table = WorkspaceDbTableName::Folders;
        let (changed, diff) = {
            let mut dir = self.directory.lock_directory();
            let db = dir.db_mut();
            let Some(folders) = db.db_table(table) else {
                return Ok(None);
            };
            let rows = folders.list_rows::<FolderRow>()?;
            let Some(changed) = crate::organize::plan_folder_drop(&rows, id, drop) else {
                return Ok(None);
            };
            if changed.is_empty() {
                return Ok(Some(changed));
            }
            let diff = write_folder_placements(db, &rows, &changed, None)?;
            (changed, diff)
        };
        if let Some(diff) = diff {
            self.push_db_table_update(table, diff, now_ms)?;
        }
        Ok(Some(changed))
    }

    /// Replan a link drop on the live table and require the same destination and link.
    pub fn drop_folder_link(
        &mut self,
        kind: LinkKind,
        target: &str,
        link_id: &str,
        expected: &FolderLinkDrop,
        drop: FolderDrop<'_>,
        now_ms: i64,
    ) -> ClientResult<Option<Vec<FolderRow>>> {
        let table = WorkspaceDbTableName::Folders;
        let (changed, diff) = {
            let mut dir = self.directory.lock_directory();
            let db = dir.db_mut();
            let rows = db
                .db_table(table)
                .map(|folders| folders.list_rows::<FolderRow>())
                .transpose()?
                .unwrap_or_default();
            let Some(plan) = plan_link_drop(&rows, kind, target, link_id, drop) else {
                return Ok(None);
            };
            if plan.parent != expected.parent || plan.existing != expected.existing {
                return Ok(None);
            }
            let insert = if plan.existing.is_none() {
                let Some(row) = plan.rows.iter().find(|row| row.id == link_id) else {
                    return Ok(None);
                };
                Some(row)
            } else {
                None
            };
            let diff = write_folder_placements(db, &rows, &plan.rows, insert)?;
            (plan.rows, diff)
        };
        if let Some(diff) = diff {
            self.push_db_table_update(table, diff, now_ms)?;
        }
        Ok(Some(changed))
    }

    /// The live favorites of this user in display order.
    pub fn favorites(&self) -> Vec<FavoriteRecord> {
        self.directory.lock_directory().db().favorites()
    }

    /// Add `target` to the favorites at `position`, or move it there, and queue the
    /// `userdata$<uid>$favorite` update for sync and storage. Returns `false` when nothing
    /// changed.
    pub fn place_favorite(
        &mut self,
        target: &FavoriteRef,
        position: FavoritePosition<'_>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let diff = self
            .directory
            .lock_directory()
            .db_mut()
            .place_favorite(target, position)?;
        self.push_favorite_update(diff, now_ms)
    }

    /// Remove `target` from the favorites and queue the update for sync and storage. Returns
    /// `false` when it was no favorite.
    pub fn remove_favorite(&mut self, target: &FavoriteRef, now_ms: i64) -> ClientResult<bool> {
        let diff = self
            .directory
            .lock_directory()
            .db_mut()
            .remove_favorite(target)?;
        self.push_favorite_update(diff, now_ms)
    }

    /// Add the document to the top of the favorites or remove it, like `0.27.5`
    /// `FavoriteList.toggle`.
    pub fn set_doc_favorite(
        &mut self,
        doc_id: &str,
        favorite: bool,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let target = FavoriteRef::new(FavoriteKind::Doc, doc_id);
        if favorite == self.is_favorite(&target) {
            return Ok(false);
        }
        if favorite {
            self.place_favorite(&target, FavoritePosition::First, now_ms)
        } else {
            self.remove_favorite(&target, now_ms)
        }
    }

    /// Read whether `doc_id` is a favorite document.
    pub fn is_doc_favorite(&self, doc_id: &str) -> bool {
        self.is_favorite(&FavoriteRef::new(FavoriteKind::Doc, doc_id))
    }

    fn is_favorite(&self, target: &FavoriteRef) -> bool {
        self.directory
            .lock_directory()
            .db()
            .has_favorite(target)
            .unwrap_or(false)
    }

    fn push_favorite_update(&mut self, diff: Option<Vec<u8>>, now_ms: i64) -> ClientResult<bool> {
        let Some(diff) = diff else {
            return Ok(false);
        };
        let wm = self.push_local_doc_update(
            UserdataTableName::Favorite.local_doc_id(&self.user_id),
            diff,
            PushIntent::Update,
            now_ms,
        )?;
        self.drain_directory_updates_stamped(wm);
        Ok(true)
    }

    /// Pin `col_id` in `db$pinnedCollections` and queue the delta for remote sync and SQLite WAL.
    /// Returns `Ok(false)` when `col_id` is already pinned without draining other tables' queues.
    pub fn pin_collection(&mut self, col_id: &str, now_ms: i64) -> ClientResult<bool> {
        let diff = {
            let mut dir = self.directory.lock_directory();
            let mut rows = dir
                .db()
                .db_table(WorkspaceDbTableName::PinnedCollections)
                .and_then(|table| table.list_rows::<PinnedCollectionRow>().ok())
                .unwrap_or_default();
            if rows.iter().any(|row| row.collection_id == col_id) {
                return Ok(false);
            }
            crate::sort_slice_by(&mut rows, |a, b| {
                (&a.index, &a.collection_id).cmp(&(&b.index, &b.collection_id))
            });
            let max_idx = rows.last().map(|row| row.index.as_str());
            let index =
                blocksuite_playground_doc::fractional_index::generate_key_between(max_idx, None)
                    .unwrap_or_else(|_| format!("{}V", max_idx.unwrap_or("a0")));
            dir.db_mut()
                .upsert_db_row(
                    WorkspaceDbTableName::PinnedCollections,
                    &PinnedCollectionRow {
                        collection_id: col_id.to_owned(),
                        index,
                    },
                )
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        self.push_db_table_update(WorkspaceDbTableName::PinnedCollections, diff, now_ms)?;
        Ok(true)
    }

    /// Soft-delete `col_id` from `db$pinnedCollections` and queue the delta for remote sync and
    /// SQLite WAL. Returns `Ok(false)` when absent without draining other tables' queues.
    pub fn unpin_collection(&mut self, col_id: &str, now_ms: i64) -> ClientResult<bool> {
        let diff = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .soft_delete_db_row(WorkspaceDbTableName::PinnedCollections, col_id)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        let Some(bytes) = diff else {
            return Ok(false);
        };
        self.push_db_table_update(WorkspaceDbTableName::PinnedCollections, bytes, now_ms)?;
        Ok(true)
    }

    /// Soft-delete a single row from `db$folders` and queue the table update for sync/WAL.
    pub fn soft_delete_folder_row(&mut self, row_id: &str, now_ms: i64) -> ClientResult<bool> {
        let diff = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .soft_delete_db_row(WorkspaceDbTableName::Folders, row_id)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        let Some(bytes) = diff else {
            return Ok(false);
        };
        self.push_db_table_update(WorkspaceDbTableName::Folders, bytes, now_ms)?;
        Ok(true)
    }

    /// Recursively soft-delete `folder_id` and every descendant folder and doc-placement row
    /// under it in `db$folders`, queueing all resulting CRDT deltas for sync and SQLite WAL.
    pub fn delete_folder_subtree(
        &mut self,
        folder_id: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<String>> {
        let all_rows: Vec<FolderRow> = {
            let dir = self.directory.lock_directory();
            dir.db()
                .db_table(WorkspaceDbTableName::Folders)
                .and_then(|table| table.list_rows::<FolderRow>().ok())
                .unwrap_or_default()
        };
        let target_ids = subtree_row_ids(&all_rows, folder_id);
        let mut deleted = Vec::with_capacity(target_ids.len());
        for row_id in target_ids {
            if self.soft_delete_folder_row(&row_id, now_ms)? {
                deleted.push(row_id);
            }
        }
        Ok(deleted)
    }
}

/// Returns, in table order, the IDs of `folder_id`, of every folder below it, and of every row
/// whose parent is one of those folders. Rows of a type that `0.27.5` does not read stay.
///
/// One pass indexes child folders by `parent_id`, and a walk from `folder_id` visits each folder
/// once, so cycles end and the cost is `O(N log N)` for any tree shape or row order.
fn subtree_row_ids(rows: &[FolderRow], folder_id: &str) -> Vec<String> {
    let mut child_folders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for row in rows {
        if row.folder_type == "folder"
            && let Some(parent_id) = row.parent_id.as_deref()
        {
            child_folders
                .entry(parent_id)
                .or_default()
                .push(row.id.as_str());
        }
    }
    let mut folders = BTreeSet::from([folder_id]);
    let mut pending = vec![folder_id];
    while let Some(parent_id) = pending.pop() {
        for &child_id in child_folders.get(parent_id).into_iter().flatten() {
            if folders.insert(child_id) {
                pending.push(child_id);
            }
        }
    }
    rows.iter()
        .filter(|row| crate::organize::is_organize_type(&row.folder_type))
        .filter(|row| {
            folders.contains(row.id.as_str())
                || row
                    .parent_id
                    .as_deref()
                    .is_some_and(|parent_id| folders.contains(parent_id))
        })
        .map(|row| row.id.clone())
        .collect()
}

fn write_folder_placements(
    db: &mut WorkspaceDb,
    rows: &[FolderRow],
    changed: &[FolderRow],
    insert: Option<&FolderRow>,
) -> ClientResult<Option<Vec<u8>>> {
    let originals: HashMap<_, _> = rows.iter().map(|row| (row.id.as_str(), row)).collect();
    let patches: Vec<_> = changed
        .iter()
        .filter_map(|row| {
            let previous = originals.get(row.id.as_str())?;
            let mut fields = Vec::new();
            if row.parent_id != previous.parent_id {
                fields.push((
                    "parentId",
                    Some(row.parent_id.as_deref().map_or(Value::Null, Value::from)),
                ));
            }
            if row.index != previous.index {
                fields.push(("index", Some(Value::from(row.index.as_str()))));
            }
            Some((row.id.as_str(), fields))
        })
        .collect();
    let table = WorkspaceDbTableName::Folders;
    let patches = patches.iter().map(|(id, fields)| (*id, fields.as_slice()));
    match insert {
        Some(row) => Ok(Some(db.upsert_db_row_with_patches(table, row, patches)?)),
        None => Ok(db.patch_db_rows_fields(table, patches)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "cloud-sync")]
    fn cloud_session(client_id: u64) -> WorkspaceSession {
        let mut session = WorkspaceSession::new(
            "workspace",
            "user",
            client_id,
            crate::HostKind::Native,
            "server",
            "https://example.com",
            1_000,
        )
        .unwrap();
        session
            .bind_document_peer(Box::new(crate::test_peer::MemoryDocumentPeer::default()))
            .unwrap();
        session
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn document_display_properties_stamp_writes_and_skip_equal_values() {
        use crate::{EditorDocMode, session_ops::RowProof};

        let mut session = cloud_session(1);
        let (doc, _) = session
            .create_document("Page", EditorDocMode::Page, None, 1_010)
            .unwrap();
        let id = doc.id.as_str();
        session.drain_stamped_persist_updates();

        type SetProperty = fn(&mut WorkspaceSession, &str, &str, i64) -> ClientResult<bool>;
        let setters: [SetProperty; 3] = [
            WorkspaceSession::set_doc_page_width,
            WorkspaceSession::set_doc_page_width,
            WorkspaceSession::set_doc_primary_mode,
        ];
        let table = WorkspaceDbTableName::DocProperties.local_doc_id();
        for (set, value) in setters
            .into_iter()
            .zip(["fullWidth", "standard", "edgeless"])
        {
            assert!(set(&mut session, id, value, 1_020).unwrap());
            let writes = session.drain_stamped_persist_updates();
            let [(update, stamp)] = writes.as_slice() else {
                panic!("Expected one table update, got {}", writes.len());
            };
            assert_eq!(update.doc_id, table);
            assert!(matches!(stamp.proof, RowProof::Pushed(_)));
            assert!(!set(&mut session, id, value, 1_030).unwrap());
            assert_eq!(session.pending_persist_count(), 0);
        }
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn folder_drop_stamps_changes_skips_noops_and_restores_order_from_updates() {
        use affine_store::workspace_db::WorkspaceDb;

        use crate::{organize::FolderDrop, session_ops::RowProof};

        let mut session = cloud_session(42);
        let table = WorkspaceDbTableName::Folders;
        for mut row in [
            row("first", None, "folder"),
            row("second", None, "folder"),
            row("child", Some("first"), "folder"),
            row("link", Some("first"), "doc"),
            row("existing", Some("second"), "folder"),
        ] {
            row.index = match row.id.as_str() {
                "second" | "link" => "a1",
                _ => "a0",
            }
            .into();
            session.upsert_folder_row(&row, 1_010).unwrap();
        }
        let dir = session.directory().lock_directory();
        let base = dir
            .db()
            .db_table(table)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        drop(dir);
        session.drain_stamped_persist_updates();

        for drop in [
            FolderDrop::Inside("first"),
            FolderDrop::Inside("child"),
            FolderDrop::Before("child"),
        ] {
            assert!(
                session
                    .move_folder_row("first", drop, 1_020)
                    .unwrap()
                    .is_none()
            );
        }
        for drop in [FolderDrop::Before("second"), FolderDrop::After("second")] {
            assert!(
                session
                    .move_folder_row("link", drop, 1_020)
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(session.pending_persist_count(), 0);

        let mut reopened = WorkspaceDb::new("workspace", "user", 43);
        reopened.load_db_table(table, &base).unwrap();
        for (id, drop, parent) in [
            ("link", FolderDrop::Inside("second"), Some("second")),
            ("link", FolderDrop::After("existing"), Some("second")),
            ("link", FolderDrop::Before("existing"), Some("second")),
            ("child", FolderDrop::Before("second"), None),
        ] {
            let changed = session.move_folder_row(id, drop, 1_030).unwrap().unwrap();
            let [result] = changed.as_slice() else {
                panic!("Expected one changed row, got {}", changed.len());
            };
            assert_eq!(result.parent_id.as_deref(), parent);
            let updates = session.drain_stamped_persist_updates();
            let [(update, stamp)] = updates.as_slice() else {
                panic!("Expected one folder update, got {}", updates.len());
            };
            assert_eq!(update.doc_id, table.local_doc_id());
            assert!(matches!(stamp.proof, RowProof::Pushed(_)));
            reopened.load_db_table(table, &update.update).unwrap();
            let folders = reopened.db_table(table).unwrap();
            let stored: FolderRow = folders.get_row(id).unwrap().unwrap();
            assert_eq!(&stored, result);
            let (anchor, before) = match drop {
                FolderDrop::Inside(_) => ("existing", true),
                FolderDrop::Before(anchor) => (anchor, true),
                FolderDrop::After(anchor) => (anchor, false),
                FolderDrop::Tag(_) => unreachable!("the table holds no tag drop"),
            };
            let anchor: FolderRow = folders.get_row(anchor).unwrap().unwrap();
            assert_eq!(stored.index < anchor.index, before);
            assert_eq!(
                session.move_folder_row(id, drop, 1_040).unwrap(),
                Some(Vec::new())
            );
            assert_eq!(session.pending_persist_count(), 0);
        }
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn offline_sibling_ties_emit_one_proven_update_and_keep_outer_rows_and_fields() {
        use affine_store::workspace_db::WorkspaceDb;
        use blocksuite_playground_doc::fractional_index::generate_key_between;

        use crate::{
            organize::{FolderDrop, plan_folder_drop},
            session_ops::RowProof,
        };

        let table = WorkspaceDbTableName::Folders;
        for drop in [FolderDrop::After("A"), FolderDrop::Before("B")] {
            let mut session = cloud_session(42);
            let update_for = |client, id| {
                let mut db = WorkspaceDb::new("workspace", "user", client);
                let mut folder = row(id, None, "folder");
                folder.index = generate_key_between(Some("a0"), None).unwrap();
                assert_eq!(folder.index, "a1");
                let mut data = serde_json::to_value(folder).unwrap();
                data["extra"] = json!(id);
                db.upsert_db_row(table, &data).unwrap()
            };
            let offline = [update_for(43, "A"), update_for(44, "B")];
            for (id, index) in [("left", "a0"), ("right", "a2"), ("C", "a3")] {
                session
                    .upsert_folder_row(
                        &FolderRow {
                            index: index.into(),
                            ..row(id, None, "folder")
                        },
                        1_010,
                    )
                    .unwrap();
            }
            let base = {
                let mut dir = session.directory().lock_directory();
                let db = dir.db_mut();
                for frame in &offline {
                    db.load_db_table(table, frame).unwrap();
                }
                let table = db.db_table(table).unwrap();
                let rows = table.list_rows::<FolderRow>().unwrap();
                assert!(plan_folder_drop(&rows, "C", drop).is_some());
                table.encode_update_v1().unwrap()
            };
            session.drain_stamped_persist_updates();
            let changed = session.move_folder_row("C", drop, 1_020).unwrap().unwrap();
            assert!(
                changed
                    .iter()
                    .all(|row| ["A", "B", "C"].contains(&row.id.as_str()))
            );
            let writes = session.drain_stamped_persist_updates();
            let [(update, stamp)] = writes.as_slice() else {
                panic!("Expected one folder update, got {}", writes.len());
            };
            assert_eq!(update.doc_id, table.local_doc_id());
            assert!(matches!(stamp.proof, RowProof::Pushed(_)));
            let mut peer = WorkspaceDb::new("workspace", "user", 45);
            peer.load_db_table(table, &base).unwrap();
            peer.load_db_table(table, &update.update).unwrap();
            let dir = session.directory().lock_directory();
            for db in [dir.db(), &peer] {
                let folders = db.db_table(table).unwrap();
                let mut rows = folders.list_rows::<FolderRow>().unwrap();
                rows.sort_unstable_by(|a, b| (&a.index, &a.id).cmp(&(&b.index, &b.id)));
                let ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
                assert_eq!(ids, ["left", "A", "C", "B", "right"]);
                assert!(rows.windows(2).all(|pair| pair[0].index < pair[1].index));
                assert_eq!(rows[0].index, "a0");
                assert_eq!(rows[4].index, "a2");
                for id in ["A", "B"] {
                    let stored = folders.get_row::<Value>(id).unwrap().unwrap();
                    assert_eq!(stored["extra"], id);
                }
            }
        }
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn tied_folder_drop_skips_in_place_writes_and_replays_an_insertion() {
        use affine_store::workspace_db::WorkspaceDb;

        use crate::{organize::FolderDrop, session_ops::RowProof};

        let table = WorkspaceDbTableName::Folders;
        let mut session = cloud_session(42);
        for (id, parent, index) in [
            ("parent", None, "a0"),
            ("A", Some("parent"), "a1"),
            ("B", Some("parent"), "a1"),
            ("C", Some("parent"), "a1"),
            ("D", None, "a2"),
        ] {
            session
                .upsert_folder_row(
                    &FolderRow {
                        index: index.into(),
                        ..row(id, parent, "folder")
                    },
                    1_010,
                )
                .unwrap();
        }
        let base = {
            let dir = session.directory().lock_directory();
            dir.db()
                .db_table(table)
                .unwrap()
                .encode_update_v1()
                .unwrap()
        };
        session.drain_stamped_persist_updates();
        for drop in [FolderDrop::After("A"), FolderDrop::Before("C")] {
            assert_eq!(
                session.move_folder_row("B", drop, 1_020).unwrap(),
                Some(vec![])
            );
            assert_eq!(session.pending_persist_count(), 0);
            let dir = session.directory().lock_directory();
            let folders = dir.db().db_table(table).unwrap();
            for id in ["A", "B", "C"] {
                assert_eq!(
                    folders.get_row::<FolderRow>(id).unwrap().unwrap().index,
                    "a1"
                );
            }
        }

        assert!(
            session
                .move_folder_row("D", FolderDrop::After("A"), 1_030)
                .unwrap()
                .is_some()
        );
        let updates = session.drain_stamped_persist_updates();
        let [(update, stamp)] = updates.as_slice() else {
            panic!("Expected one folder update, got {}", updates.len());
        };
        assert_eq!(update.doc_id, table.local_doc_id());
        assert!(matches!(stamp.proof, RowProof::Pushed(_)));

        let mut peer = WorkspaceDb::new("workspace", "user", 43);
        peer.load_db_table(table, &base).unwrap();
        peer.load_db_table(table, &update.update).unwrap();
        let mut rows = peer
            .db_table(table)
            .unwrap()
            .list_rows::<FolderRow>()
            .unwrap();
        rows.retain(|row| row.parent_id.as_deref() == Some("parent"));
        rows.sort_unstable_by(|a, b| (&a.index, &a.id).cmp(&(&b.index, &b.id)));
        assert!(
            rows.iter()
                .map(|row| row.id.as_str())
                .eq(["A", "D", "B", "C"])
        );
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn new_link_between_tied_rows_persists_one_proven_frame_and_preserves_pending_updates() {
        use affine_store::workspace_db::WorkspaceDb;

        use crate::session_ops::RowProof;

        let table = WorkspaceDbTableName::Folders;
        let mut session = cloud_session(42);
        for (id, parent, index) in [
            ("parent", None, "a0"),
            ("A", Some("parent"), "a1"),
            ("B", Some("parent"), "a1"),
        ] {
            session
                .upsert_folder_row(
                    &FolderRow {
                        index: index.into(),
                        ..row(id, parent, "folder")
                    },
                    1_010,
                )
                .unwrap();
        }
        session.drain_stamped_persist_updates();
        let drop = FolderDrop::After("A");
        let (base, previous, expected) = {
            let mut dir = session.directory().lock_directory();
            let db = dir.db_mut();
            let folders = db.db_table(table).unwrap();
            let rows = folders.list_rows::<FolderRow>().unwrap();
            let base = folders.encode_update_v1().unwrap();
            let expected = plan_link_drop(&rows, LinkKind::Doc, "doc-D", "D", drop).unwrap();
            let previous = db
                .upsert_db_row(
                    WorkspaceDbTableName::DocProperties,
                    &json!({"id": "doc-D", "primaryMode": "page"}),
                )
                .unwrap();
            (base, previous, expected)
        };
        assert!(expected.rows.iter().any(|row| row.id != "D"));
        assert!(
            session
                .drop_folder_link(LinkKind::Doc, "doc-D", "D", &expected, drop, 1_020,)
                .unwrap()
                .is_some()
        );

        let writes = session.drain_stamped_persist_updates();
        let [(older, older_stamp), (update, stamp)] = writes.as_slice() else {
            panic!(
                "Expected the previous update and one folder update, got {}",
                writes.len()
            );
        };
        assert_eq!(
            older.doc_id,
            WorkspaceDbTableName::DocProperties.local_doc_id()
        );
        assert_eq!(older.update, previous);
        assert_eq!(older_stamp.proof, RowProof::Unproven);
        assert_eq!(update.doc_id, table.local_doc_id());
        assert!(matches!(stamp.proof, RowProof::Pushed(_)));

        let mut peer = WorkspaceDb::new("workspace", "user", 43);
        peer.load_db_table(table, &base).unwrap();
        peer.load_db_table(table, &update.update).unwrap();
        let mut rows = peer
            .db_table(table)
            .unwrap()
            .list_rows::<FolderRow>()
            .unwrap();
        rows.retain(|row| row.parent_id.as_deref() == Some("parent"));
        rows.sort_unstable_by(|a, b| (&a.index, &a.id).cmp(&(&b.index, &b.id)));
        assert!(rows.iter().map(|row| row.id.as_str()).eq(["A", "D", "B"]));
        assert!(rows.windows(2).all(|pair| pair[0].index < pair[1].index));
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn collection_and_tag_links_create_move_and_remove_with_proven_updates() {
        use affine_store::workspace_db::WorkspaceDb;

        use crate::{
            organize::{FolderDrop, LinkKind, plan_create_link},
            session_ops::RowProof,
        };

        let table = WorkspaceDbTableName::Folders;
        let mut session = cloud_session(42);
        for (id, index) in [("a", "a0"), ("b", "a1")] {
            session
                .upsert_folder_row(
                    &FolderRow {
                        index: index.into(),
                        ..row(id, None, "folder")
                    },
                    1_010,
                )
                .unwrap();
        }
        // A row of a type that this client does not know.
        session
            .upsert_folder_row(
                &FolderRow {
                    data: "doc-9".into(),
                    index: "a0".into(),
                    ..row("unknown", Some("b"), "link")
                },
                1_010,
            )
            .unwrap();
        session.drain_stamped_persist_updates();
        let mut peer = WorkspaceDb::new("workspace", "user", 43);
        let rows = |session: &WorkspaceSession| {
            let dir = session.directory().lock_directory();
            dir.db()
                .db_table(table)
                .unwrap()
                .list_rows::<FolderRow>()
                .unwrap()
        };
        let sync = |session: &mut WorkspaceSession, peer: &mut WorkspaceDb| {
            let updates = session.drain_stamped_persist_updates();
            assert!(!updates.is_empty());
            for (update, stamp) in updates {
                assert_eq!(update.doc_id, table.local_doc_id());
                assert!(matches!(stamp.proof, RowProof::Pushed(_)));
                peer.load_db_table(table, &update.update).unwrap();
            }
        };
        let base = {
            let dir = session.directory().lock_directory();
            dir.db()
                .db_table(table)
                .unwrap()
                .encode_update_v1()
                .unwrap()
        };
        peer.load_db_table(table, &base).unwrap();

        for (id, kind, target) in [
            ("l-col", LinkKind::Collection, "col-1"),
            ("l-tag", LinkKind::Tag, "tag-1"),
        ] {
            let link = plan_create_link(&rows(&session), "a", kind, target, id).unwrap();
            session.upsert_folder_row(&link, 1_020).unwrap();
            sync(&mut session, &mut peer);
        }
        let changed = session
            .move_folder_row("l-col", FolderDrop::Inside("b"), 1_030)
            .unwrap()
            .unwrap();
        assert_eq!(changed[0].parent_id.as_deref(), Some("b"));
        sync(&mut session, &mut peer);
        assert!(session.soft_delete_folder_row("l-tag", 1_040).unwrap());
        sync(&mut session, &mut peer);

        let folders = peer.db_table(table).unwrap();
        let stored: FolderRow = folders.get_row("l-col").unwrap().unwrap();
        assert_eq!(
            (stored.parent_id.as_deref(), stored.folder_type.as_str()),
            (Some("b"), "collection")
        );
        assert!(folders.get_row::<FolderRow>("l-tag").unwrap().is_none());
        let unknown: FolderRow = folders.get_row("unknown").unwrap().unwrap();
        assert_eq!(
            (unknown.folder_type.as_str(), unknown.index.as_str()),
            ("link", "a0")
        );
    }

    fn row(id: &str, parent_id: Option<&str>, folder_type: &str) -> FolderRow {
        FolderRow {
            id: id.into(),
            parent_id: parent_id.map(Into::into),
            data: if folder_type == "doc" { "doc-1" } else { id }.into(),
            folder_type: folder_type.into(),
            index: "a0".into(),
        }
    }

    #[test]
    fn subtree_row_ids_cover_cycles_orphans_repeated_placements_and_unknown_roots() {
        let cases: [(&str, Vec<FolderRow>, &str, &[&str]); 6] = [
            (
                "reverse-ordered chain",
                vec![
                    row("f3", Some("f2"), "folder"),
                    row("l3", Some("f3"), "doc"),
                    row("f2", Some("f1"), "folder"),
                    row("f1", None, "folder"),
                    row("other", None, "folder"),
                ],
                "f1",
                &["f3", "l3", "f2", "f1"],
            ),
            (
                "cycle",
                vec![
                    row("a", Some("b"), "folder"),
                    row("b", Some("a"), "folder"),
                    row("leaf", Some("b"), "doc"),
                ],
                "a",
                &["a", "b", "leaf"],
            ),
            (
                "orphan outside subtree",
                vec![
                    row("root", None, "folder"),
                    row("orphan", Some("missing"), "folder"),
                    row("orphan-leaf", Some("orphan"), "doc"),
                ],
                "root",
                &["root"],
            ),
            (
                "same doc placed in several folders",
                vec![
                    row("p", None, "folder"),
                    row("c1", Some("p"), "folder"),
                    row("c2", Some("p"), "folder"),
                    row("link-1", Some("c1"), "doc"),
                    row("link-2", Some("c2"), "doc"),
                    row("link-out", None, "doc"),
                    row("doc-child", Some("link-1"), "folder"),
                ],
                "p",
                &["p", "c1", "c2", "link-1", "link-2"],
            ),
            (
                "row of an unknown type",
                vec![
                    row("f1", None, "folder"),
                    row("unknown", Some("f1"), "link"),
                    row("l1", Some("f1"), "doc"),
                ],
                "f1",
                &["f1", "l1"],
            ),
            (
                "unknown start id",
                vec![
                    row("f1", None, "folder"),
                    row("stray", Some("ghost"), "doc"),
                ],
                "ghost",
                &["stray"],
            ),
        ];
        for (name, rows, start, expected) in cases {
            assert_eq!(subtree_row_ids(&rows, start), expected, "{name}");
        }
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn is_doc_favorite_matches_favorites_across_legacy_tombstones_and_corrupt_rows() {
        let mut session = cloud_session(77);

        // Legacy fallback from `db$docProperties.favorite == true` before favorite table exists.
        {
            let mut dir = session.directory().lock_directory();
            let db = dir.db_mut();
            db.upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &json!({"id": "doc-legacy", "favorite": true}),
            )
            .unwrap();
            db.upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &json!({"id": "doc-not-fav", "favorite": false}),
            )
            .unwrap();
        }
        assert!(session.is_doc_favorite("doc-legacy"));
        assert!(!session.is_doc_favorite("doc-not-fav"));
        assert!(!session.is_doc_favorite(""));

        // Normal favorite + unfavorite (creates a tombstone row in userdata$user$favorite).
        assert!(session.set_doc_favorite("doc-live", true, 1_100).unwrap());
        assert!(session.set_doc_favorite("doc-tomb", true, 1_110).unwrap());
        assert!(session.set_doc_favorite("doc-tomb", false, 1_120).unwrap());

        // Corrupt rows missing `"index"` or with non-string `"index"`.
        {
            let mut dir = session.directory().lock_directory();
            let db = dir.db_mut();
            db.upsert_userdata_row(
                UserdataTableName::Favorite,
                &json!({"key": "doc:doc-no-idx"}),
            )
            .unwrap();
            db.upsert_userdata_row(
                UserdataTableName::Favorite,
                &json!({"key": "doc:doc-bad-idx", "index": 123}),
            )
            .unwrap();
        }

        let cases = [
            ("doc-legacy", true),
            ("doc-live", true),
            ("doc-tomb", false),
            ("doc-not-fav", false),
            ("doc-no-idx", false),
            ("doc-bad-idx", false),
            ("doc-absent", false),
            ("", false),
        ];
        let listed: BTreeSet<String> = session
            .favorites()
            .into_iter()
            .filter(|rec| rec.target.kind == FavoriteKind::Doc)
            .map(|rec| rec.target.id)
            .collect();
        for (doc_id, expected) in cases {
            assert_eq!(session.is_doc_favorite(doc_id), expected, "doc_id={doc_id}");
            assert_eq!(listed.contains(doc_id), expected, "parity doc_id={doc_id}");
        }
    }
}

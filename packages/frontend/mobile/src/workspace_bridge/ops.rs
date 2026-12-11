//! Authoritative document, journal, favorite, and folder lifecycle mutations on
//! [`MobileWorkspaceBridge`].

use affine_client::{
    ClientError, ClientResult, EditorDocSummary, Origin, WorkspaceSession, domain::PropertyKind,
};
use affine_store::workspace_db::{FavoriteKind, FavoritePosition, FavoriteRef};

use crate::state::{DocMode, MobileAppState, property_kind_wire};

use super::MobileWorkspaceBridge;

impl MobileWorkspaceBridge {
    /// Create a persisted page with copies of the source's block and surface subtrees.
    pub(crate) fn duplicate_document(
        &mut self,
        state: &mut MobileAppState,
        source_id: &str,
        title: &str,
        source: &blocksuite_playground_doc::session::PageDocSession,
        now_ms: i64,
    ) -> ClientResult<bool> {
        use affine_client::{ClientError, EditorDocMode};
        use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};

        let ws_id = self.session.space_id();
        let Some(doc) = state.doc_by_id(source_id).filter(|doc| !doc.trashed) else {
            return Ok(false);
        };
        if !state.can_write_doc(ws_id, source_id) {
            return Ok(false);
        }
        let mode = match doc.primary_mode {
            DocMode::Page => EditorDocMode::Page,
            DocMode::Edgeless => EditorDocMode::Edgeless,
        };
        let store_error =
            |err: blocksuite_playground_doc::DocError| ClientError::Store(err.to_string());
        let actor = try_random_client_id().map_err(|err| ClientError::Store(err.to_string()))?;
        let (summary, pending) = self.session.create_document(title, mode, None, now_ms)?;
        self.session.enqueue_pending_persist_updates(pending);
        let id = summary.id.as_str();

        // Clone on a private writer so a failed copy cannot leave part of the body in the session.
        let cloned = (|| {
            let mut target = PageDocSession::new(id, actor).map_err(store_error)?;
            let base = self
                .session
                .open_document(id)?
                .encode_update_v1()
                .map_err(store_error)?;
            target.apply_remote_update_v1(&base).map_err(store_error)?;
            let mut next = 0;
            target
                .clone_body_blocks_from(
                    source,
                    &mut || {
                        next += 1;
                        format!("copy-{next}")
                    },
                    now_ms.max(0) as u64,
                )
                .map_err(store_error)
        })();
        match cloned {
            Ok(Some(commit)) => {
                if self
                    .session
                    .merge_local_doc_update(id, &commit.update, now_ms)
                    .is_err()
                {
                    // Keep the content in the same WAL flush as the root and skeleton even
                    // when the peer cannot accept the update on this turn.
                    self.session.enqueue_pending_persist_updates(vec![
                        affine_store::workspace_db::PendingDocUpdate {
                            doc_id: id.to_string(),
                            update: commit.update,
                        },
                    ]);
                }
            }
            Ok(None) => {}
            Err(error) => {
                let _ = self.session.delete_document_permanently(id, now_ms);
                return Err(error);
            }
        }
        self.sync_into_state(state, now_ms);
        Ok(true)
    }

    /// Create a document through the authoritative `WorkspaceSession`, enqueue root + page
    /// updates for SQLite WAL flush, optionally place it in `folder_id`, and open it in `state`.
    pub fn create_and_open_document_in_folder(
        &mut self,
        state: &mut MobileAppState,
        title: &str,
        folder_id: Option<&str>,
        intent_id: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<EditorDocSummary> {
        let link_id = folder_id
            .map(|_| crate::state_ops::random_entity_id("l"))
            .transpose()
            .map_err(|err| ClientError::Store(err.to_string()))?;
        let (summary, pending) = self.create_and_open_document(state, title, intent_id, now_ms)?;
        self.session.enqueue_pending_persist_updates(pending);
        if let (Some(fid), Some(link_id)) = (folder_id, link_id) {
            let doc_id = summary.id.as_str().to_string();
            let folder_row = {
                let ws = state.active_workspace_mut();
                let max_idx = ws
                    .folder_rows
                    .iter()
                    .filter(|r| r.parent_id.as_deref() == Some(fid))
                    .map(|r| r.index.as_str())
                    .max();
                let index = blocksuite_playground_doc::fractional_index::generate_key_between(
                    max_idx, None,
                )
                .unwrap_or_else(|_| format!("{}V", max_idx.unwrap_or("a0")));
                let row = affine_store::workspace_db::FolderRow {
                    id: link_id,
                    parent_id: Some(fid.to_string()),
                    data: doc_id.clone(),
                    folder_type: "doc".to_string(),
                    index,
                };
                ws.folder_rows.push(row.clone());
                ws.folder_revision += 1;
                row
            };
            self.session.upsert_folder_row(&folder_row, now_ms)?;
            state.open_doc(
                &doc_id,
                Origin::Placement {
                    link_id: folder_row.id,
                },
            );
        }
        Ok(summary)
    }

    /// Rename `doc_id` authoritatively in `WorkspaceRootDoc` + `PageDocSession` and project into `state`.
    pub fn rename_document(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        new_title: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        self.sync_from_state(state, now_ms)?;
        let changed = self.session.rename_document(doc_id, new_title, now_ms)?;
        if let Some(doc) = state.active_workspace_mut().doc_mut(doc_id) {
            doc.title = new_title.to_string();
        }
        self.sync_into_state(state, now_ms);
        Ok(changed)
    }

    /// Open an existing journal for `date`, restore a trashed journal for `date`, or create a new
    /// journal registered in `WorkspaceRootDoc` + `db$docProperties` and queued for SQLite WAL.
    pub fn open_or_create_journal(
        &mut self,
        state: &mut MobileAppState,
        date: &str,
        now_ms: i64,
    ) -> ClientResult<String> {
        if let Some(existing_id) = state
            .active_workspace()
            .docs()
            .iter()
            .find(|d| !d.trashed && d.journal_date.as_deref() == Some(date))
            .map(|d| d.id.clone())
        {
            self.open_document(state, &existing_id, now_ms)?;
            state.open_doc(&existing_id, Origin::Journal);
            return Ok(existing_id);
        }
        if let Some(trashed_id) = state
            .active_workspace()
            .docs()
            .iter()
            .find(|d| d.trashed && d.journal_date.as_deref() == Some(date))
            .map(|d| d.id.clone())
        {
            let ws_id = state.active_workspace_id().to_string();
            if !state.can_write_doc(&ws_id, &trashed_id) {
                return Ok(String::new());
            }
            self.restore_document(state, &ws_id, &trashed_id, now_ms)?;
            self.open_document(state, &trashed_id, now_ms)?;
            state.open_doc(&trashed_id, Origin::Journal);
            return Ok(trashed_id);
        }
        let locale = state.locale();
        let title = affine_i18n::mobile_journal_title(locale, &date);
        let (summary, pending) = self.create_and_open_document(state, &title, None, now_ms)?;
        let doc_id = summary.id.as_str().to_string();
        self.session.enqueue_pending_persist_updates(pending);
        self.session.set_doc_journal_date(&doc_id, date, now_ms)?;
        if let Some(doc) = state.active_workspace_mut().doc_mut(&doc_id) {
            doc.journal_date = Some(date.to_string());
        }
        state.open_doc(&doc_id, Origin::Journal);
        self.sync_into_state(state, now_ms);
        Ok(doc_id)
    }

    /// Persist a favorite toggle for a document, collection, or tag in the user's favorites table
    /// and mirror into `MobileAppState`.
    pub fn toggle_favorite_target(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        target: &FavoriteRef,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id() {
            return Ok(false);
        }
        let currently = self
            .session
            .directory()
            .lock_directory()
            .db()
            .has_favorite(target)
            .map_err(|err| ClientError::Store(err.to_string()))?;
        let next = !currently;
        let changed = if next {
            self.session
                .place_favorite(target, FavoritePosition::First, now_ms)?
        } else {
            self.session.remove_favorite(target, now_ms)?
        };
        if changed {
            if target.kind == FavoriteKind::Doc
                && state.doc_by_id(&target.id).is_some_and(|d| !d.trashed)
                && let Some(doc) = state.active_workspace_mut().doc_mut(&target.id)
            {
                doc.is_favorite = next;
                doc.clock += 1;
            }
            state
                .active_workspace_mut()
                .set_favorite_records(self.session.favorites());
        }
        Ok(changed)
    }

    /// Persist a favorite toggle in the user’s favorites table and mirror into `MobileAppState`.
    pub fn toggle_favorite(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        self.toggle_favorite_target(
            state,
            ws_id,
            &FavoriteRef::new(FavoriteKind::Doc, doc_id),
            now_ms,
        )
    }

    /// Persist the tag IDs of `doc_id` in `meta.pages` and mirror them into `MobileAppState`.
    pub fn set_doc_tags(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        tags: Vec<String>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id() || !state.doc_by_id(doc_id).is_some_and(|d| !d.trashed)
        {
            return Ok(false);
        }
        self.session.set_document_tags(doc_id, &tags, now_ms)?;
        Ok(state.set_doc_tags_scoped(ws_id, doc_id, tags))
    }

    /// Persist the value of a workspace property of a document in `db$docProperties` and
    /// mirror it into `MobileAppState`.
    pub fn set_doc_property(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        property_id: &str,
        value: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id() || !state.doc_by_id(doc_id).is_some_and(|d| !d.trashed)
        {
            return Ok(false);
        }
        if !self
            .session
            .set_custom_property_value(doc_id, property_id, value, now_ms)?
        {
            return Ok(false);
        }
        Ok(state.set_doc_property_scoped(ws_id, doc_id, property_id, value))
    }

    /// Persist a new workspace property of `kind` named `name` (a free name in the sequence of
    /// `name`) before the other properties in `db$docCustomPropertyInfo`, and mirror it into
    /// `MobileAppState`.
    pub fn create_doc_property(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        kind: PropertyKind,
        name: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id() || !state.can_create_workspace_property() {
            return Ok(false);
        }
        let Some(wire) = property_kind_wire(kind) else {
            return Ok(false);
        };
        let Some(id) = self
            .session
            .create_workspace_property_before(name, wire, now_ms)?
        else {
            return Ok(false);
        };
        let stored = WorkspaceSession::custom_property_definitions(
            self.session.directory().lock_directory().db(),
        )
        .into_iter()
        .find(|row| row.id == id)
        .and_then(|row| row.name)
        .unwrap_or_else(|| name.to_owned());
        Ok(state.insert_doc_property_scoped(ws_id, &id, kind, &stored))
    }

    /// Persist a primary mode in `db$docProperties` and mirror into `MobileAppState`.
    pub fn set_doc_primary_mode(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        mode: DocMode,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id() || !state.doc_by_id(doc_id).is_some_and(|d| !d.trashed)
        {
            return Ok(false);
        }
        self.session
            .set_doc_primary_mode(doc_id, mode.as_str(), now_ms)?;
        Ok(state.set_doc_primary_mode_scoped(ws_id, doc_id, mode))
    }

    /// Remove the journal date of `doc_id` from `db$docProperties` and mirror into
    /// `MobileAppState`.
    pub fn remove_journal_date(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id()
            || !state
                .doc_by_id(doc_id)
                .is_some_and(|d| d.journal_date.is_some())
        {
            return Ok(false);
        }
        self.session
            .set_doc_journal_date(doc_id, None::<&str>, now_ms)?;
        Ok(state.remove_journal_date_scoped(ws_id, doc_id))
    }

    /// Create a folder in `db$folders` with a fractional index and mirror into `MobileAppState`.
    pub fn create_folder(
        &mut self,
        state: &mut MobileAppState,
        parent_id: Option<&str>,
        name: &str,
        now_ms: i64,
    ) -> ClientResult<String> {
        let fid = state.create_folder(parent_id, name);
        if let Some(row) = state
            .active_workspace()
            .folder_rows
            .iter()
            .find(|r| r.id == fid)
            .cloned()
        {
            self.session.upsert_folder_row(&row, now_ms)?;
            self.projected_folders_rev = None;
        }
        Ok(fid)
    }

    /// Rename a folder in `db$folders` and mirror into `MobileAppState`.
    pub fn rename_folder(
        &mut self,
        state: &mut MobileAppState,
        folder_id: &str,
        new_name: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if !state.rename_folder(folder_id, new_name) {
            return Ok(false);
        }
        if let Some(row) = state
            .active_workspace()
            .folder_rows
            .iter()
            .find(|r| r.id == folder_id)
            .cloned()
        {
            self.session.upsert_folder_row(&row, now_ms)?;
            self.projected_folders_rev = None;
        }
        Ok(true)
    }

    /// Recursively delete a folder subtree in `db$folders` and mirror into `MobileAppState`.
    pub fn delete_folder_subtree(
        &mut self,
        state: &mut MobileAppState,
        folder_id: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<String>> {
        let deleted = self.session.delete_folder_subtree(folder_id, now_ms)?;
        state.delete_folder(folder_id);
        self.projected_folders_rev = None;
        Ok(deleted)
    }

    /// Restore a trashed document in `WorkspaceRootDoc` and `MobileAppState`.
    pub fn restore_document(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id() {
            return Ok(false);
        }
        let _ = self.session.restore_document(doc_id, now_ms)?;
        let restored = state.restore_doc_scoped(ws_id, doc_id);
        self.sync_into_state(state, now_ms);
        Ok(restored)
    }

    /// Soft-delete (move to Trash) an active document scoped to `(ws_id, doc_id)` across both
    /// `WorkspaceRootDoc` and `MobileAppState`.
    pub fn trash_document(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id() {
            return Ok(false);
        }
        let is_active_untrashed = state
            .workspace_store
            .iter()
            .find(|w| w.scope.workspace_id == ws_id)
            .and_then(|w| w.doc(doc_id))
            .is_some_and(|d| !d.trashed);
        if !is_active_untrashed {
            return Ok(false);
        }
        let _ = self.session.trash_document(doc_id, now_ms)?;
        let trashed = state.move_doc_to_trash_scoped(ws_id, doc_id, state.last_now_ms);
        self.sync_into_state(state, now_ms);
        Ok(trashed)
    }

    /// Permanently delete an already-trashed document scoped to `(ws_id, doc_id)` across both
    /// `WorkspaceRootDoc` (`meta.pages` + `spaces`) and `MobileAppState`.
    pub fn delete_document_permanently(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id() {
            return Ok(false);
        }
        let is_trashed = state
            .workspace_store
            .iter()
            .find(|w| w.scope.workspace_id == ws_id)
            .and_then(|w| w.doc(doc_id))
            .is_some_and(|d| d.trashed);
        if !is_trashed {
            return Ok(false);
        }
        let _ = self.session.delete_document_permanently(doc_id, now_ms)?;
        let deleted = state.delete_doc_permanently_scoped(ws_id, doc_id, state.last_now_ms);
        if deleted {
            self.forget_bridged_docs([&doc_id.to_string()]);
        }
        Ok(deleted)
    }

    /// Soft-delete an active document into Trash, or permanently delete a document already in Trash.
    pub fn trash_or_delete_document(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let already_trashed = state
            .workspace_store
            .iter()
            .find(|w| w.scope.workspace_id == ws_id)
            .and_then(|w| w.doc(doc_id))
            .is_some_and(|d| d.trashed);
        if already_trashed {
            self.delete_document_permanently(state, ws_id, doc_id, now_ms)
        } else {
            self.trash_document(state, ws_id, doc_id, now_ms)
        }
    }
}

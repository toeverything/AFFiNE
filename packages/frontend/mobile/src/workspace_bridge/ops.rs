//! Authoritative document, journal, favorite, and folder lifecycle mutations on
//! [`MobileWorkspaceBridge`].

use affine_client::{
    ClientError, ClientResult, EditorDocSummary, Origin, Scope, WorkspaceSession,
    domain::PropertyKind,
};
use affine_store::workspace_db::{FavoriteKind, FavoritePosition, FavoriteRef};

use crate::state::{
    DocMode, MobileAppState, PropertyDefinitionChange, is_addable_property_kind, property_kind_wire,
};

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
        if !state.can_duplicate_doc(ws_id, source_id) {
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

    pub(crate) fn create_home_doc(
        &mut self,
        state: &mut MobileAppState,
        action: &crate::home_model::HomeAdd,
        now_ms: i64,
    ) -> ClientResult<bool> {
        use crate::{home_model::HomeAdd, state_ops::random_entity_id};
        use affine_client::{
            DirectKind, EditorDocMode,
            links::append_linked_doc,
            organize::{FolderDrop, LinkKind, plan_link_drop},
        };
        use blocksuite_playground_doc::{
            read::BlockContent, session::PageDocSession, try_random_client_id,
        };

        if !self.is_for(state.active_workspace())
            || self.session.sync_status() == affine_client::WorkspaceSyncStatus::PermissionRevoked
            || !action.permitted(state)
        {
            return Ok(false);
        }
        self.sync_from_state(state, now_ms)?;
        self.sync_root_and_folders_into_state(state);
        if !action.permitted(state) {
            return Ok(false);
        }
        let note = if let HomeAdd::LinkedDoc(parent) = action {
            let Some(root) = self
                .session
                .doc_snapshot(parent)
                .and_then(|snapshot| snapshot.root)
            else {
                return Ok(false);
            };
            root.walk()
                .find(|node| matches!(node.content, BlockContent::Note { .. }))
                .map(|node| node.id.clone())
        } else {
            None
        };
        let error = |err: blocksuite_playground_doc::DocError| ClientError::Store(err.to_string());
        let intent = random_entity_id("home-doc").map_err(error)?;
        let (summary, pending) =
            self.session
                .create_document("", EditorDocMode::Page, Some(&intent), now_ms)?;
        self.session.enqueue_pending_persist_updates(pending);
        let id = summary.id.as_str();
        let mut origin = Origin::Direct(DirectKind::Home);
        match action {
            HomeAdd::Favorite => {
                let _ = self.session.place_favorite(
                    &FavoriteRef::new(FavoriteKind::Doc, id),
                    FavoritePosition::First,
                    now_ms,
                );
            }
            HomeAdd::Folder(folder) => {
                let drop = FolderDrop::Inside(folder);
                if let Ok(link) = random_entity_id("l")
                    && let Some(plan) = plan_link_drop(
                        &state.active_workspace().folder_rows,
                        LinkKind::Doc,
                        id,
                        &link,
                        drop,
                    )
                    && self
                        .session
                        .drop_folder_link(LinkKind::Doc, id, &link, &plan, drop, now_ms)
                        .is_ok_and(|rows| rows.is_some())
                {
                    origin = Origin::Placement { link_id: link };
                }
            }
            HomeAdd::LinkedDoc(parent) => {
                let link = (|| {
                    let note = note.as_deref()?;
                    let bytes = self.session.doc_update_v1(parent)?;
                    let mut page =
                        PageDocSession::new(parent, try_random_client_id().ok()?).ok()?;
                    page.apply_remote_update_v1(&bytes).ok()?;
                    let block = random_entity_id("p").ok()?;
                    append_linked_doc(&mut page, note, id, &block, now_ms.max(0) as u64).ok()?
                })();
                if let Some(bytes) = link {
                    let _ = self.session.merge_local_doc_update(parent, &bytes, now_ms);
                }
            }
        }
        self.sync_into_state(state, now_ms);
        state.open_doc(id, origin);
        self.sync_single_doc_into_state(state, id, true);
        Ok(true)
    }

    /// Rename `doc_id` authoritatively in `WorkspaceRootDoc` + `PageDocSession` and project into `state`.
    pub fn rename_document(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        new_title: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let ws_id = self.session.space_id().to_owned();
        if !self.is_for(state.active_workspace()) || !state.can_write_doc(&ws_id, doc_id) {
            return Ok(false);
        }
        self.sync_from_state(state, now_ms)?;
        let changed = self.session.rename_document(doc_id, new_title, now_ms)?;
        if let Some(doc) = state.active_workspace_mut().doc_mut(doc_id) {
            doc.title = new_title.to_string();
        }
        self.sync_into_state(state, now_ms);
        Ok(changed)
    }

    pub(crate) fn prepare_journal_date(
        &mut self,
        state: &mut MobileAppState,
        date: &str,
        now_ms: i64,
    ) -> ClientResult<Option<String>> {
        self.sync_root_and_folders_into_state(state);
        let Some(id) = state.first_journal_on(date).map(|doc| doc.id.clone()) else {
            return Ok(None);
        };
        match self.prepare_document(state, &id, now_ms) {
            // The host hydrates an uncached page when its route becomes visible.
            Ok(()) | Err(ClientError::DocNotFound(_)) => Ok(Some(id)),
            Err(error) => Err(error),
        }
    }

    /// Resolve the date again when the user requests creation. A journal that arrived in the
    /// meantime opens without adding another entry.
    pub fn open_or_create_journal(
        &mut self,
        state: &mut MobileAppState,
        date: &str,
        now_ms: i64,
    ) -> ClientResult<String> {
        if let Some(existing_id) = self.prepare_journal_date(state, date, now_ms)? {
            state.show_journal_date(date, Some(existing_id.clone()), state.last_now_ms);
            return Ok(existing_id);
        }
        if state.active_workspace_read_only() {
            return Ok(String::new());
        }
        let locale = state.locale();
        let title = affine_i18n::mobile_journal_title(locale, &date);
        let (summary, pending) =
            self.create_document_from(state, &title, None, Origin::Journal, now_ms)?;
        let doc_id = summary.id.as_str().to_string();
        self.session.enqueue_pending_persist_updates(pending);
        self.session.set_doc_journal_date(&doc_id, date, now_ms)?;
        if let Some(doc) = state.active_workspace_mut().doc_mut(&doc_id) {
            doc.journal_date = Some(date.to_string());
        }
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
        if ws_id != self.session.space_id()
            || state.is_workspace_write_fenced(ws_id)
            || !state.can_favorite_target(state.active_workspace_id(), target)
        {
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
        if ws_id != self.session.space_id()
            || !self.is_for(state.active_workspace())
            || !state.can_write_doc(ws_id, doc_id)
            || !state
                .active_workspace()
                .doc(doc_id)
                .is_some_and(|d| !d.trashed)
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
        if ws_id != self.session.space_id()
            || !self.is_for(state.active_workspace())
            || !state.can_write_doc(ws_id, doc_id)
            || !state
                .active_workspace()
                .doc(doc_id)
                .is_some_and(|d| !d.trashed)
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
        let Some(wire) = property_kind_wire(kind) else {
            return Ok(false);
        };
        self.create_doc_property_by_wire(state, ws_id, wire, name, now_ms)
    }

    /// Persist a new workspace property of `0.27.5` wire type `wire` named `name` before the
    /// other properties in `db$docCustomPropertyInfo`, and mirror it into `MobileAppState`.
    pub fn create_doc_property_by_wire(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        wire: &str,
        name: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if ws_id != self.session.space_id()
            || !state.can_create_workspace_property()
            || !is_addable_property_kind(wire)
        {
            return Ok(false);
        }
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
        Ok(state.insert_doc_property_scoped_wire(ws_id, &id, wire, &stored))
    }

    /// Write a workspace property definition and mirror the committed change into the shell.
    pub(crate) fn edit_doc_property_definition(
        &mut self,
        state: &mut MobileAppState,
        scope: &Scope,
        id: &str,
        change: PropertyDefinitionChange<'_>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if scope.workspace_id != self.session.space_id()
            || state.active_workspace().scope != *scope
            || !state.can_create_workspace_property()
            || !state.doc_property_definition_exists(id)
        {
            return Ok(false);
        }
        let (name, show, delete) = match change {
            PropertyDefinitionChange::Name(name) => (Some(name), None, false),
            PropertyDefinitionChange::Visibility(show) => (None, Some(show), false),
            PropertyDefinitionChange::Delete => (None, None, true),
        };
        if !self
            .session
            .edit_custom_property(id, name, show, delete, now_ms)?
        {
            return Ok(false);
        }
        Ok(state.edit_doc_property_definition_scoped(scope, id, change))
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
        if ws_id != self.session.space_id()
            || !self.is_for(state.active_workspace())
            || !state.can_write_doc(ws_id, doc_id)
            || !state
                .active_workspace()
                .doc(doc_id)
                .is_some_and(|d| !d.trashed)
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
            || !self.is_for(state.active_workspace())
            || !state.can_write_doc(ws_id, doc_id)
            || !state
                .active_workspace()
                .doc(doc_id)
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
        let ws_id = self.session.space_id();
        if !self.is_for(state.active_workspace())
            || state.active_workspace_read_only()
            || state.is_workspace_write_fenced(ws_id)
        {
            return Ok(Vec::new());
        }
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
        if ws_id != self.session.space_id()
            || !self.is_for(state.active_workspace())
            || !state.can_write_doc(ws_id, doc_id)
        {
            return Ok(false);
        }
        let is_trashed = state
            .active_workspace()
            .doc(doc_id)
            .is_some_and(|d| d.trashed);
        if !is_trashed {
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
        if ws_id != self.session.space_id()
            || !self.is_for(state.active_workspace())
            || !state.can_write_doc(ws_id, doc_id)
        {
            return Ok(false);
        }
        let is_active_untrashed = state
            .active_workspace()
            .doc(doc_id)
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
        if ws_id != self.session.space_id()
            || !self.is_for(state.active_workspace())
            || !state.can_write_doc(ws_id, doc_id)
        {
            return Ok(false);
        }
        let is_trashed = state
            .active_workspace()
            .doc(doc_id)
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
        if ws_id != self.session.space_id() || !self.is_for(state.active_workspace()) {
            return Ok(false);
        }
        let already_trashed = state
            .active_workspace()
            .doc(doc_id)
            .is_some_and(|d| d.trashed);
        if already_trashed {
            self.delete_document_permanently(state, ws_id, doc_id, now_ms)
        } else {
            self.trash_document(state, ws_id, doc_id, now_ms)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use affine_client::{HostKind, SqliteWorkspaceStore};
    use ui_tokens::ThemeMode;

    #[tokio::test]
    async fn doc_info_definition_edits_and_delete_survive_sqlite_reopen() {
        let workspace_id = "ws-mobile-rust";
        let path = std::env::temp_dir().join(format!("doc-info-definition-{}", std::process::id()));
        let open = || SqliteWorkspaceStore::open(&path, "workspace", "local", workspace_id);
        async fn load(store: &SqliteWorkspaceStore, actor: u64) -> WorkspaceSession {
            store
                .load_workspace_session(
                    affine_store::LOCAL_USER_ID,
                    actor,
                    HostKind::Native,
                    "local",
                    "https://app.affine.pro",
                    0,
                )
                .await
                .unwrap()
        }
        let store = open().await.unwrap();
        let mut bridge = MobileWorkspaceBridge::new(load(&store, 9823).await);
        let mut state =
            crate::seed_showcase_state(crate::Locale::En, ThemeMode::Light, "2026-12-06");
        bridge.sync_into_state(&mut state, 1);
        let scope = state.active_workspace().scope.clone();
        for (kind, name) in [
            (PropertyKind::Text, "Text"),
            (PropertyKind::Checkbox, "Checkbox"),
        ] {
            assert!(
                bridge
                    .create_doc_property(&mut state, workspace_id, kind, name, 2)
                    .unwrap()
            );
        }
        let removed = state.active_workspace().doc_properties[0].id.clone();
        let kept = state.active_workspace().doc_properties[1].id.clone();
        for (id, change) in [
            (&kept, PropertyDefinitionChange::Name("Release")),
            (
                &kept,
                PropertyDefinitionChange::Visibility("hide-when-empty"),
            ),
            (&removed, PropertyDefinitionChange::Delete),
        ] {
            assert!(
                bridge
                    .edit_doc_property_definition(&mut state, &scope, id, change, 3)
                    .unwrap()
            );
        }
        state.active_workspace_mut().catalog_read_only = true;
        assert!(
            !bridge
                .edit_doc_property_definition(
                    &mut state,
                    &scope,
                    &kept,
                    PropertyDefinitionChange::Name("Forbidden"),
                    4
                )
                .unwrap()
        );
        bridge
            .flush_session_mutations(&state, &store, 5)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;

        let reopened = open().await.unwrap();
        let mut bridge = MobileWorkspaceBridge::new(load(&reopened, 9824).await);
        bridge.sync_into_state(&mut state, 6);
        let properties = &state.active_workspace().doc_properties;
        assert_eq!(properties.len(), 1);
        assert_eq!(properties[0].id, kept);
        assert_eq!(properties[0].name, "Release");
        assert_eq!(properties[0].show, "hide-when-empty");
        {
            let directory = bridge.session().directory().lock_directory();
            assert!(
                WorkspaceSession::custom_property_definitions(directory.db())
                    .iter()
                    .any(|row| { row.id == removed && row.is_deleted == Some(true) })
            );
        }
        reopened.close().await;
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn toggle_favorite_target_enforces_readonly_and_reader_permissions() {
        let mut state = crate::seed_showcase_state(
            crate::Locale::En,
            ui_tokens::ThemeMode::Light,
            "2026-12-02",
        );
        let scope = state.active_workspace().scope.clone();
        let ws_id = scope.workspace_id.clone();
        let mut session = WorkspaceSession::new(
            &ws_id,
            &scope.account_id,
            9825,
            HostKind::Native,
            "local",
            if scope.server_endpoint.is_empty() {
                "https://app.affine.pro"
            } else {
                &scope.server_endpoint
            },
            1_000,
        )
        .unwrap();
        let (created, _) = session
            .create_document(
                "Target Doc",
                affine_client::EditorDocMode::Page,
                Some("doc-fav-gate"),
                1_000,
            )
            .unwrap();
        let doc_id = created.id.as_str().to_owned();
        let mut bridge = MobileWorkspaceBridge::new(session);
        bridge.sync_into_state(&mut state, 1_000);
        let target = FavoriteRef::new(FavoriteKind::Doc, &doc_id);

        // 1. catalog_read_only blocks write to session.
        state.active_workspace_mut().catalog_read_only = true;
        assert!(
            !bridge
                .toggle_favorite_target(&mut state, &ws_id, &target, 1_001)
                .unwrap()
        );
        assert!(bridge.session().favorites().is_empty());
        state.active_workspace_mut().catalog_read_only = false;

        // 2. write_fenced blocks write to session.
        state.cloud.local_write_fenced_ws_id = Some(ws_id.clone());
        assert!(
            !bridge
                .toggle_favorite_target(&mut state, &ws_id, &target, 1_002)
                .unwrap()
        );
        assert!(bridge.session().favorites().is_empty());
        state.cloud.local_write_fenced_ws_id = None;

        // 3. DocRole::Unknown blocks write to session.
        state
            .active_workspace_mut()
            .set_doc_role(&doc_id, crate::state::DocRole::Unknown);
        assert!(
            !bridge
                .toggle_favorite_target(&mut state, &ws_id, &target, 1_003)
                .unwrap()
        );
        assert!(bridge.session().favorites().is_empty());

        // 4. Trashed document blocks write to session.
        state
            .active_workspace_mut()
            .set_doc_role(&doc_id, crate::state::DocRole::Editor);
        state
            .active_workspace_mut()
            .doc_mut(&doc_id)
            .unwrap()
            .trashed = true;
        assert!(
            !bridge
                .toggle_favorite_target(&mut state, &ws_id, &target, 1_004)
                .unwrap()
        );
        assert!(bridge.session().favorites().is_empty());
        state
            .active_workspace_mut()
            .doc_mut(&doc_id)
            .unwrap()
            .trashed = false;

        // 5. DocRole::Reader in writable workspace is allowed and persists to session.
        state
            .active_workspace_mut()
            .set_doc_role(&doc_id, crate::state::DocRole::Reader);
        assert!(
            bridge
                .toggle_favorite_target(&mut state, &ws_id, &target, 1_005)
                .unwrap()
        );
        assert_eq!(bridge.session().favorites().len(), 1);
        assert!(state.doc_by_id(&doc_id).unwrap().is_favorite);
    }

    #[test]
    fn trash_and_permanent_delete_check_can_write_doc_before_mutating_session() {
        let mut state =
            crate::seed_showcase_state(crate::Locale::En, ThemeMode::Light, "2026-12-06");
        let scope = state.active_workspace().scope.clone();
        let ws_id = scope.workspace_id.clone();
        let mut session = WorkspaceSession::new(
            &ws_id,
            &scope.account_id,
            9826,
            HostKind::Native,
            "local",
            if scope.server_endpoint.is_empty() {
                "https://app.affine.pro"
            } else {
                &scope.server_endpoint
            },
            1_000,
        )
        .unwrap();
        let (created, _) = session
            .create_document(
                "Protected Doc",
                affine_client::EditorDocMode::Page,
                Some("doc-protect-1280"),
                1_000,
            )
            .unwrap();
        let doc_id = created.id.as_str().to_owned();
        let mut bridge = MobileWorkspaceBridge::new(session);
        bridge.sync_into_state(&mut state, 1_000);

        // 1. Reader cannot trash: must return Ok(false) WITHOUT mutating session.
        state
            .active_workspace_mut()
            .set_doc_role(&doc_id, crate::state::DocRole::Reader);
        assert!(
            !bridge
                .trash_document(&mut state, &ws_id, &doc_id, 2_000)
                .unwrap()
        );
        assert!(
            !bridge
                .session()
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap()
                .into_iter()
                .find(|p| p.id == doc_id)
                .expect("page still in session")
                .trashed,
            "denied trash_document must not mutate session root"
        );
        assert!(!state.doc_by_id(&doc_id).unwrap().trashed);

        // 2. Editor can trash, then flip to Reader: permanent delete must return Ok(false)
        //    WITHOUT deleting from session.
        state
            .active_workspace_mut()
            .set_doc_role(&doc_id, crate::state::DocRole::Editor);
        assert!(
            bridge
                .trash_document(&mut state, &ws_id, &doc_id, 2_001)
                .unwrap()
        );
        assert!(state.doc_by_id(&doc_id).unwrap().trashed);

        state
            .active_workspace_mut()
            .set_doc_role(&doc_id, crate::state::DocRole::Reader);
        assert!(
            !bridge
                .delete_document_permanently(&mut state, &ws_id, &doc_id, 2_002)
                .unwrap()
        );
        assert!(
            bridge
                .session()
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap()
                .into_iter()
                .any(|p| p.id == doc_id),
            "denied delete_document_permanently must not mutate session root"
        );
        assert!(state.doc_by_id(&doc_id).is_some());

        // 3. Cross-account same workspace_id isolation: switching active workspace to another
        //    account sharing the same `ws_id` must block all ops on the old bridge without
        //    borrowing permissions or mutating the old bridge's session.
        let mut other_ws = state.active_workspace().clone();
        other_ws.summary.is_cloud = true;
        other_ws.scope.server_endpoint = "https://app.affine.pro".into();
        other_ws.scope.account_id = "other-account-1280".into();
        other_ws.set_doc_role(&doc_id, crate::state::DocRole::Editor);
        state.workspace_store.push(other_ws);
        let other_idx = state.workspace_store.len() - 1;
        state.select_workspace(other_idx, 2_003.0);

        assert!(
            !bridge
                .restore_document(&mut state, &ws_id, &doc_id, 2_004)
                .unwrap()
        );
        assert!(
            !bridge
                .delete_document_permanently(&mut state, &ws_id, &doc_id, 2_005)
                .unwrap()
        );
        assert!(
            !bridge
                .trash_or_delete_document(&mut state, &ws_id, &doc_id, 2_006)
                .unwrap()
        );
        assert!(
            bridge
                .session()
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap()
                .into_iter()
                .find(|p| p.id == doc_id)
                .expect("old bridge page must stay intact")
                .trashed,
            "cross-account bridge call must not restore or delete old session page"
        );
    }

    #[test]
    fn document_and_folder_write_ops_enforce_role_fence_and_account_before_mutating_session() {
        let mut state =
            crate::seed_showcase_state(crate::Locale::En, ThemeMode::Light, "2026-12-06");
        let scope = state.active_workspace().scope.clone();
        let ws_id = scope.workspace_id.clone();
        let mut session = WorkspaceSession::new(
            &ws_id,
            &scope.account_id,
            9827,
            HostKind::Native,
            "local",
            if scope.server_endpoint.is_empty() {
                "https://app.affine.pro"
            } else {
                &scope.server_endpoint
            },
            1_000,
        )
        .unwrap();
        let (created, _) = session
            .create_document(
                "Guarded Doc",
                affine_client::EditorDocMode::Page,
                Some("doc-guard-all"),
                1_000,
            )
            .unwrap();
        let doc_id = created.id.as_str().to_owned();
        session
            .set_doc_journal_date(&doc_id, Some("2026-12-06"), 1_001)
            .unwrap();
        let mut bridge = MobileWorkspaceBridge::new(session);
        bridge.sync_into_state(&mut state, 1_002);
        let folder_id = bridge
            .create_folder(&mut state, None, "Guarded Folder", 1_003)
            .unwrap();
        let orig_idx = state.active_workspace_idx;

        let mut other_ws = state.active_workspace().clone();
        other_ws.summary.is_cloud = true;
        other_ws.scope.server_endpoint = "https://app.affine.pro".into();
        other_ws.scope.account_id = "other-account-guard".into();
        other_ws.set_doc_role(&doc_id, crate::state::DocRole::Editor);
        state.workspace_store.push(other_ws);
        let other_idx = state.workspace_store.len() - 1;

        for mode in ["reader", "write_fenced", "cross_account"] {
            state.select_workspace(orig_idx, 2_000.0);
            state.cloud.local_write_fenced_ws_id = None;
            state
                .active_workspace_mut()
                .set_doc_role(&doc_id, crate::state::DocRole::Editor);
            match mode {
                "reader" => {
                    state
                        .active_workspace_mut()
                        .set_doc_role(&doc_id, crate::state::DocRole::Reader);
                }
                "write_fenced" => {
                    state.cloud.local_write_fenced_ws_id = Some(ws_id.clone());
                }
                "cross_account" => {
                    state.select_workspace(other_idx, 2_001.0);
                }
                _ => unreachable!(),
            }

            assert!(
                !bridge
                    .rename_document(&mut state, &doc_id, "Mutated", 2_010)
                    .unwrap(),
                "{mode}: rename_document must be blocked"
            );
            assert!(
                !bridge
                    .set_doc_tags(&mut state, &ws_id, &doc_id, vec!["t1".into()], 2_011)
                    .unwrap(),
                "{mode}: set_doc_tags must be blocked"
            );
            assert!(
                !bridge
                    .set_doc_property(&mut state, &ws_id, &doc_id, "prop-1", "val", 2_012)
                    .unwrap(),
                "{mode}: set_doc_property must be blocked"
            );
            assert!(
                !bridge
                    .set_doc_primary_mode(&mut state, &ws_id, &doc_id, DocMode::Edgeless, 2_013)
                    .unwrap(),
                "{mode}: set_doc_primary_mode must be blocked"
            );
            assert!(
                !bridge
                    .remove_journal_date(&mut state, &ws_id, &doc_id, 2_014)
                    .unwrap(),
                "{mode}: remove_journal_date must be blocked"
            );
            if mode != "reader" {
                assert!(
                    bridge
                        .delete_folder_subtree(&mut state, &folder_id, 2_015)
                        .unwrap()
                        .is_empty(),
                    "{mode}: delete_folder_subtree must be blocked"
                );
            }

            let page_meta = bridge
                .session()
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap()
                .into_iter()
                .find(|p| p.id == doc_id)
                .expect("doc still exists");
            assert_eq!(
                page_meta.title, "Guarded Doc",
                "{mode}: session title untouched"
            );
            assert!(page_meta.tags.is_empty(), "{mode}: session tags untouched");
            let folder_present = bridge
                .session()
                .directory()
                .lock_directory()
                .db()
                .db_table(affine_store::workspace_db::WorkspaceDbTableName::Folders)
                .and_then(|t| t.list_rows::<affine_store::workspace_db::FolderRow>().ok())
                .unwrap_or_default()
                .iter()
                .any(|f| f.id == folder_id);
            assert!(folder_present, "{mode}: session folder untouched");
        }
    }
}

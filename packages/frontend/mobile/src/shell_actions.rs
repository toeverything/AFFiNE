//! Authoritative workspace-bridged document lifecycle actions on [`MobileShellView`]. Each
//! action that writes refuses a workspace that a cloud switch fences.

use affine_client::{ClientError, ClientResult};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use crate::{
    state::MobileAppState, views::MobileShellView, workspace_bridge::MobileWorkspaceBridge,
};

fn workspace_sync_busy() -> ClientError {
    ClientError::Store("workspace sync is in progress".into())
}

pub(crate) fn try_workspace_bridge(
    shared: &Mutex<MobileWorkspaceBridge>,
) -> ClientResult<MutexGuard<'_, MobileWorkspaceBridge>> {
    match shared.try_lock() {
        Ok(bridge) => Ok(bridge),
        Err(TryLockError::Poisoned(error)) => Ok(error.into_inner()),
        Err(TryLockError::WouldBlock) => Err(workspace_sync_busy()),
    }
}

impl MobileShellView {
    /// The time that a document write stores: the host clock of the connected workspace, else
    /// the start of today on the scheduler clock.
    pub(crate) fn doc_edit_time_ms(&self, now_ms: f64) -> i64 {
        #[cfg(not(target_family = "wasm"))]
        if let Some(connection) = &self.connection {
            return (connection.now_ms)();
        }
        self.state.scheduler_doc_time_ms(now_ms)
    }

    /// Whether a host should claim the system back gesture.
    pub fn has_back_destination(&self, allow_sheet: bool) -> bool {
        if self.public_view.is_some() || self.state.active_sheet != crate::MobileSheet::None {
            return allow_sheet;
        }
        if !allow_sheet && self.state.closing_sheet.is_some() {
            return false;
        }
        self.state.page_overlay_active
            || self.state.route != crate::MobileRoute::Home
            || self.state.active_workspace().history.can_back()
    }

    /// Construct a `MobileShellView` backed by an authoritative [`MobileWorkspaceBridge`].
    pub fn with_workspace_bridge(
        state: MobileAppState,
        bridge: MobileWorkspaceBridge,
        cx: &mut ui::Context<Self>,
    ) -> Self {
        let mut view = Self::new(state, cx);
        let now_ms = view.now_ms(cx).max(1.0) as i64;
        view.mount_workspace_bridge(bridge, now_ms);
        view
    }

    pub(crate) fn prepare_workspace_detach(&mut self, now_ms: i64) -> ClientResult<()> {
        let Some(shared) = &self.workspace_bridge else {
            return Ok(());
        };
        // A shell update excludes new tick and media tasks. Check queued work before trying
        // the lock because its worker can still be waiting to start.
        #[cfg(not(target_family = "wasm"))]
        if self
            .connection
            .as_ref()
            .is_some_and(|c| c.has_pending_work())
        {
            return Err(workspace_sync_busy());
        }
        let shared = shared.clone();
        let mut bridge = try_workspace_bridge(&shared)?;
        #[cfg(not(target_family = "wasm"))]
        if let Some(now_ms) = self.connection.as_ref().map(|c| (c.now_ms)()) {
            self.sync_connected_workspace_bridge(&mut bridge, now_ms)?;
            let Some(connection) = &self.connection else {
                return Ok(());
            };
            return connection.save_before_detach(&mut bridge, now_ms);
        }
        bridge.sync_from_state(&self.state, now_ms)?;
        Ok(())
    }

    /// Attach an authoritative [`MobileWorkspaceBridge`] to an existing `MobileShellView`.
    pub fn attach_workspace_bridge(
        &mut self,
        bridge: MobileWorkspaceBridge,
        now_ms: i64,
    ) -> ClientResult<()> {
        if !bridge.is_for(self.state.active_workspace()) {
            return Err(ClientError::Store(
                "select the workspace of the account before attaching".into(),
            ));
        }
        self.prepare_workspace_detach(now_ms)?;
        self.mount_workspace_bridge(bridge, now_ms);
        Ok(())
    }

    pub(crate) fn mount_workspace_bridge(
        &mut self,
        mut bridge: MobileWorkspaceBridge,
        now_ms: i64,
    ) {
        self.clear_history_revert();
        #[cfg(not(target_family = "wasm"))]
        {
            self.connection = None;
            self.page_editor.blob_bridge = None;
        }
        self.state.home.write_binding = bridge.is_for(self.state.active_workspace()).then(|| {
            (
                self.state.active_workspace_id().to_owned(),
                crate::state::workspace_account_scope(self.state.active_workspace()),
            )
        });
        bridge.sync_into_state(&mut self.state, now_ms);
        self.workspace_bridge = Some(Arc::new(Mutex::new(bridge)));
    }

    pub fn workspace_bridge(&self) -> Option<MutexGuard<'_, MobileWorkspaceBridge>> {
        self.workspace_bridge
            .as_ref()
            .map(|b| b.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn workspace_bridge_mut(&mut self) -> Option<MutexGuard<'_, MobileWorkspaceBridge>> {
        self.workspace_bridge()
    }

    /// Detach the mounted [`MobileWorkspaceBridge`] after merging the live shell edits into its
    /// session, so the host can flush it through `SqliteWorkspaceStore::flush_session_mutations`.
    /// The bridge stays mounted if the merge or store write fails.
    pub fn take_workspace_bridge(
        &mut self,
        now_ms: i64,
    ) -> Option<ClientResult<MobileWorkspaceBridge>> {
        // A cloud move can keep a bridge to read its store after disconnect. Taking the
        // bridge also transfers its ownership, so the move must release its reference first.
        if Arc::strong_count(self.workspace_bridge.as_ref()?) > 1 {
            return Some(Err(workspace_sync_busy()));
        }
        if let Err(error) = self.prepare_workspace_detach(now_ms) {
            return Some(Err(error));
        }
        let shared = self.workspace_bridge.take()?;
        let bridge = match Arc::try_unwrap(shared) {
            Ok(mutex) => mutex.into_inner().unwrap_or_else(|e| e.into_inner()),
            Err(shared) => {
                self.workspace_bridge = Some(shared);
                return Some(Err(workspace_sync_busy()));
            }
        };
        #[cfg(not(target_family = "wasm"))]
        {
            self.connection = None;
            self.page_editor.blob_bridge = None;
        }
        self.state.home.write_binding = None;
        self.clear_history_revert();
        Some(Ok(bridge))
    }

    /// Single authoritative UI entry point for opening a document by `doc_id`. In a connected
    /// workspace the route changes at once and the page loads in the background.
    pub fn open_doc_action(&mut self, doc_id: &str, now_ms: i64) -> bool {
        #[cfg(not(target_family = "wasm"))]
        if self.connection.is_some() {
            if self.state.doc_by_id(doc_id).is_none() {
                return false;
            }
            self.state.open_document(doc_id, self.state.last_now_ms);
            self.show_connected_page();
            return true;
        }
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .open_document(&mut self.state, doc_id, now_ms)
                .is_ok();
        }
        self.state.open_document(doc_id, now_ms as f64);
        true
    }

    /// Single authoritative UI entry point for creating and opening a document.
    ///
    /// When a live [`MobileWorkspaceBridge`] is mounted, errors never fall back to ephemeral
    /// in-memory UI state.
    pub fn create_doc_action(&mut self, folder_id: Option<&str>, now_ms: f64) -> String {
        if self.state.active_workspace_read_only() {
            return String::new();
        }
        let time = self.doc_edit_time_ms(now_ms);
        let done = if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            match bridge.create_and_open_document_in_folder(
                &mut self.state,
                "",
                folder_id,
                None,
                time,
            ) {
                Ok(summary) => summary.id.as_str().to_string(),
                Err(_) => String::new(),
            }
        } else {
            self.state.create_doc(folder_id, now_ms)
        };
        if !done.is_empty() {
            self.play_haptic(4);
        }
        done
    }

    /// Single authoritative UI entry point for renaming a document.
    pub fn rename_doc_action(&mut self, doc_id: &str, new_title: &str, now_ms: i64) -> bool {
        if !self
            .state
            .can_write_doc(self.state.active_workspace_id(), doc_id)
        {
            return false;
        }
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .rename_document(&mut self.state, doc_id, new_title, now_ms)
                .unwrap_or_default();
        }
        if let Some(doc) = self.state.active_workspace_mut().doc_mut(doc_id) {
            doc.title = new_title.to_string();
            return true;
        }
        false
    }

    /// Single authoritative UI entry point for creating and titling a document from Search.
    ///
    /// Shared by both touch click (`mobile.search.create_doc_btn`) and screen-reader `Activate`
    /// so both paths enforce the workspace write fence and persist through `workspace_bridge`.
    pub(crate) fn create_titled_doc_from_search_action(
        &mut self,
        title: &str,
        now_ms: f64,
    ) -> bool {
        let title = title.trim();
        if title.is_empty() || self.state.active_workspace_read_only() {
            return false;
        }
        let doc_id = self.create_doc_action(None, now_ms);
        if doc_id.is_empty() {
            return false;
        }
        let _ = self.rename_doc_action(&doc_id, title, self.doc_edit_time_ms(now_ms));
        true
    }

    /// Explicit journal creation. If a live journal arrived for the date, open it instead.
    ///
    /// When a live [`MobileWorkspaceBridge`] is mounted, errors never fall back to ephemeral
    /// in-memory UI state. While a cloud switch fences the active workspace, it only opens the
    /// existing journal of `date`.
    pub fn open_or_create_journal_action(&mut self, date: &str, now_ms: f64) -> String {
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .open_or_create_journal(&mut self.state, date, time)
                .unwrap_or_default();
        }
        self.state.open_or_create_journal_for_date(date, now_ms)
    }

    /// Single authoritative UI entry point for toggling a document, collection, or tag favorite.
    pub fn toggle_favorite_target_action(
        &mut self,
        ws_id: &str,
        target: &affine_store::workspace_db::FavoriteRef,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_favorite_target(ws_id, target) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        let done = if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            bridge
                .toggle_favorite_target(&mut self.state, ws_id, target, time)
                .unwrap_or_default()
        } else {
            self.state.toggle_favorite_target_scoped(ws_id, target)
        };
        if done {
            self.play_haptic(3);
        }
        done
    }

    /// Single authoritative UI entry point for toggling a document's favorite state.
    pub fn toggle_favorite_action(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        self.toggle_favorite_target_action(
            ws_id,
            &affine_store::workspace_db::FavoriteRef::new(
                affine_store::workspace_db::FavoriteKind::Doc,
                doc_id,
            ),
            now_ms,
        )
    }

    /// Single authoritative UI entry point for creating a folder.
    pub fn create_folder_action(
        &mut self,
        parent_id: Option<&str>,
        name: &str,
        now_ms: f64,
    ) -> String {
        if self.state.active_workspace_read_only() {
            return String::new();
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .create_folder(&mut self.state, parent_id, name, time)
                .unwrap_or_default();
        }
        self.state.create_folder(parent_id, name)
    }

    /// Single authoritative UI entry point for renaming a folder.
    pub fn rename_folder_action(&mut self, folder_id: &str, new_name: &str, now_ms: f64) -> bool {
        if self.state.active_workspace_read_only() {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .rename_folder(&mut self.state, folder_id, new_name, time)
                .unwrap_or_default();
        }
        self.state.rename_folder(folder_id, new_name)
    }

    /// Single authoritative UI entry point for recursively deleting a folder subtree.
    pub fn delete_folder_action(&mut self, folder_id: &str, now_ms: f64) -> bool {
        // The state shows its notice at the time of the action, also when no frame came since.
        self.state.last_now_ms = self.state.last_now_ms.max(now_ms);
        if self.state.active_workspace_read_only() {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.delete_folder_subtree(&mut self.state, folder_id, time) {
                Ok(deleted) => !deleted.is_empty(),
                Err(_) => false,
            };
        }
        self.state.delete_folder(folder_id)
    }

    /// Single authoritative UI entry point for restoring a trashed document.
    pub fn restore_doc_action(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        if !self.state.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .restore_document(&mut self.state, ws_id, doc_id, time)
                .unwrap_or_default();
        }
        self.state.restore_doc_scoped(ws_id, doc_id)
    }

    /// Single authoritative UI entry point for soft-deleting a document into Trash.
    pub fn move_doc_to_trash_action(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        // The state shows its notice at the time of the action, also when no frame came since.
        self.state.last_now_ms = self.state.last_now_ms.max(now_ms);
        if !self.state.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        let done = if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            bridge
                .trash_document(&mut self.state, ws_id, doc_id, time)
                .unwrap_or_default()
        } else {
            self.state.move_doc_to_trash_scoped(ws_id, doc_id, now_ms)
        };
        if done {
            self.play_haptic(4);
        }
        done
    }

    /// Single authoritative UI entry point for permanently deleting a trashed document.
    pub fn delete_doc_permanently_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        let done = if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            bridge
                .delete_document_permanently(&mut self.state, ws_id, doc_id, time)
                .unwrap_or_default()
        } else {
            self.state
                .delete_doc_permanently_scoped(ws_id, doc_id, now_ms)
        };
        if done {
            self.play_haptic(4);
        }
        done
    }

    /// Single authoritative UI entry point for changing a document's primary mode.
    pub fn set_doc_primary_mode_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        mode: crate::state::DocMode,
        now_ms: f64,
    ) -> bool {
        // The state shows its notice at the time of the action, also when no frame came since.
        self.state.last_now_ms = self.state.last_now_ms.max(now_ms);
        if !self.state.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .set_doc_primary_mode(&mut self.state, ws_id, doc_id, mode, time)
                .unwrap_or_default();
        }
        self.state.set_doc_primary_mode_scoped(ws_id, doc_id, mode)
    }

    /// Single authoritative UI entry point for adding a workspace tag to a document, or removing
    /// it when the document has it.
    pub fn toggle_doc_tag_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        tag_id: &str,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let Some(tags) = self.state.toggled_doc_tags(doc_id, tag_id) else {
            return false;
        };
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .set_doc_tags(&mut self.state, ws_id, doc_id, tags, time)
                .unwrap_or_default();
        }
        self.state.set_doc_tags_scoped(ws_id, doc_id, tags)
    }

    /// Single authoritative UI entry point for setting a workspace property of a document.
    pub fn set_doc_property_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        property_id: &str,
        value: &str,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .set_doc_property(&mut self.state, ws_id, doc_id, property_id, value, time)
                .unwrap_or_default();
        }
        self.state
            .set_doc_property_scoped(ws_id, doc_id, property_id, value)
    }

    /// Write the value that the field of the edited property or cell of `Doc Info` holds, and
    /// end the edit.
    pub fn commit_doc_property_field(&mut self, now_ms: f64) -> bool {
        if let Some((scope, id, name)) = self.state.take_doc_property_name() {
            return self.edit_doc_property_definition_action(
                &scope,
                &id,
                crate::state::PropertyDefinitionChange::Name(&name),
                now_ms,
            );
        }
        if let Some((row, column, edit)) = self.state.take_doc_cell_field() {
            return self.write_database_cell(&row, &column, edit, now_ms);
        }
        let Some((ws_id, doc_id, property_id, value)) = self.state.take_doc_property_field() else {
            return false;
        };
        self.set_doc_property_action(&ws_id, &doc_id, &property_id, &value, now_ms)
    }

    /// Write `date` (`YYYY-MM-DD`) to the `date` property or the `date` cell whose calendar
    /// `Doc Info` shows, and close the calendar.
    pub fn pick_doc_property_date(&mut self, date: &str, now_ms: f64) -> bool {
        if let Some((row, column, edit)) = self.state.take_database_cell_date(date) {
            return self.write_database_cell(&row, &column, edit, now_ms);
        }
        let Some((doc_id, property_id)) = self.state.take_doc_property_date() else {
            return false;
        };
        let ws_id = self.state.active_workspace_id().to_string();
        self.set_doc_property_action(&ws_id, &doc_id, &property_id, date, now_ms)
    }

    /// Single authoritative UI entry point for `+ Add property`: create a workspace property of
    /// `kind`, named after its type, before the other properties.
    pub fn create_doc_property_action(
        &mut self,
        kind: affine_client::domain::PropertyKind,
        now_ms: f64,
    ) -> bool {
        if self.state.active_sheet != crate::state::MobileSheet::DocInfo
            || !self.state.can_create_workspace_property()
            || crate::state::property_kind_wire(kind).is_none()
            || !self.doc_info_bridge_matches_workspace()
        {
            return false;
        }
        let ws_id = self.state.active_workspace_id().to_string();
        let name = crate::views::property_kind_name(kind, self.state.locale());
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .create_doc_property(&mut self.state, &ws_id, kind, name, time)
                .unwrap_or_default();
        }
        // A workspace without a store picks an ID and a free name as the store does.
        let Ok(seed) = blocksuite_playground_doc::try_random_client_id() else {
            return false;
        };
        let names: Vec<&str> = self
            .state
            .active_workspace()
            .doc_properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        let name = crate::state::unique_property_name(name, &names);
        self.state
            .insert_doc_property_scoped(&ws_id, &format!("{seed:x}"), kind, &name)
    }

    pub(crate) fn edit_doc_property_definition_action(
        &mut self,
        scope: &affine_client::Scope,
        id: &str,
        change: crate::state::PropertyDefinitionChange<'_>,
        now_ms: f64,
    ) -> bool {
        if !self.doc_info_bridge_matches_workspace() {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .edit_doc_property_definition(&mut self.state, scope, id, change, time)
                .unwrap_or_default();
        }
        self.state
            .edit_doc_property_definition_scoped(scope, id, change)
    }

    fn doc_info_bridge_matches_workspace(&self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        if let Some(connection) = &self.connection {
            return connection.is_workspace(self.state.active_workspace());
        }
        true
    }

    /// Single authoritative UI entry point for removing a document's journal date.
    pub fn remove_journal_date_action(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        if !self.state.can_write_doc(ws_id, doc_id) {
            return false;
        }
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .remove_journal_date(&mut self.state, ws_id, doc_id, time)
                .unwrap_or_default();
        }
        self.state.remove_journal_date_scoped(ws_id, doc_id)
    }

    /// Route accessibility actions that mutate workspace documents through `workspace_bridge`
    /// whenever one is mounted so screen-reader triggers share the exact same authoritative path.
    pub(crate) fn perform_bridged_a11y_action(
        &mut self,
        node_id: &str,
        action: crate::a11y::MobileA11yAction,
        now_ms: f64,
    ) -> Option<bool> {
        if self.workspace_bridge.is_none() || action != crate::a11y::MobileA11yAction::Activate {
            return None;
        }
        match node_id {
            "mobile.home.new_doc_btn" => {
                self.create_doc_action(None, now_ms);
                Some(true)
            }
            "mobile.explorer.new_doc_btn" => {
                let Some(affine_client::NavTarget::Folder(folder_id)) = self
                    .state
                    .active_workspace()
                    .history
                    .current()
                    .map(|e| e.target.clone())
                else {
                    return Some(false);
                };
                self.create_doc_action(Some(&folder_id), now_ms);
                Some(true)
            }
            "mobile.search.create_doc_btn" => {
                if self.state.route != crate::state::MobileRoute::Search
                    || self.state.active_sheet != crate::state::MobileSheet::None
                {
                    return Some(false);
                }
                let title = self.state.search_query.trim().to_string();
                Some(self.create_titled_doc_from_search_action(&title, now_ms))
            }
            "mobile.sheet.doc_action.trash" => {
                let ws_id = self.state.active_workspace_id().to_string();
                let crate::state::MobileRoute::Page(doc_id) = self.state.route.clone() else {
                    return Some(false);
                };
                Some(self.state.request_trash_doc_scoped(
                    &ws_id,
                    &doc_id,
                    Some("mobile.page.more_btn"),
                    now_ms,
                ))
            }
            "mobile.sheet.doc_action.default_mode"
                if self.state.active_sheet == crate::state::MobileSheet::DocActions =>
            {
                let ws_id = self.state.active_workspace_id().to_string();
                let doc_id = self.state.page_doc_id()?.to_string();
                let Some(mode) = self
                    .state
                    .doc_actions(&doc_id)
                    .into_iter()
                    .find_map(|action| match action {
                        crate::state::DocAction::DefaultMode(mode) => Some(mode),
                        _ => None,
                    })
                    .filter(|&mode| {
                        self.state
                            .doc_action_enabled(&doc_id, crate::state::DocAction::DefaultMode(mode))
                    })
                else {
                    return Some(false);
                };
                self.state.close_sheet(now_ms);
                Some(self.set_doc_primary_mode_action(&ws_id, &doc_id, mode, now_ms))
            }
            "mobile.sheet.doc_action.favorite"
                if self.state.active_sheet == crate::state::MobileSheet::DocActions =>
            {
                let ws_id = self.state.active_workspace_id().to_string();
                let doc_id = self.state.page_doc_id()?.to_string();
                if !self
                    .state
                    .doc_actions(&doc_id)
                    .iter()
                    .any(|action| matches!(action, crate::state::DocAction::Favorite { .. }))
                {
                    return Some(false);
                }
                let done = self.toggle_favorite_action(&ws_id, &doc_id, now_ms);
                if done {
                    self.state.show_favorite_toast_for(&ws_id, &doc_id, now_ms);
                }
                self.state.close_sheet(now_ms);
                Some(done)
            }
            "mobile.sheet.journal_conflict.remove_mark"
                if self.state.active_sheet == crate::state::MobileSheet::JournalConflictOps =>
            {
                let ws_id = self.state.active_workspace_id().to_string();
                let doc_id = self.state.journal_conflict_target()?.to_string();
                self.state.close_sheet(now_ms);
                Some(self.remove_journal_date_action(&ws_id, &doc_id, now_ms))
            }
            _ if node_id.starts_with("mobile.sheet.doc_info.tag.")
                && self.state.active_sheet == crate::state::MobileSheet::DocInfo =>
            {
                let tag_id = node_id.strip_prefix("mobile.sheet.doc_info.tag.")?;
                if !self
                    .state
                    .active_workspace()
                    .tags
                    .iter()
                    .any(|(id, _)| id == tag_id)
                {
                    return Some(false);
                }
                let ws_id = self.state.active_workspace_id().to_string();
                let doc_id = self.state.page_doc_id()?.to_string();
                Some(self.toggle_doc_tag_action(&ws_id, &doc_id, tag_id, now_ms))
            }
            _ if node_id
                .starts_with(crate::views::doc_info_properties::DOC_INFO_PROPERTY_PREFIX)
                && self.state.active_sheet == crate::state::MobileSheet::DocInfo =>
            {
                let property_id = node_id
                    .strip_prefix(crate::views::doc_info_properties::DOC_INFO_PROPERTY_PREFIX)?;
                let ws_id = self.state.active_workspace_id().to_string();
                let doc_id = self.state.page_doc_id()?.to_string();
                let value = self.state.toggled_doc_property(&doc_id, property_id)?;
                Some(self.set_doc_property_action(&ws_id, &doc_id, property_id, &value, now_ms))
            }
            _ if node_id.starts_with("app.sheet.trash_confirm.")
                && self.state.active_sheet == crate::state::MobileSheet::ConfirmTrashDoc =>
            {
                let rest = node_id.strip_prefix("app.sheet.trash_confirm.")?;
                let (ws_id, doc_id) = crate::decode_scoped_doc_target(rest)?;
                let pending = self.state.pending_delete_target.as_ref();
                if !pending.is_some_and(|(w, d)| w == ws_id && d == doc_id) {
                    return Some(false);
                }
                let (ws_id, doc_id) = (ws_id.to_string(), doc_id.to_string());
                Some(self.move_doc_to_trash_action(&ws_id, &doc_id, now_ms))
            }
            _ if node_id.starts_with("mobile.page.trash_restore_btn.") => {
                let rest = node_id.strip_prefix("mobile.page.trash_restore_btn.")?;
                let (ws_id, doc_id) = crate::decode_scoped_doc_target(rest)?;
                Some(self.restore_doc_action(&ws_id, &doc_id, now_ms))
            }
            _ if node_id.starts_with("app.sheet.delete_confirm.") => {
                let rest = node_id.strip_prefix("app.sheet.delete_confirm.")?;
                let (ws_id, doc_id) = crate::decode_scoped_doc_target(rest)?;
                Some(self.delete_doc_permanently_action(&ws_id, &doc_id, now_ms))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{HostKind, WorkspaceSession};
    use ui::{AppContext, Application, HeadlessPlatform, WindowOptions};
    use ui_tokens::ThemeMode;

    use crate::a11y::MobileA11yAction;
    use crate::showcase::seed_showcase_state;
    use crate::state::{DocAction, DocMode, MobileSheet};
    use crate::views::MobileShellView;
    use crate::{Locale, MobileWorkspaceBridge};

    #[test]
    fn bridged_default_mode_action_respects_doc_actions_permissions() {
        for (case, journal, in_trash, read_only) in [
            ("writable page", false, false, false),
            ("writable journal", true, false, false),
            ("trashed page", false, true, false),
            ("journal in a read-only workspace", true, false, true),
        ] {
            let mut session = WorkspaceSession::new(
                "default-mode-test",
                "tester",
                410,
                HostKind::Native,
                "local",
                "https://app.affine.pro",
                100,
            )
            .unwrap();
            let (created, _) = session
                .create_document(
                    if journal { "2025-11-24" } else { "A page" },
                    affine_client::EditorDocMode::Page,
                    Some("test-doc"),
                    101,
                )
                .unwrap();
            let doc_id = created.id.0;
            if journal {
                session
                    .set_doc_journal_date(&doc_id, Some("2025-11-24"), 102)
                    .unwrap();
            }
            if in_trash {
                assert!(session.trash_document(&doc_id, 103).unwrap());
            }

            let mut bridge = MobileWorkspaceBridge::new(session);
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2025-11-24");
            crate::show_session_workspace(&mut state, bridge.session());
            bridge.open_document(&mut state, &doc_id, 104).unwrap();

            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform).run_embedded(|_| {});
            let shell = app.update(|cx| {
                crate::register_mobile_fonts(cx).expect("register mobile fonts");
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(state, cx);
                        shell.attach_workspace_bridge(bridge, 105).unwrap();
                        shell
                    })
                })
                .expect("open mobile test window")
            });

            app.update(|cx| {
                shell
                    .update(cx, |shell, _, _| {
                        let enabled = !in_trash && !read_only;
                        shell.state.active_workspace_mut().catalog_read_only = read_only;
                        assert_eq!(shell.state.page_doc_id(), Some(doc_id.as_str()), "{case}");
                        let doc = shell.state.active_workspace().doc(&doc_id).unwrap();
                        assert_eq!(doc.trashed, in_trash, "{case}");
                        assert_eq!(doc.primary_mode, DocMode::Page, "{case}");

                        let action = DocAction::DefaultMode(DocMode::Edgeless);
                        let rows = shell.state.doc_actions(&doc_id);
                        assert!(rows.contains(&action), "{case}");
                        if journal {
                            assert_eq!(rows.first(), Some(&DocAction::JournalActivity), "{case}");
                        }
                        assert_eq!(
                            shell.state.doc_action_enabled(&doc_id, action),
                            enabled,
                            "{case}"
                        );
                        shell.state.open_sheet(MobileSheet::DocActions, 106.0);

                        assert_eq!(
                            shell.perform_bridged_a11y_action(
                                "mobile.sheet.doc_action.default_mode",
                                MobileA11yAction::Activate,
                                110.0,
                            ),
                            Some(enabled),
                            "{case}"
                        );
                        let (sheet_after, mode_after) = if enabled {
                            (MobileSheet::None, DocMode::Edgeless)
                        } else {
                            (MobileSheet::DocActions, DocMode::Page)
                        };
                        assert_eq!(shell.state.active_sheet, sheet_after, "{case}");
                        assert_eq!(
                            shell
                                .state
                                .active_workspace()
                                .doc(&doc_id)
                                .unwrap()
                                .primary_mode,
                            mode_after,
                            "{case}"
                        );
                        let bridge = shell.workspace_bridge().unwrap();
                        let id = affine_store::directory::DocId::new(doc_id.as_str()).unwrap();
                        let persisted = bridge
                            .session()
                            .directory()
                            .lock_directory()
                            .get_doc(&id)
                            .unwrap()
                            .unwrap();
                        assert_eq!(persisted.mode.as_str(), mode_after.as_str(), "{case}");
                    })
                    .expect("update mobile shell");
            });
        }
    }
}

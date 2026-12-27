//! Workspace-bridged folder, trash, primary mode, tag, property, and journal mutations
//! on [`MobileShellView`].

use crate::views::MobileShellView;

impl MobileShellView {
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
        let is_journal = self
            .state
            .active_workspace()
            .doc_properties
            .iter()
            .any(|property| property.id == property_id && property.wire_type() == "journal");
        if is_journal {
            return self.pick_journal_property_date_action(&ws_id, &doc_id, date, now_ms);
        }
        self.set_doc_property_action(&ws_id, &doc_id, &property_id, date, now_ms)
    }

    /// Single authoritative UI entry point for `+ Add property`: create a workspace property of
    /// `kind`, named after its type, before the other properties.
    pub fn create_doc_property_action(
        &mut self,
        kind: affine_client::domain::PropertyKind,
        now_ms: f64,
    ) -> bool {
        let Some(wire) = crate::state::property_kind_wire(kind) else {
            return false;
        };
        self.create_doc_property_kind_action(wire, now_ms)
    }

    /// Create a workspace property of any `0.27.5` `WorkspacePropertyTypes` wire type `wire`
    /// before the other properties, skipping already-added singleton types (`tags`).
    pub fn create_doc_property_kind_action(&mut self, wire: &str, now_ms: f64) -> bool {
        if self.state.active_sheet != crate::state::MobileSheet::DocInfo
            || !self.state.can_create_workspace_property()
            || !crate::state::is_addable_property_kind(wire)
            || self.state.is_property_kind_added(wire)
            || !self.doc_info_bridge_matches_workspace()
        {
            return false;
        }
        let ws_id = self.state.active_workspace_id().to_string();
        let name = crate::views::property_wire_name(wire, self.state.locale());
        let time = self.doc_edit_time_ms(now_ms);
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return bridge
                .create_doc_property_by_wire(&mut self.state, &ws_id, wire, name, time)
                .unwrap_or_default();
        }
        // A workspace without a store picks the singleton ID or a random ID and a free name as
        // the store does.
        let id = if let Some(unique_id) = crate::state::property_kind_unique_id(wire) {
            unique_id.to_owned()
        } else {
            let Ok(seed) = blocksuite_playground_doc::try_random_client_id() else {
                return false;
            };
            format!("{seed:x}")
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
            .insert_doc_property_scoped_wire(&ws_id, &id, wire, &name)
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
}

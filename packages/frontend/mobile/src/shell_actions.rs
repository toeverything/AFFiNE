//! Authoritative workspace-bridged document lifecycle actions on [`MobileShellView`].

use affine_client::ClientResult;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::{
    state::MobileAppState, views::MobileShellView, workspace_bridge::MobileWorkspaceBridge,
};

impl MobileShellView {
    /// Construct a `MobileShellView` backed by an authoritative [`MobileWorkspaceBridge`].
    pub fn with_workspace_bridge(
        state: MobileAppState,
        mut bridge: MobileWorkspaceBridge,
        cx: &mut ui::Context<Self>,
    ) -> Self {
        let mut view = Self::new(state, cx);
        let now_ms = view.now_ms(cx).max(1.0) as i64;
        bridge.sync_into_state(&mut view.state, now_ms);
        view.workspace_bridge = Some(Arc::new(Mutex::new(bridge)));
        view
    }

    pub(crate) fn prepare_workspace_detach(&self, now_ms: i64) -> ClientResult<()> {
        let Some(shared) = &self.workspace_bridge else {
            return Ok(());
        };
        let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(not(target_family = "wasm"))]
        if let Some(connection) = &self.connection {
            let now_ms = (connection.now_ms)();
            if let Some(ws) = self
                .state
                .workspace_store
                .iter()
                .find(|ws| ws.scope.workspace_id == connection.workspace_id)
            {
                bridge.sync_from_workspace(ws, now_ms)?;
            }
            return connection.host.save_local(bridge.session_mut(), now_ms);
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
        self.prepare_workspace_detach(now_ms)?;
        self.mount_workspace_bridge(bridge, now_ms);
        Ok(())
    }

    pub(crate) fn mount_workspace_bridge(
        &mut self,
        mut bridge: MobileWorkspaceBridge,
        now_ms: i64,
    ) {
        #[cfg(not(target_family = "wasm"))]
        {
            self.connection = None;
        }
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
    /// The bridge stays mounted when the merge fails.
    pub fn take_workspace_bridge(
        &mut self,
        now_ms: i64,
    ) -> Option<ClientResult<MobileWorkspaceBridge>> {
        if let Err(error) = self.prepare_workspace_detach(now_ms) {
            return Some(Err(error));
        }
        let shared = self.workspace_bridge.take()?;
        let bridge = match Arc::try_unwrap(shared) {
            Ok(mutex) => mutex.into_inner().unwrap_or_else(|e| e.into_inner()),
            Err(shared) => {
                self.workspace_bridge = Some(shared);
                return Some(Err(affine_client::ClientError::Store(
                    "workspace sync is in progress".into(),
                )));
            }
        };
        #[cfg(not(target_family = "wasm"))]
        {
            self.connection = None;
        }
        Some(Ok(bridge))
    }

    /// Single authoritative UI entry point for opening a document by `doc_id`.
    pub fn open_doc_action(&mut self, doc_id: &str, now_ms: i64) -> bool {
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
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.create_and_open_document_in_folder(
                &mut self.state,
                "",
                folder_id,
                None,
                now_ms.max(1.0) as i64,
            ) {
                Ok(summary) => summary.id.as_str().to_string(),
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    String::new()
                }
            };
        }
        self.state.create_doc(folder_id, now_ms)
    }

    /// Single authoritative UI entry point for renaming a document.
    pub fn rename_doc_action(&mut self, doc_id: &str, new_title: &str, now_ms: i64) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.rename_document(&mut self.state, doc_id, new_title, now_ms) {
                Ok(changed) => changed,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
        }
        if let Some(doc) = self.state.active_workspace_mut().doc_mut(doc_id) {
            doc.title = new_title.to_string();
            return true;
        }
        false
    }

    /// Single authoritative UI entry point for opening or creating a journal document.
    ///
    /// When a live [`MobileWorkspaceBridge`] is mounted, errors never fall back to ephemeral
    /// in-memory UI state.
    pub fn open_or_create_journal_action(&mut self, date: &str, now_ms: f64) -> String {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.open_or_create_journal(
                &mut self.state,
                date,
                now_ms.max(1.0) as i64,
            ) {
                Ok(doc_id) => doc_id,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    String::new()
                }
            };
        }
        self.state.open_or_create_journal_for_date(date, now_ms)
    }

    /// Single authoritative UI entry point for toggling a document's favorite state.
    pub fn toggle_favorite_action(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.toggle_favorite(
                &mut self.state,
                ws_id,
                doc_id,
                now_ms.max(1.0) as i64,
            ) {
                Ok(changed) => changed,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
        }
        self.state.toggle_favorite_scoped(ws_id, doc_id)
    }

    /// Single authoritative UI entry point for creating a folder.
    pub fn create_folder_action(
        &mut self,
        parent_id: Option<&str>,
        name: &str,
        now_ms: f64,
    ) -> String {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.create_folder(
                &mut self.state,
                parent_id,
                name,
                now_ms.max(1.0) as i64,
            ) {
                Ok(fid) => fid,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    String::new()
                }
            };
        }
        self.state.create_folder(parent_id, name)
    }

    /// Single authoritative UI entry point for renaming a folder.
    pub fn rename_folder_action(&mut self, folder_id: &str, new_name: &str, now_ms: f64) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.rename_folder(
                &mut self.state,
                folder_id,
                new_name,
                now_ms.max(1.0) as i64,
            ) {
                Ok(changed) => changed,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
        }
        self.state.rename_folder(folder_id, new_name)
    }

    /// Single authoritative UI entry point for recursively deleting a folder subtree.
    pub fn delete_folder_action(&mut self, folder_id: &str, now_ms: f64) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.delete_folder_subtree(
                &mut self.state,
                folder_id,
                now_ms.max(1.0) as i64,
            ) {
                Ok(deleted) => !deleted.is_empty(),
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
        }
        self.state.delete_folder(folder_id)
    }

    /// Single authoritative UI entry point for restoring a trashed document.
    pub fn restore_doc_action(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.restore_document(
                &mut self.state,
                ws_id,
                doc_id,
                now_ms.max(1.0) as i64,
            ) {
                Ok(restored) => restored,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
        }
        self.state.restore_doc_scoped(ws_id, doc_id)
    }

    /// Single authoritative UI entry point for soft-deleting a document into Trash.
    pub fn move_doc_to_trash_action(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.trash_document(
                &mut self.state,
                ws_id,
                doc_id,
                now_ms.max(1.0) as i64,
            ) {
                Ok(trashed) => trashed,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
        }
        self.state.move_doc_to_trash_scoped(ws_id, doc_id, now_ms)
    }

    /// Single authoritative UI entry point for permanently deleting a trashed document.
    pub fn delete_doc_permanently_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        now_ms: f64,
    ) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.delete_document_permanently(
                &mut self.state,
                ws_id,
                doc_id,
                now_ms.max(1.0) as i64,
            ) {
                Ok(deleted) => deleted,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
        }
        self.state
            .delete_doc_permanently_scoped(ws_id, doc_id, now_ms)
    }

    /// Single authoritative UI entry point for changing a document's primary mode.
    pub fn set_doc_primary_mode_action(
        &mut self,
        ws_id: &str,
        doc_id: &str,
        mode: crate::state::DocMode,
        now_ms: f64,
    ) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.set_doc_primary_mode(
                &mut self.state,
                ws_id,
                doc_id,
                mode,
                now_ms.max(1.0) as i64,
            ) {
                Ok(changed) => changed,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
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
        let Some(tags) = self.state.toggled_doc_tags(doc_id, tag_id) else {
            return false;
        };
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.set_doc_tags(
                &mut self.state,
                ws_id,
                doc_id,
                tags,
                now_ms.max(1.0) as i64,
            ) {
                Ok(changed) => changed,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
        }
        self.state.set_doc_tags_scoped(ws_id, doc_id, tags)
    }

    /// Single authoritative UI entry point for removing a document's journal date.
    pub fn remove_journal_date_action(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) -> bool {
        if let Some(shared) = &self.workspace_bridge {
            let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
            return match bridge.remove_journal_date(
                &mut self.state,
                ws_id,
                doc_id,
                now_ms.max(1.0) as i64,
            ) {
                Ok(changed) => changed,
                Err(_) => {
                    self.state
                        .set_sync_status(affine_client::WorkspaceSyncStatus::Offline);
                    false
                }
            };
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
            "mobile.drawer.new_doc_btn" => {
                self.state.close_sheet(now_ms);
                self.create_doc_action(None, now_ms);
                Some(true)
            }
            "mobile.explorer.new_doc_btn" => {
                let folder_id = match self
                    .state
                    .active_workspace()
                    .history
                    .current()
                    .map(|e| &e.target)
                {
                    Some(affine_client::NavTarget::Folder(fid)) => Some(fid.clone()),
                    _ => None,
                };
                self.create_doc_action(folder_id.as_deref(), now_ms);
                Some(true)
            }
            "mobile.journals.card" | "mobile.journals.open_btn" | "mobile.journals.create_btn" => {
                let date = self.state.selected_journal_date.clone();
                self.open_or_create_journal_action(&date, now_ms);
                Some(true)
            }
            "mobile.sheet.doc_action.trash" => {
                let ws_id = self.state.active_workspace_id().to_string();
                let crate::state::MobileRoute::Page(doc_id) = self.state.route.clone() else {
                    return Some(false);
                };
                Some(self.move_doc_to_trash_action(&ws_id, &doc_id, now_ms))
            }
            "mobile.sheet.doc_action.default_mode"
                if self.state.active_sheet == crate::state::MobileSheet::DocActions =>
            {
                let ws_id = self.state.active_workspace_id().to_string();
                let doc_id = self.state.page_doc_id()?.to_string();
                let Some(crate::state::DocAction::DefaultMode(mode)) =
                    self.state.doc_actions(&doc_id).first().copied()
                else {
                    return Some(false);
                };
                self.state.close_sheet(now_ms);
                Some(self.set_doc_primary_mode_action(&ws_id, &doc_id, mode, now_ms))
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

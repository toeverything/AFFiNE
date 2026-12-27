//! Authoritative workspace-bridged accessibility actions on [`MobileShellView`].

use crate::views::MobileShellView;

impl MobileShellView {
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

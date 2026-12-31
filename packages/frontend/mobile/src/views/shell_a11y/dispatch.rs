//! Semantic and platform accessibility action dispatch for `MobileShellView`.

use affine_client::AccessibilityRole;
use ui::{Context, Window};

use crate::{
    a11y::{
        DATABASE_PREFIX, KEYBOARD_TOOLBAR_PREFIX, MobileA11yAction, parse_explorer_star_id,
        perform_a11y_action_with_layout,
    },
    state::{MobileRoute, MobileSheet, SettingsGroupId, SettingsOthersLink, SettingsPromoLink},
    views::{
        MobileShellView,
        settings::{MEMBERS_ROW_ID, SIGN_OUT_ROW_ID},
    },
};

fn is_settings_row(id: &str) -> bool {
    id.starts_with("mobile.settings.") && id != "mobile.settings.back_btn"
}

impl MobileShellView {
    pub fn perform_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if is_settings_row(node_id) {
            return self.perform_settings_row_a11y_action(node_id, action, cx);
        }
        if self.is_contributed_sheet_semantic_id(node_id) {
            return self.perform_contributed_sheet_a11y_action(node_id, action, None, cx);
        }
        if action == MobileA11yAction::Focus
            && (node_id.starts_with(DATABASE_PREFIX)
                || node_id.starts_with(KEYBOARD_TOOLBAR_PREFIX))
        {
            return self.focus_editor_a11y_control(node_id, cx);
        }
        if node_id.starts_with("mobile.home.")
            && self.state.route == MobileRoute::Home
            && self.state.active_sheet == MobileSheet::None
            && self.published_a11y_tree.nodes.contains_key(node_id)
        {
            if action == MobileA11yAction::Focus
                && (node_id.ends_with(".add") || node_id.ends_with(".toggle"))
            {
                self.state.focused_a11y_id = Some(node_id.to_string());
                cx.notify();
                return true;
            }
            if action == MobileA11yAction::Activate {
                if node_id == crate::home_model::HomeSection::Recent.id() {
                    self.toggle_home_section_action(crate::home_model::HomeSection::Recent);
                    cx.notify();
                    return true;
                }
                let model = crate::home_model::home_model(&mut self.state);
                let row_id = node_id.strip_suffix(".toggle").unwrap_or(node_id);
                if let Some(row) = model.rows.iter().find(|row| row.id == row_id) {
                    let now = self.now_ms(cx);
                    let changed = self.perform_home_row(row, row_id != node_id, now);
                    if changed {
                        cx.notify();
                    }
                    return changed;
                }
            }
        }
        let now_ms = self.now_ms(cx);
        if action == MobileA11yAction::Activate {
            if self.perform_export_a11y_action(node_id, cx)
                || self.perform_page_chrome_a11y_action(node_id, cx)
                || self.perform_collab_a11y_action(node_id, cx)
                || self.perform_context_a11y_action(node_id, cx)
            {
                cx.notify();
                return true;
            }
            if let Some(handled) = self.perform_doc_info_a11y_action(node_id, cx) {
                if handled {
                    cx.notify();
                }
                return handled;
            }
            if self.perform_async_cloud_a11y_action(node_id, cx) {
                cx.notify();
                return true;
            }
        }
        let route_activation = action == MobileA11yAction::Activate
            && self.state.active_sheet == MobileSheet::None
            && self.published_a11y_tree.nodes.contains_key(node_id);
        if route_activation {
            let changed = if let Some(row) = node_id.strip_prefix("mobile.explorer.card_menu.") {
                let Some(raw) = row.strip_prefix("mobile.explorer.doc.") else {
                    return false;
                };
                let Some((workspace, doc)) = crate::decode_scoped_doc_target(raw) else {
                    return false;
                };
                if workspace != self.state.active_workspace_id() {
                    return false;
                }
                self.state.open_explorer_doc_actions(doc, node_id, now_ms)
            } else if node_id == "mobile.tab.journals" {
                self.open_today_journal(now_ms)
            } else if let Some(date) = node_id
                .strip_prefix("mobile.page.journal_strip.day.")
                .or_else(|| node_id.strip_prefix("mobile.journals.day."))
            {
                self.pick_journal_day(date, now_ms)
            } else if matches!(
                node_id,
                "mobile.page.journal_strip.today_btn" | "mobile.journals.today_btn"
            ) {
                let today = self.state.today_date.clone();
                self.pick_journal_day(&today, now_ms)
            } else if node_id == "mobile.journals.open_btn" {
                let date = self.state.selected_journal_date.clone();
                self.pick_journal_day(&date, now_ms)
            } else if node_id == "mobile.journals.create_btn" {
                if self.state.route != MobileRoute::Journals
                    || self.state.active_workspace_read_only()
                {
                    return false;
                }
                let date = self.state.selected_journal_date.clone();
                !self.open_or_create_journal_action(&date, now_ms).is_empty()
            } else if node_id == crate::state::NEW_PAGE_ID {
                !self.create_doc_action(None, now_ms).is_empty()
            } else if let Some(doc_id) = node_id.strip_prefix("mobile.home.star.") {
                let ws_id = self.state.active_workspace_id().to_string();
                self.state.can_favorite_doc(&ws_id, doc_id)
                    && self.toggle_favorite_action(&ws_id, doc_id, now_ms)
            } else if let Some((ws_id, target)) = parse_explorer_star_id(node_id) {
                ws_id == self.state.active_workspace_id()
                    && self.toggle_favorite_target_action(ws_id, &target, now_ms)
            } else {
                return self.perform_other_a11y_action(node_id, action, now_ms, cx);
            };
            if changed {
                cx.notify();
            }
            return changed;
        }
        self.perform_other_a11y_action(node_id, action, now_ms, cx)
    }

    fn perform_settings_row_a11y_action(
        &mut self,
        id: &str,
        action: MobileA11yAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.route != MobileRoute::Settings
            || self.state.active_sheet_captures_input()
            || self.settings_a11y_scroll_pending
        {
            return false;
        }
        let Some(node) = self.published_a11y_tree.node(id) else {
            return false;
        };
        match action {
            MobileA11yAction::Focus => {
                self.state.focused_a11y_id = Some(id.to_string());
                cx.notify();
                true
            }
            MobileA11yAction::Activate
                if matches!(
                    node.role,
                    AccessibilityRole::Button | AccessibilityRole::Link
                ) =>
            {
                if let Some(link) = SettingsOthersLink::from_a11y_id(id) {
                    cx.open_url(link.url());
                    return true;
                }
                if let Some(link) = SettingsPromoLink::from_a11y_id(id) {
                    let Some(url) = link.url(self.state.cloud.registry.platform()) else {
                        return false;
                    };
                    cx.open_url(url);
                    return true;
                }
                match id {
                    MEMBERS_ROW_ID => {
                        self.open_members_action(Some(id), cx);
                        cx.notify();
                        true
                    }
                    SIGN_OUT_ROW_ID => self.activate_settings_sign_out(cx),
                    _ => SettingsGroupId::ALL
                        .into_iter()
                        .find(|group| {
                            id.strip_prefix("mobile.settings.row.") == Some(group.a11y_key())
                        })
                        .is_some_and(|group| self.activate_settings_group(group, cx)),
                }
            }
            _ => false,
        }
    }

    fn perform_setting_picker_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(kind) = self.state.active_sheet.setting_picker() else {
            return false;
        };
        if !node_id.starts_with(kind.a11y_prefix())
            || !self.published_a11y_tree.nodes.contains_key(node_id)
        {
            return false;
        }
        self.perform_a11y_action(node_id, action, cx)
    }

    /// Dispatch by node ID when the shell owns the platform accessibility action.
    /// `None` leaves the action to the platform, even if the node ID is unknown to the shell.
    pub fn perform_platform_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        if is_settings_row(node_id) {
            return Some(self.perform_settings_row_a11y_action(node_id, action, cx));
        }
        if node_id.starts_with("mobile.sheet.setting.") {
            return Some(self.perform_setting_picker_a11y_action(node_id, action, cx));
        }
        if self.is_contributed_sheet_semantic_id(node_id) {
            return Some(self.perform_contributed_sheet_a11y_action(
                node_id,
                action,
                Some(window),
                cx,
            ));
        }
        if action == MobileA11yAction::Focus && node_id.starts_with(KEYBOARD_TOOLBAR_PREFIX) {
            return Some(self.focus_editor_a11y_control(node_id, cx));
        }
        if action == MobileA11yAction::Activate {
            return self.activate_editor_a11y_control(node_id, window, cx);
        }
        None
    }

    fn perform_other_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        now_ms: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        if action == MobileA11yAction::Activate
            && self.state.active_sheet == MobileSheet::ExplorerDocActions
            && node_id.starts_with("mobile.sheet.explorer_doc.")
        {
            let changed = self.perform_explorer_menu_action(node_id, now_ms);
            if changed {
                cx.notify();
            }
            return changed;
        }
        if action == MobileA11yAction::Activate
            && self.state.active_sheet == MobileSheet::ExplorerMenu
            && node_id.starts_with("mobile.sheet.explorer_menu.")
        {
            let changed = self.perform_docs_menu_action(node_id, now_ms);
            if changed {
                cx.notify();
            }
            return changed;
        }
        let doc_write = node_id.starts_with("mobile.sheet.doc_info.tag.")
            || matches!(
                node_id,
                "mobile.sheet.doc_action.default_mode" | "mobile.sheet.doc_action.trash"
            );
        if action == MobileA11yAction::Activate
            && doc_write
            && self.state.page_doc_id().is_none_or(|id| {
                !self
                    .state
                    .can_write_doc(self.state.active_workspace_id(), id)
            })
        {
            return false;
        }
        if action == MobileA11yAction::Activate
            && node_id == "mobile.sheet.doc_action.favorite"
            && self.state.page_doc_id().is_none_or(|id| {
                !self.state.can_favorite_target(
                    self.state.active_workspace_id(),
                    &affine_store::workspace_db::FavoriteRef::new(
                        affine_store::workspace_db::FavoriteKind::Doc,
                        id,
                    ),
                )
            })
        {
            return false;
        }
        if action == MobileA11yAction::Activate {
            let target = [
                "app.sheet.trash_confirm.",
                "app.sheet.delete_confirm.",
                "mobile.page.trash_restore_btn.",
            ]
            .iter()
            .find_map(|prefix| node_id.strip_prefix(prefix))
            .and_then(crate::decode_scoped_doc_target)
            .or_else(|| {
                if node_id == "mobile.sheet.journal_conflict.remove_mark" {
                    Some((
                        self.state.active_workspace_id(),
                        self.state.journal_conflict_target()?,
                    ))
                } else {
                    None
                }
            });
            if target.is_some_and(|(ws, doc)| !self.state.can_write_doc(ws, doc)) {
                return false;
            }
        }
        if let Some(handled) = self.perform_bridged_a11y_action(node_id, action, now_ms) {
            if handled {
                cx.notify();
            }
            return handled;
        }
        if action == MobileA11yAction::Activate
            && node_id == "mobile.sheet.sign_in.change_email_btn"
        {
            self.cancel_native_auth();
        }
        let (vp_w, vp_h) = self.last_viewport;
        let safe_area = self.last_safe_area;
        let handled = self.update_device_preferences(|state| {
            perform_a11y_action_with_layout(state, node_id, action, now_ms, vp_w, vp_h, safe_area)
        });
        #[cfg(not(target_family = "wasm"))]
        let handled = self.detach_inactive_workspace(now_ms) && handled;
        if handled {
            cx.notify();
        }
        handled
    }
}

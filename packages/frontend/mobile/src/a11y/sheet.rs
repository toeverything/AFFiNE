//! Modal bottom-sheet accessibility tree builder.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState, ContextState,
};
use affine_i18n::Key;

use crate::{
    contributions::ContributedPresentation,
    locale_format,
    state::{
        DocAction, ExperimentalFlag, MobileAppState, MobileRoute, MobileSheet, TocEntry,
        VIEW_MODE_SWITCH,
    },
};

use super::{
    SafeAreaMetrics,
    sheet_doc_info::{ScrollFrame, insert_scroll_rows},
};

/// Fallback heading ID published when a contributed sheet emits no semantic nodes of its own.
pub(crate) const CONTRIBUTED_TITLE_A11Y_ID: &str = "mobile.sheet.contributed_title";

pub(super) fn insert_sheet_a11y_nodes(
    state: &mut MobileAppState,
    viewport_width: f32,
    viewport_height: f32,
    safe: SafeAreaMetrics,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
) -> String {
    // The panel sits on the keyboard while it shows (`WindowInsets::effective`).
    let safe_bottom = safe.bottom.max(safe.keyboard);
    let locale = state.locale();
    let compact = viewport_height < 460.0;
    let pad = if compact { 12.0 } else { 16.0 };
    let gap = if compact { 8.0 } else { 12.0 };
    let is_confirm_sheet = matches!(
        state.active_sheet,
        MobileSheet::ConfirmDeleteDoc
            | MobileSheet::ConfirmTrashDoc
            | MobileSheet::ConfirmSignOut
            | MobileSheet::AddServer
    );
    let header_block = if state.active_sheet == MobileSheet::DocActions {
        pad + 4.0 + gap
    } else if is_confirm_sheet {
        55.0 + 2.0 * gap
    } else {
        pad + 4.0 + gap + 44.0 + gap
    };

    let mut dialog_value: Option<String> = None;
    let mut intro_nodes: Vec<(String, AccessibilityRole, String, f32)> = Vec::new();
    let mut confirm_rows: Option<(String, String, String, String)> = None;
    let mut cols: Vec<Vec<(String, String, bool, f32)>> = Vec::new();
    // Rows of `cols` that switch a setting on and off: their flag is `checked`.
    let mut switch_rows = false;
    // Rows that do nothing now: no permission, or a request in flight.
    let mut disabled_rows: Vec<String> = Vec::new();
    // `Doc Info` and `Today's activity` scroll their rows at the content offsets of their views.
    let mut scroll_rows = None;
    match state.active_sheet {
        MobileSheet::LocationAndTrail => {
            let derivation = state.derive_breadcrumb();
            let cur_doc_id = match &state.route {
                MobileRoute::Page(id) => id.as_str(),
                _ => "",
            };
            let trail = if derivation.can_return_to_trail {
                &derivation.recoverable_trail
            } else {
                &derivation.trail
            };
            let mut trail_col: Vec<(String, String, bool, f32)> = trail
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    (
                        format!("mobile.sheet.trail.{i}"),
                        s.title.clone(),
                        s.is_current,
                        44.0,
                    )
                })
                .collect();
            let mut owner_col = Vec::new();
            if let ContextState::MultiLocation {
                owner_doc_id,
                options,
                ..
            } = &derivation.context
                && owner_doc_id != cur_doc_id
            {
                for (i, o) in options.iter().enumerate() {
                    owner_col.push((
                        format!("mobile.sheet.owner_loc.{i}"),
                        o.label.clone(),
                        o.selected,
                        44.0,
                    ));
                }
            }
            let mut loc_col: Vec<(String, String, bool, f32)> = derivation
                .current_doc_locations
                .iter()
                .enumerate()
                .map(|(i, o)| {
                    (
                        format!("mobile.sheet.loc.{i}"),
                        o.label.clone(),
                        o.selected,
                        46.0,
                    )
                })
                .collect();
            if derivation.can_return_to_trail {
                loc_col.push((
                    "mobile.sheet.use_trail_btn".to_string(),
                    Key::MobileShellUseTrailAction.t(locale).to_string(),
                    false,
                    44.0,
                ));
            }
            if compact {
                cols.push(trail_col);
                if !owner_col.is_empty() {
                    cols.push(owner_col);
                }
                cols.push(loc_col);
            } else {
                trail_col.extend(owner_col);
                trail_col.extend(loc_col);
                cols.push(trail_col);
            }
        }
        MobileSheet::WorkspaceSelector => {
            let mut rows = Vec::new();
            let groups = state.workspace_groups();
            let has_official_cloud_account = groups.iter().any(|g| {
                matches!(
                    g,
                    crate::state::WorkspaceSelectorGroup::Account { server_id, .. }
                        if server_id == affine_client::DEFAULT_CLOUD_SERVER_ID
                )
            });
            if !has_official_cloud_account {
                rows.push((
                    "mobile.sheet.ws.sign_in_btn".to_string(),
                    Key::CloudSignInSignInTitle.t(locale).to_string(),
                    false,
                    48.0,
                ));
            }
            for group in groups {
                let (is_cloud_group, indices, scope_id_opt) = match group {
                    crate::state::WorkspaceSelectorGroup::Local { workspaces } => {
                        (false, workspaces, None)
                    }
                    crate::state::WorkspaceSelectorGroup::Account {
                        server_id,
                        access,
                        workspaces,
                        ..
                    } => (
                        true,
                        workspaces,
                        (access == affine_client::AccountAccess::Active).then_some(server_id),
                    ),
                };
                let contains_active =
                    is_cloud_group && indices.contains(&state.active_workspace_idx);
                for i in indices {
                    let ws = &state.workspace_store[i];
                    let selected = i == state.active_workspace_idx;
                    let label = if is_cloud_group
                        && ws.sync_status != affine_client::WorkspaceSyncStatus::Synced
                    {
                        format!(
                            "{} · {}",
                            ws.summary.name,
                            locale_format::sync_status_label(locale, ws.sync_status)
                        )
                    } else {
                        ws.summary.name.clone()
                    };
                    rows.push((
                        format!("mobile.sheet.ws.{}", ws.summary.id),
                        label,
                        selected,
                        48.0,
                    ));
                    if !is_cloud_group && selected {
                        rows.push((
                            "mobile.sheet.ws.enable_cloud_btn".to_string(),
                            Key::MobileShellEnableCloudStart.t(locale).to_string(),
                            false,
                            44.0,
                        ));
                    }
                }
                if let Some(server_id) = scope_id_opt {
                    rows.push((
                        format!("mobile.sheet.ws.new_cloud.{server_id}"),
                        Key::MobileShellNewCloudWorkspace.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                }
                if contains_active {
                    rows.push((
                        "mobile.sheet.ws.members_btn".to_string(),
                        Key::MobileCollabMembersTitle.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                }
            }
            cols.push(rows);
        }
        MobileSheet::ConfirmDeleteDoc | MobileSheet::ConfirmTrashDoc => {
            let trash = state.active_sheet == MobileSheet::ConfirmTrashDoc;
            let kind = if trash { "trash" } else { "delete" };
            let (ws_id, doc_id) = state
                .pending_delete_target
                .clone()
                .unwrap_or_else(|| (state.active_workspace_id().to_string(), String::new()));
            let doc_title = state
                .workspace_store
                .iter()
                .find(|w| w.scope.workspace_id == ws_id)
                .and_then(|w| w.doc(&doc_id))
                .or_else(|| state.doc_by_id(&doc_id))
                .map(|d| d.display_title(state.locale()))
                .unwrap_or_else(|| doc_id.clone());
            let body = if trash {
                affine_i18n::mobile_shell_confirm_trash_body(locale, &doc_title)
            } else {
                Key::MobileShellConfirmDeleteBody.t(locale).to_string()
            };
            let scoped = crate::encode_scoped_doc_target(&ws_id, &doc_id);
            dialog_value = Some(if trash {
                body.clone()
            } else {
                format!("{doc_title}\n{body}")
            });
            if !trash {
                intro_nodes.push((
                    format!("app.sheet.delete_title.{scoped}"),
                    AccessibilityRole::Heading,
                    doc_title,
                    20.0,
                ));
            }
            intro_nodes.push((
                format!("app.sheet.{kind}_body.{scoped}"),
                AccessibilityRole::Document,
                body,
                if trash { 20.0 } else { 36.0 },
            ));
            confirm_rows = Some((
                format!("app.sheet.{kind}_cancel.{scoped}"),
                Key::MobileShellCancelLabel.t(locale).to_string(),
                format!("app.sheet.{kind}_confirm.{scoped}"),
                if trash {
                    Key::MobileShellConfirmTrashAction.t(locale)
                } else {
                    Key::MobileShellDeletePermanentlyLabel.t(locale)
                }
                .to_string(),
            ));
        }
        MobileSheet::ExplorerDocActions => {
            cols.push(
                crate::views::explorer_cards::menu_actions(state)
                    .into_iter()
                    .map(|(id, label, _)| (id.to_string(), label.to_string(), false, 44.0))
                    .collect(),
            );
        }
        MobileSheet::ExplorerMenu => {
            cols.push(
                crate::views::explorer_cards::docs_menu_actions(locale)
                    .into_iter()
                    .map(|(id, label, _)| (id.to_string(), label.to_string(), false, 44.0))
                    .collect(),
            );
        }
        MobileSheet::DocActions => {
            let doc_id = state.page_doc_id().unwrap_or_default().to_string();
            let view_mode = state.page_view_mode(&doc_id);
            let mut col: Vec<(String, String, bool, f32)> = VIEW_MODE_SWITCH
                .iter()
                .map(|(mode, label, id)| {
                    (
                        id.to_string(),
                        label.t(locale).to_string(),
                        *mode == view_mode,
                        22.0,
                    )
                })
                .collect();
            col.extend(state.doc_actions(&doc_id).into_iter().map(|action| {
                let id = action.a11y_id().to_string();
                if !state.doc_action_enabled(&doc_id, action) {
                    disabled_rows.push(id.clone());
                }
                (
                    id,
                    action.label(locale).to_string(),
                    action == (DocAction::Favorite { favorited: true }),
                    48.0,
                )
            }));
            cols.push(col);
        }
        MobileSheet::Export => {
            let rows: Vec<_> = state
                .export_formats()
                .map(|format| {
                    (
                        format.id().to_owned(),
                        format.label().to_owned(),
                        false,
                        48.0,
                    )
                })
                .collect();
            if state.export.busy() {
                disabled_rows.extend(rows.iter().map(|(id, _, _, _)| id.clone()));
            }
            if let Some(message) = state.export_status(locale) {
                intro_nodes.push((
                    "mobile.sheet.export.status".into(),
                    AccessibilityRole::Status,
                    message.into(),
                    36.0,
                ));
            }
            cols.push(rows);
        }
        MobileSheet::Toc => {
            cols.push(
                state
                    .page_session
                    .toc
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        (
                            format!("mobile.sheet.toc.{i}"),
                            e.text.clone(),
                            e.active,
                            TocEntry::ROW_H,
                        )
                    })
                    .collect(),
            );
        }
        MobileSheet::JournalConflicts => {
            let locale = state.locale();
            let doc_id = state.page_doc_id().unwrap_or_default();
            let mut col = Vec::new();
            for doc in state.listed_journal_conflicts() {
                let title = doc.display_title(locale);
                col.push((
                    format!("mobile.sheet.journal_conflict.doc.{}", doc.id),
                    format!("{title}, {}", Key::MobileShellJournalDuplicated.t(locale)),
                    doc.id == doc_id,
                    48.0,
                ));
                if state.can_write_doc(state.active_workspace_id(), &doc.id) {
                    col.push((
                        format!("mobile.sheet.journal_conflict.edit.{}", doc.id),
                        format!("{title}, {}", Key::MobileShellDocActionsTitle.t(locale)),
                        false,
                        0.0,
                    ));
                }
            }
            cols.push(col);
        }
        MobileSheet::JournalConflictOps => {
            cols.push(vec![
                (
                    "mobile.sheet.journal_conflict.remove_mark".to_string(),
                    Key::MobileShellJournalRemoveMark.t(locale).to_string(),
                    false,
                    48.0,
                ),
                (
                    "mobile.sheet.journal_conflict.trash".to_string(),
                    Key::MobileShellMoveToTrash.t(locale).to_string(),
                    false,
                    48.0,
                ),
            ]);
        }
        MobileSheet::AppearancePicker
        | MobileSheet::FontStylePicker
        | MobileSheet::LanguagePicker => {
            if let Some(kind) = state.active_sheet.setting_picker() {
                scroll_rows = Some(super::sheet_doc_info::setting_picker_rows(state, kind));
            }
        }
        MobileSheet::Experimental => {
            switch_rows = true;
            cols.push(
                ExperimentalFlag::ALL
                    .iter()
                    .map(|flag| {
                        (
                            flag.a11y_id(),
                            flag.name(locale).to_string(),
                            state.settings.flag(*flag),
                            64.0,
                        )
                    })
                    .collect(),
            );
        }
        MobileSheet::DocInfo => {
            scroll_rows = Some(super::sheet_doc_info::doc_info_rows(state, viewport_height));
        }
        MobileSheet::JournalActivity => {
            scroll_rows = Some(super::sheet_doc_info::journal_activity_rows(state));
        }
        MobileSheet::SignIn
        | MobileSheet::AddServer
        | MobileSheet::Account
        | MobileSheet::ConfirmSignOut
        | MobileSheet::EnableCloud => {
            disabled_rows = super::cloud_sheet::append_cloud_sheet_a11y_nodes(
                state,
                locale,
                &mut intro_nodes,
                &mut cols,
            );
        }
        MobileSheet::Members
        | MobileSheet::InviteAccept
        | MobileSheet::Share
        | MobileSheet::History => {
            disabled_rows = super::collab_sheet::append_collab_sheet_a11y_nodes(
                state,
                locale,
                &mut intro_nodes,
                &mut cols,
            );
        }
        MobileSheet::Comments | MobileSheet::Notifications => {
            disabled_rows = super::discussion_sheet::append_discussion_sheet_a11y_nodes(
                state,
                locale,
                &mut intro_nodes,
                &mut cols,
            );
        }
        MobileSheet::Contributed => {
            if let Some(title) = state.contrib_sheet_title.filter(|t| !t.is_empty()) {
                intro_nodes.push((
                    CONTRIBUTED_TITLE_A11Y_ID.to_string(),
                    AccessibilityRole::Heading,
                    title.to_string(),
                    24.0,
                ));
            }
        }
        MobileSheet::None => {}
    }

    if let Some((_, _, confirm_id, _)) = &confirm_rows
        && state
            .pending_delete_target
            .as_ref()
            .is_some_and(|(ws, doc)| !state.can_write_doc(ws, doc))
    {
        disabled_rows.push(confirm_id.clone());
    }
    let intro_gap = if intro_nodes.len() > 1 { 6.0 } else { 0.0 };
    let intro_h: f32 = intro_nodes.iter().map(|(_, _, _, h)| *h).sum::<f32>() + intro_gap;
    let max_col_h = if confirm_rows.is_some() {
        30.0 + intro_h + 10.0 + 44.0
    } else if let Some(rows) = &scroll_rows {
        rows.content_height()
    } else {
        cols.iter()
            .map(|c| 20.0 + c.iter().map(|(_, _, _, h)| *h).sum::<f32>())
            .fold(44.0_f32, f32::max)
    };
    let max_panel_h = (viewport_height - safe.top.max(24.0) - safe.keyboard).max(180.0);
    let panel_h = (header_block + max_col_h + pad).min(max_panel_h);
    let panel_y = (viewport_height - safe_bottom - panel_h).max(0.0);

    let mut sheet_children = Vec::new();
    let has_done_btn = !matches!(
        state.active_sheet,
        MobileSheet::ConfirmDeleteDoc
            | MobileSheet::ConfirmTrashDoc
            | MobileSheet::AddServer
            | MobileSheet::DocActions
    ) && !(state.active_sheet == MobileSheet::Contributed
        && state.contrib_sheet_presentation != ContributedPresentation::BottomSheet);
    if has_done_btn {
        let done_w = if state.active_sheet == MobileSheet::WorkspaceSelector {
            44.0_f32
        } else {
            56.0_f32
        };
        let done_x = if is_rtl {
            pad
        } else {
            (viewport_width - pad - done_w).max(0.0)
        };
        let header_y = panel_y + pad + 4.0 + gap;
        if state.active_sheet == MobileSheet::WorkspaceSelector && state.cloud.can_add_self_hosted()
        {
            let add_srv_x = if is_rtl {
                done_x + done_w + 4.0
            } else {
                (done_x - 44.0 - 4.0).max(0.0)
            };
            let add_srv_id = "mobile.sheet.ws.add_server_btn".to_string();
            nodes.insert(
                add_srv_id.clone(),
                AccessibilityNode {
                    id: add_srv_id.clone(),
                    role: AccessibilityRole::Button,
                    name: Key::MobileShellAddSelfHostedServer.t(locale).to_string(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: add_srv_x,
                        y: header_y,
                        width: 44.0,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            sheet_children.push(add_srv_id);
        }
        let done_id = "mobile.sheet.done_btn".to_string();
        nodes.insert(
            done_id.clone(),
            AccessibilityNode {
                id: done_id.clone(),
                role: AccessibilityRole::Button,
                name: if matches!(
                    state.active_sheet,
                    MobileSheet::ConfirmSignOut | MobileSheet::Export
                ) {
                    Key::MobileShellCancelLabel.t(locale).to_string()
                } else {
                    Key::MobileShellCloseLabel.t(locale).to_string()
                },
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: done_x,
                    y: header_y,
                    width: done_w,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        sheet_children.push(done_id);
    }

    let col_count = cols.len().max(1);
    let inner_w = (viewport_width - pad * 2.0).max(44.0);
    let col_gap = if col_count > 1 { 10.0 } else { 0.0 };
    let col_w = ((inner_w - col_gap * ((col_count - 1) as f32)) / (col_count as f32)).max(44.0);
    let content_top = panel_y + header_block;
    let panel_bottom = panel_y + panel_h;

    let card_inset = 15.0;
    let text_w = (inner_w - card_inset * 2.0).max(44.0);
    let mut intro_y = content_top + card_inset;
    for (idx, (id, role, name, h)) in intro_nodes.into_iter().enumerate() {
        if idx > 0 {
            intro_y += 6.0;
        }
        let clamped_y = intro_y.min((panel_bottom - h).max(content_top));
        nodes.insert(
            id.clone(),
            AccessibilityNode {
                id: id.clone(),
                role,
                name,
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: pad + card_inset,
                    y: clamped_y,
                    width: text_w,
                    height: h.min(panel_bottom - clamped_y).max(1.0),
                },
                children: Vec::new(),
            },
        );
        sheet_children.push(id);
        intro_y += h;
    }

    if let Some((cancel_id, cancel_name, confirm_id, confirm_name)) = confirm_rows {
        let btn_w = ((inner_w - 10.0) * 0.5).max(44.0);
        let btn_y =
            (content_top + 30.0 + intro_h + 10.0).min((panel_bottom - 44.0).max(content_top));
        let btn_h = 44.0_f32.min(panel_bottom - btn_y).max(1.0);
        let (cancel_x, confirm_x) = if is_rtl {
            (pad + btn_w + 10.0, pad)
        } else {
            (pad, pad + btn_w + 10.0)
        };
        for (id, name, x) in [
            (cancel_id, cancel_name, cancel_x),
            (confirm_id, confirm_name, confirm_x),
        ] {
            nodes.insert(
                id.clone(),
                AccessibilityNode {
                    id: id.clone(),
                    role: AccessibilityRole::Button,
                    name,
                    value: None,
                    state: AccessibilityState {
                        disabled: disabled_rows.contains(&id),
                        ..AccessibilityState::default()
                    },
                    focused: false,
                    bounds: AccessibilityBounds {
                        x,
                        y: btn_y,
                        width: btn_w,
                        height: btn_h,
                    },
                    children: Vec::new(),
                },
            );
            sheet_children.push(id);
        }
    }

    if let Some(rows) = scroll_rows {
        let height = state
            .sheet_list_viewport(viewport_height)
            .min(rows.content_height());
        let frame = ScrollFrame {
            x: pad + 1.0,
            width: (inner_w - 2.0).max(0.0),
            top: viewport_height - safe_bottom - pad - height,
            height,
            scroll_y: state.sheet_scroll_y,
            rtl: is_rtl,
        };
        insert_scroll_rows(rows, &frame, nodes, &mut sheet_children);
    }
    let scrolls = state.active_sheet == MobileSheet::Toc;
    for (c_idx, col) in cols.into_iter().enumerate() {
        let col_x = if is_rtl {
            (viewport_width - pad - ((c_idx + 1) as f32) * col_w - (c_idx as f32) * col_gap)
                .max(pad)
        } else {
            pad + (c_idx as f32) * (col_w + col_gap)
        };
        let mut y = content_top + 16.0;
        for (id, name, selected, h) in col {
            let is_switch = switch_rows;
            let (row_y, row_h) = if scrolls {
                (y - state.sheet_scroll_y, h)
            } else {
                let clamped_y = y.min((panel_bottom - h).max(content_top));
                (clamped_y, h.min(panel_bottom - clamped_y).max(1.0))
            };
            nodes.insert(
                id.clone(),
                AccessibilityNode {
                    id: id.clone(),
                    role: AccessibilityRole::Button,
                    name,
                    value: None,
                    state: AccessibilityState {
                        disabled: disabled_rows.contains(&id),
                        selected: selected && !is_switch,
                        checked: is_switch.then_some(selected),
                        ..AccessibilityState::default()
                    },
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: col_x,
                        y: row_y,
                        width: col_w,
                        height: row_h,
                    },
                    children: Vec::new(),
                },
            );
            sheet_children.push(id);
            y += h;
        }
    }

    let sheet_id = "app.sheet.dialog".to_string();
    let sheet_name = if state.active_sheet == MobileSheet::Contributed {
        state.contrib_sheet_title.unwrap_or("")
    } else {
        state.active_sheet.title(locale)
    };
    let (sheet_role, sheet_bounds) = if state.active_sheet == MobileSheet::Contributed {
        match state.contrib_sheet_presentation {
            ContributedPresentation::FullScreen => (
                AccessibilityRole::Dialog,
                AccessibilityBounds {
                    x: 0.0,
                    y: 0.0,
                    width: viewport_width,
                    height: viewport_height,
                },
            ),
            ContributedPresentation::BottomDock { captures_input } => (
                if captures_input {
                    AccessibilityRole::Dialog
                } else {
                    AccessibilityRole::Region
                },
                AccessibilityBounds {
                    x: 0.0,
                    y: panel_y,
                    width: viewport_width,
                    height: panel_h,
                },
            ),
            ContributedPresentation::BottomSheet => (
                AccessibilityRole::Dialog,
                AccessibilityBounds {
                    x: 0.0,
                    y: panel_y,
                    width: viewport_width,
                    height: panel_h,
                },
            ),
        }
    } else {
        (
            AccessibilityRole::Dialog,
            AccessibilityBounds {
                x: 0.0,
                y: panel_y,
                width: viewport_width,
                height: panel_h,
            },
        )
    };
    nodes.insert(
        sheet_id.clone(),
        AccessibilityNode {
            id: sheet_id.clone(),
            role: sheet_role,
            name: sheet_name.to_string(),
            value: dialog_value,
            state: AccessibilityState {
                expanded: Some(true),
                ..AccessibilityState::default()
            },
            focused: false,
            bounds: sheet_bounds,
            children: sheet_children,
        },
    );
    sheet_id
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use crate::{Locale, MobileSheet, a11y::build_accessibility_tree, seed_showcase_state};

    #[test]
    fn journal_conflicts_a11y_hides_edit_action_when_doc_is_not_writable() {
        for read_only in [false, true] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
            let conflict_doc_id = {
                let ws = state.active_workspace_mut();
                ws.catalog_read_only = read_only;
                let doc = ws.doc_mut("doc-journal").expect("journal doc");
                doc.journal_date = Some("2026-12-09".into());
                let dup = ws.doc_mut("doc-arch").expect("second doc");
                dup.journal_date = Some("2026-12-09".into());
                "doc-journal".to_string()
            };
            state.switch_tab(crate::MobileTab::Journals, 0.0);
            state.open_sheet(MobileSheet::JournalConflicts, 0.0);

            let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
            let doc_node = format!("mobile.sheet.journal_conflict.doc.{conflict_doc_id}");
            let edit_node = format!("mobile.sheet.journal_conflict.edit.{conflict_doc_id}");
            assert!(
                tree.nodes.contains_key(&doc_node),
                "conflict doc node must remain visible for read_only={read_only}"
            );
            assert_eq!(
                tree.nodes.contains_key(&edit_node),
                !read_only,
                "conflict edit node mismatch for read_only={read_only}"
            );
        }
    }
}

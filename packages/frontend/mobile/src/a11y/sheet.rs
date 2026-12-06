//! Modal bottom-sheet accessibility tree builder (every `MobileSheet`, the drawer included).

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState, ContextState,
};

use crate::{
    state::{
        DocAction, ExperimentalFlag, MobileAppState, MobileRoute, MobileSheet, TocEntry,
        VIEW_MODE_SWITCH,
    },
    views::{doc_info_rows, doc_info_tag_id},
};

use super::SafeAreaMetrics;

pub(super) fn insert_sheet_a11y_nodes(
    state: &mut MobileAppState,
    viewport_width: f32,
    viewport_height: f32,
    safe: SafeAreaMetrics,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
) -> String {
    let safe_bottom = safe.bottom;
    let strings = state.locale().strings();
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
    let header_block = if is_confirm_sheet {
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
                    strings.use_trail_action.to_string(),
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
            for group in state.workspace_groups() {
                let (indices, scope_id_opt) = match group {
                    crate::state::WorkspaceDrawerGroup::Local { workspaces } => (workspaces, None),
                    crate::state::WorkspaceDrawerGroup::Account {
                        server_id,
                        access,
                        workspaces,
                        ..
                    } => (
                        workspaces,
                        (access == affine_client::AccountAccess::Active).then_some(server_id),
                    ),
                };
                for i in indices {
                    let ws = &state.workspace_store[i];
                    rows.push((
                        format!("mobile.sheet.ws.{}", ws.summary.id),
                        ws.summary.name.clone(),
                        i == state.active_workspace_idx,
                        48.0,
                    ));
                }
                if let Some(server_id) = scope_id_opt {
                    rows.push((
                        format!("mobile.sheet.ws.new_cloud.{server_id}"),
                        strings.new_cloud_workspace.to_string(),
                        false,
                        44.0,
                    ));
                }
            }
            if !state.active_workspace().summary.is_cloud {
                rows.push((
                    "mobile.sheet.ws.enable_cloud_btn".to_string(),
                    strings.enable_cloud_start.to_string(),
                    false,
                    44.0,
                ));
            }
            if state.cloud.can_add_self_hosted() {
                rows.push((
                    "mobile.sheet.ws.add_server_btn".to_string(),
                    strings.add_self_hosted_server.to_string(),
                    false,
                    44.0,
                ));
            }
            rows.push((
                "mobile.sheet.ws.sign_in_btn".to_string(),
                if state.cloud.active_account_info().is_some() {
                    strings.account_title
                } else {
                    strings.sign_in_label
                }
                .to_string(),
                false,
                44.0,
            ));
            cols.push(rows);
        }
        MobileSheet::Backlinks => {
            let doc_id = match &state.route {
                MobileRoute::Page(id) => id.clone(),
                _ => String::new(),
            };
            let bl = state.backlinks_for(&doc_id);
            cols.push(
                bl.items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let title = state
                            .doc_by_id(&item.source_doc_id)
                            .map(|d| d.display_title(state.locale()))
                            .unwrap_or_else(|| item.source_doc_id.clone());
                        (format!("mobile.sheet.backlink.{i}"), title, false, 46.0)
                    })
                    .collect(),
            );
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
                strings.confirm_trash_body.replace("{title}", &doc_title)
            } else {
                strings.confirm_delete_body.to_string()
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
                strings.cancel_label.to_string(),
                format!("app.sheet.{kind}_confirm.{scoped}"),
                if trash {
                    strings.confirm_trash_action
                } else {
                    strings.delete_permanently_label
                }
                .to_string(),
            ));
        }
        MobileSheet::DocActions => {
            let doc_id = state.page_doc_id().unwrap_or_default().to_string();
            let view_mode = state.page_view_mode(&doc_id);
            let mut col: Vec<(String, String, bool, f32)> = VIEW_MODE_SWITCH
                .iter()
                .map(|(mode, label, id)| {
                    (
                        id.to_string(),
                        label(strings).to_string(),
                        *mode == view_mode,
                        22.0,
                    )
                })
                .collect();
            col.extend(state.doc_actions(&doc_id).into_iter().map(|action| {
                (
                    action.a11y_id().to_string(),
                    action.label(strings).to_string(),
                    action == (DocAction::Favorite { favorited: true }),
                    48.0,
                )
            }));
            cols.push(col);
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
                    format!("{title}, {}", strings.journal_duplicated),
                    doc.id == doc_id,
                    48.0,
                ));
                col.push((
                    format!("mobile.sheet.journal_conflict.edit.{}", doc.id),
                    format!("{title}, {}", strings.doc_actions_title),
                    false,
                    0.0,
                ));
            }
            cols.push(col);
        }
        MobileSheet::JournalConflictOps => {
            cols.push(vec![
                (
                    "mobile.sheet.journal_conflict.remove_mark".to_string(),
                    strings.journal_remove_mark.to_string(),
                    false,
                    48.0,
                ),
                (
                    "mobile.sheet.journal_conflict.trash".to_string(),
                    strings.move_to_trash.to_string(),
                    false,
                    48.0,
                ),
            ]);
        }
        MobileSheet::Experimental => {
            switch_rows = true;
            cols.push(
                ExperimentalFlag::ALL
                    .iter()
                    .map(|flag| {
                        (
                            flag.a11y_id(),
                            flag.name(strings).to_string(),
                            state.settings.flag(*flag),
                            64.0,
                        )
                    })
                    .collect(),
            );
        }
        MobileSheet::DocInfo => {
            let doc_id = state.page_doc_id().unwrap_or_default().to_string();
            let (times, links) = doc_info_rows(state, &doc_id);
            for (id, _, label, value) in times.into_iter().chain(links) {
                intro_nodes.push((
                    id.to_string(),
                    AccessibilityRole::Region,
                    format!("{label}: {value}"),
                    44.0,
                ));
            }
            switch_rows = true;
            let doc_tags = state
                .doc_by_id(&doc_id)
                .map(|d| d.tags.clone())
                .unwrap_or_default();
            cols.push(
                state
                    .active_workspace()
                    .tags
                    .iter()
                    .map(|(tag_id, name)| {
                        (
                            doc_info_tag_id(tag_id),
                            name.clone(),
                            doc_tags.contains(tag_id),
                            44.0,
                        )
                    })
                    .collect(),
            );
        }
        MobileSheet::WorkspaceDrawer => {
            let is_tablet = viewport_width >= 720.0 && !compact;
            let sections = state.drawer_sections();
            intro_nodes.push((
                "mobile.drawer.filter_bar".to_string(),
                AccessibilityRole::TextField,
                strings.drawer_filter_placeholder.to_string(),
                44.0,
            ));
            let mut items = vec![
                (
                    "mobile.drawer.close_btn".to_string(),
                    strings.close_label.to_string(),
                    false,
                    44.0,
                ),
                (
                    "mobile.drawer.account_btn".to_string(),
                    if state.cloud.active_account_info().is_some() {
                        strings.account_title
                    } else {
                        strings.sign_in_label
                    }
                    .to_string(),
                    false,
                    44.0,
                ),
                (
                    "mobile.drawer.switch_ws_btn".to_string(),
                    strings.switch_workspace.to_string(),
                    false,
                    44.0,
                ),
                (
                    "mobile.drawer.new_doc_btn".to_string(),
                    strings.new_doc_label.to_string(),
                    false,
                    44.0,
                ),
            ];
            if state.active_workspace_is_cloud() {
                items.insert(
                    3,
                    (
                        "mobile.drawer.members_btn".to_string(),
                        strings.collab.members_title.to_string(),
                        false,
                        44.0,
                    ),
                );
            }
            if !compact && !state.active_workspace().summary.is_cloud {
                items.push((
                    "mobile.drawer.enable_cloud_btn".to_string(),
                    strings.enable_cloud_start.to_string(),
                    false,
                    44.0,
                ));
            }
            if !state.drawer_filter.is_empty() {
                items.push((
                    "mobile.drawer.filter_clear_btn".to_string(),
                    strings.clear_label.to_string(),
                    false,
                    44.0,
                ));
            }
            if compact {
                for (id, title) in sections.all_docs.iter().take(2) {
                    items.push((
                        format!("mobile.drawer.doc.{id}"),
                        title.clone(),
                        false,
                        44.0,
                    ));
                }
            } else {
                for (id, title) in sections.favorites.iter().take(2) {
                    items.push((
                        format!("mobile.drawer.fav.{id}"),
                        title.clone(),
                        false,
                        44.0,
                    ));
                }
                if viewport_height >= 720.0 {
                    for (id, title) in sections.recent.iter().take(2) {
                        items.push((
                            format!("mobile.drawer.recent.{id}"),
                            title.clone(),
                            false,
                            44.0,
                        ));
                    }
                }
                for (id, title) in sections.all_docs.iter().take(if is_tablet { 6 } else { 3 }) {
                    items.push((
                        format!("mobile.drawer.doc.{id}"),
                        title.clone(),
                        false,
                        44.0,
                    ));
                }
            }
            cols.push(items);
        }
        MobileSheet::SignIn
        | MobileSheet::AddServer
        | MobileSheet::Account
        | MobileSheet::ConfirmSignOut
        | MobileSheet::EnableCloud => {
            super::cloud_sheet::append_cloud_sheet_a11y_nodes(
                state,
                strings,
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
                strings,
                &mut intro_nodes,
                &mut cols,
            );
        }
        MobileSheet::None => {}
    }

    let intro_gap = if intro_nodes.len() > 1 { 6.0 } else { 0.0 };
    let intro_h: f32 = intro_nodes.iter().map(|(_, _, _, h)| *h).sum::<f32>() + intro_gap;
    let max_col_h = if confirm_rows.is_some() {
        30.0 + intro_h + 10.0 + 44.0
    } else {
        cols.iter()
            .map(|c| 20.0 + c.iter().map(|(_, _, _, h)| *h).sum::<f32>())
            .fold(44.0_f32, f32::max)
    };
    let max_panel_h = (viewport_height - 24.0).max(180.0);
    let panel_h = (header_block + max_col_h + pad).min(max_panel_h);
    let panel_y = (viewport_height - safe_bottom - panel_h).max(0.0);

    let mut sheet_children = Vec::new();
    if !matches!(
        state.active_sheet,
        MobileSheet::ConfirmDeleteDoc
            | MobileSheet::ConfirmTrashDoc
            | MobileSheet::AddServer
            | MobileSheet::WorkspaceDrawer
    ) {
        let done_w = 56.0_f32;
        let done_x = if is_rtl {
            pad
        } else {
            (viewport_width - pad - done_w).max(0.0)
        };
        let done_id = "mobile.sheet.done_btn".to_string();
        nodes.insert(
            done_id.clone(),
            AccessibilityNode {
                id: done_id.clone(),
                role: AccessibilityRole::Button,
                name: if state.active_sheet == MobileSheet::ConfirmSignOut {
                    strings.cancel_label.to_string()
                } else {
                    strings.close_label.to_string()
                },
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: done_x,
                    y: panel_y + pad + 4.0 + gap,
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

    if let Some(field) = nodes.get_mut("mobile.drawer.filter_bar") {
        field.value = Some(state.drawer_filter.clone());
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
                    state: AccessibilityState::default(),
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

    let is_toc = state.active_sheet == MobileSheet::Toc;
    for (c_idx, col) in cols.into_iter().enumerate() {
        let col_x = if is_rtl {
            (viewport_width - pad - ((c_idx + 1) as f32) * col_w - (c_idx as f32) * col_gap)
                .max(pad)
        } else {
            pad + (c_idx as f32) * (col_w + col_gap)
        };
        let mut y = content_top + 16.0;
        for (id, name, selected, h) in col {
            let (row_y, row_h) = if is_toc {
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
                        selected: selected && !switch_rows,
                        checked: switch_rows.then_some(selected),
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
    let sheet_name = state.active_sheet.title(strings);
    nodes.insert(
        sheet_id.clone(),
        AccessibilityNode {
            id: sheet_id.clone(),
            role: AccessibilityRole::Dialog,
            name: sheet_name.to_string(),
            value: dialog_value,
            state: AccessibilityState {
                expanded: Some(true),
                ..AccessibilityState::default()
            },
            focused: false,
            bounds: AccessibilityBounds {
                x: 0.0,
                y: panel_y,
                width: viewport_width,
                height: panel_h,
            },
            children: sheet_children,
        },
    );
    sheet_id
}

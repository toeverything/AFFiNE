//! Route- and node-level semantic accessibility activation dispatch.

use affine_client::{DirectKind, FolderForestState, NavTarget, Origin};
use affine_i18n::Key;

use crate::{
    a11y::{
        SafeAreaMetrics, build_accessibility_tree_with_layout,
        sheet_actions::perform_sheet_a11y_action,
    },
    state::{MobileAppState, MobileBackCoordinator, MobileRoute, MobileSheet, MobileTab},
};

use super::{
    MobileA11yAction, derive_explorer_doc_origin, parse_explorer_star_id,
    scroll::{home_viewport_height, perform_focus_a11y_action, perform_scroll_a11y_action},
};

#[allow(clippy::too_many_arguments)]
pub(crate) fn perform_a11y_action_with_layout(
    state: &mut MobileAppState,
    node_id: &str,
    action: MobileA11yAction,
    now_ms: f64,
    viewport_width: f32,
    viewport_height: f32,
    safe_area: SafeAreaMetrics,
) -> bool {
    if action == MobileA11yAction::Dismiss {
        if state.active_sheet != MobileSheet::None {
            state.close_sheet(now_ms);
            return true;
        }
        return false;
    }

    if matches!(
        action,
        MobileA11yAction::ScrollForward | MobileA11yAction::ScrollBackward
    ) {
        return perform_scroll_a11y_action(
            state,
            node_id,
            action,
            viewport_width,
            viewport_height,
            safe_area,
        );
    }

    if action == MobileA11yAction::Focus {
        return perform_focus_a11y_action(
            state,
            node_id,
            viewport_width,
            viewport_height,
            safe_area,
        );
    }

    if state.active_sheet_isolates_background() {
        return perform_sheet_a11y_action(state, node_id, now_ms);
    }

    // Reject stale node IDs that are not present in the live semantic tree for the current
    // workspace, route, and viewport.
    if !build_accessibility_tree_with_layout(state, viewport_width, viewport_height, safe_area)
        .nodes
        .contains_key(node_id)
    {
        return false;
    }

    match node_id {
        "mobile.tab.home" => {
            state.switch_tab(MobileTab::Home, now_ms);
            true
        }
        "mobile.tab.explorer" => {
            state.switch_tab(MobileTab::Explorer, now_ms);
            true
        }
        "mobile.tab.journals" => {
            let today = state.today_date.clone();
            let reset = state.page_session.reset_journal_calendar();
            state.open_journal_date(&today, now_ms) || reset
        }
        "mobile.home.quick_search" => {
            state.open_home_search();
            true
        }
        "mobile.page.back_btn" | "mobile.settings.back_btn" | "mobile.page.not_found_back_btn" => {
            MobileBackCoordinator::handle_back(state, now_ms);
            true
        }
        "mobile.explorer.back_btn" => {
            let Some(parent_target) = explorer_back_parent_target(state) else {
                return false;
            };
            state.navigate_back_or_replace(parent_target, now_ms);
            true
        }
        "mobile.page.readonly_toggle" => state.toggle_page_readonly(),
        "mobile.page.show_chrome" => state.toggle_immersive_chrome().is_some(),
        "mobile.journals.conflicts_btn" => {
            state.open_sheet_from(
                MobileSheet::JournalConflicts,
                Some("mobile.journals.conflicts_btn"),
                now_ms,
            );
            true
        }
        "mobile.page.more_btn" => {
            state.open_sheet_from(
                MobileSheet::DocActions,
                Some("mobile.page.more_btn"),
                now_ms,
            );
            true
        }
        crate::views::page_doc_info_row::PAGE_INFO_ROW_ID => {
            if state
                .page_doc_id()
                .is_some_and(|doc_id| state.page_view_mode(doc_id) == crate::state::DocMode::Page)
            {
                state.open_sheet_from(
                    MobileSheet::DocInfo,
                    Some(crate::views::page_doc_info_row::PAGE_INFO_ROW_ID),
                    now_ms,
                );
                true
            } else {
                false
            }
        }
        "mobile.home.workspace_btn" => {
            state.open_sheet_from(
                MobileSheet::WorkspaceSelector,
                Some("mobile.home.workspace_btn"),
                now_ms,
            );
            true
        }
        crate::state::NEW_PAGE_ID => !state.create_doc(None, now_ms).is_empty(),
        "mobile.home.settings_btn" => {
            state.open_settings();
            true
        }
        "mobile.banner.reauth_btn" => {
            if let Some(info) = state.cloud.first_reauth_account().cloned() {
                state.open_sign_in_sheet(
                    Some(&info.scope),
                    None,
                    Some("mobile.banner.reauth_btn"),
                    now_ms,
                );
                true
            } else {
                false
            }
        }
        "mobile.search.clear_btn" => {
            state.search_query.clear();
            state.search_preedit = None;
            state.search_selection = 0..0;
            true
        }
        "mobile.search.cancel_btn" => {
            state.search_query.clear();
            state.search_preedit = None;
            state.search_selection = 0..0;
            if MobileBackCoordinator::handle_back(state, now_ms)
                == crate::state::BackOutcome::YieldToHostExit
            {
                state.switch_tab(MobileTab::Home, now_ms);
            }
            true
        }
        "mobile.search.create_doc_btn" => {
            if state.route != MobileRoute::Search || state.active_sheet != MobileSheet::None {
                return false;
            }
            let title = state.search_query.trim().to_string();
            if title.is_empty() || state.active_workspace_read_only() {
                return false;
            }
            let doc_id = state.create_doc(None, now_ms);
            if doc_id.is_empty() {
                return false;
            }
            if let Some(doc) = state.active_workspace_mut().doc_mut(&doc_id) {
                doc.title = title;
            }
            true
        }
        "mobile.journals.today_btn" => {
            let today = state.today_date.clone();
            state.open_journal_date(&today, now_ms)
        }
        _ if node_id.starts_with("mobile.home.doc.") => {
            let doc_id = &node_id["mobile.home.doc.".len()..];
            state.open_doc(doc_id, Origin::Direct(DirectKind::Home));
            true
        }
        "mobile.home.section.recent" => {
            state.toggle_home_section(crate::home_model::HomeSection::Recent);
            true
        }
        _ if node_id.starts_with("mobile.home.star.") => {
            let id = &node_id["mobile.home.star.".len()..];
            let ws = state.active_workspace().scope.workspace_id.clone();
            state.toggle_favorite_scoped(&ws, id)
        }
        _ if node_id.starts_with("mobile.home.") => {
            let model = crate::home_model::home_model(state);
            let geometry = crate::home_model::HomeGeometry::new(
                home_viewport_height(state, viewport_height, safe_area),
                state.home_scroll_y,
                &model,
            );
            model.rows[geometry.tree_window(&model).visible_range]
                .iter()
                .find(|row| {
                    row.id == node_id
                        || (row.disclosure().is_some()
                            && node_id.strip_suffix(".toggle") == Some(row.id.as_str()))
                })
                .is_some_and(|row| {
                    if row.id == node_id {
                        crate::home_model::activate_home_row(state, row)
                    } else {
                        state.toggle_home_disclosure(row)
                    }
                })
        }
        _ if node_id.starts_with("mobile.search.hit.") => {
            let doc_id = &node_id["mobile.search.hit.".len()..];
            state.open_doc(doc_id, Origin::Direct(DirectKind::Search));
            true
        }
        _ if node_id.starts_with("mobile.search.block.") => {
            let untitled = Key::MobileShellUntitledDoc.t(state.locale());
            let rows = state.search_block_rows(untitled);
            rows.into_iter()
                .find(|row| row.id == node_id)
                .is_some_and(|row| {
                    let origin = Origin::Direct(DirectKind::Search);
                    state.open_doc_block(&row.doc_id, &row.block_id, origin);
                    true
                })
        }
        _ if node_id.starts_with("mobile.search.collection.") => {
            let col_id = node_id["mobile.search.collection.".len()..].to_string();
            state.navigate_target(
                NavTarget::Collection(col_id),
                Origin::Direct(DirectKind::Search),
            );
            true
        }
        _ if node_id.starts_with("mobile.search.tag.") => {
            let tag_id = node_id["mobile.search.tag.".len()..].to_string();
            state.navigate_target(NavTarget::Tag(tag_id), Origin::Direct(DirectKind::Search));
            true
        }
        // Only a folder has a `+`; the `All Docs` tabs have none.
        "mobile.explorer.new_doc_btn" => {
            let Some(NavTarget::Folder(folder_id)) = state
                .active_workspace()
                .history
                .current()
                .map(|e| e.target.clone())
            else {
                return false;
            };
            state.create_doc(Some(&folder_id), now_ms);
            true
        }
        "mobile.journals.create_btn" => {
            let date = state.selected_journal_date.clone();
            !state
                .open_or_create_journal_for_date(&date, now_ms)
                .is_empty()
        }
        "mobile.journals.open_btn" => {
            let date = state.selected_journal_date.clone();
            state.open_journal_date(&date, now_ms)
        }
        _ if node_id.starts_with("mobile.page.trash_restore_btn.") => {
            let rest = &node_id["mobile.page.trash_restore_btn.".len()..];
            let Some((ws_id, doc_id)) = crate::decode_scoped_doc_target(rest) else {
                return false;
            };
            state.restore_doc_scoped(ws_id, doc_id)
        }
        _ if node_id.starts_with("mobile.page.trash_delete_btn.") => {
            let rest = &node_id["mobile.page.trash_delete_btn.".len()..];
            let Some((ws_id, doc_id)) = crate::decode_scoped_doc_target(rest) else {
                return false;
            };
            state.request_delete_doc_scoped(ws_id, doc_id, Some(node_id), now_ms)
        }
        "mobile.page.journal_strip.calendar_btn" => state.toggle_journal_calendar(),
        "mobile.page.journal_strip.prev_btn" => state.shift_journal_strip(-1),
        "mobile.page.journal_strip.next_btn" => state.shift_journal_strip(1),
        "mobile.page.journal_strip.today_btn" => {
            let today = state.today_date.clone();
            state.open_journal_date(&today, now_ms)
        }
        _ if node_id.starts_with("mobile.page.journal_strip.day.") => {
            let date = &node_id["mobile.page.journal_strip.day.".len()..];
            state.open_journal_date(date, now_ms)
        }
        _ if node_id.starts_with("mobile.journals.day.") => {
            let date = &node_id["mobile.journals.day.".len()..];
            state.open_journal_date(date, now_ms)
        }
        "mobile.explorer.tab.docs" => {
            state.navigate_target(NavTarget::AllDocs, Origin::Direct(DirectKind::AllDocs));
            true
        }
        "mobile.explorer.tab.collections" => {
            state.navigate_target(
                NavTarget::Collection(String::new()),
                Origin::Direct(DirectKind::AllDocs),
            );
            true
        }
        "mobile.explorer.tab.tags" => {
            state.navigate_target(
                NavTarget::Tag(String::new()),
                Origin::Direct(DirectKind::AllDocs),
            );
            true
        }
        crate::views::explorer_cards::DOCS_MORE_BTN => {
            state.open_sheet_from(
                MobileSheet::ExplorerMenu,
                Some(crate::views::explorer_cards::DOCS_MORE_BTN),
                now_ms,
            );
            true
        }
        _ if node_id.starts_with("mobile.explorer.card_menu.mobile.explorer.doc.") => {
            let raw = &node_id["mobile.explorer.card_menu.mobile.explorer.doc.".len()..];
            let Some((ws_id, doc_id)) = crate::decode_scoped_doc_target(raw) else {
                return false;
            };
            ws_id == state.active_workspace_id()
                && state.open_explorer_doc_actions(doc_id, node_id, now_ms)
        }
        _ if node_id.starts_with("mobile.explorer.folder.") => {
            let folder_id = node_id["mobile.explorer.folder.".len()..].to_string();
            state.navigate_target(
                NavTarget::Folder(folder_id),
                Origin::Direct(DirectKind::AllDocs),
            );
            true
        }
        _ if node_id.starts_with("mobile.explorer.star.") => {
            let Some((ws_id, target)) = parse_explorer_star_id(node_id) else {
                return false;
            };
            if ws_id != state.active_workspace_id() {
                return false;
            }
            state.toggle_favorite_target_scoped(ws_id, &target)
        }
        _ if node_id.starts_with("mobile.explorer.collection.") => {
            let col_id = node_id["mobile.explorer.collection.".len()..].to_string();
            state.navigate_target(
                NavTarget::Collection(col_id),
                Origin::Direct(DirectKind::AllDocs),
            );
            true
        }
        _ if node_id.starts_with("mobile.explorer.tag.") => {
            let tag_id = node_id["mobile.explorer.tag.".len()..].to_string();
            state.navigate_target(NavTarget::Tag(tag_id), Origin::Direct(DirectKind::AllDocs));
            true
        }
        _ if node_id.starts_with("mobile.explorer.doc.") => {
            let rest = &node_id["mobile.explorer.doc.".len()..];
            let Some((ws_id, doc_id)) = crate::decode_scoped_doc_target(rest) else {
                return false;
            };
            if ws_id != state.active_workspace_id() {
                return false;
            }
            let origin = derive_explorer_doc_origin(state, doc_id);
            state.open_doc(doc_id, origin);
            true
        }
        _ => false,
    }
}

fn explorer_back_parent_target(state: &mut MobileAppState) -> Option<NavTarget> {
    let target = state
        .active_workspace()
        .history
        .current()
        .map(|e| e.target.clone())?;
    match target {
        NavTarget::Folder(folder_id) => {
            if let FolderForestState::Ready(forest) = state.forest_state()
                && let Some(chain) = forest.folder_chain(&folder_id)
                && chain.len() >= 2
            {
                return Some(NavTarget::Folder(chain[chain.len() - 2].folder_id.clone()));
            }
            Some(NavTarget::AllDocs)
        }
        NavTarget::Collection(id) if !id.is_empty() => Some(NavTarget::Collection(String::new())),
        NavTarget::Tag(id) if !id.is_empty() => Some(NavTarget::Tag(String::new())),
        NavTarget::Collection(_) | NavTarget::Tag(_) | NavTarget::Trash => Some(NavTarget::AllDocs),
        _ => None,
    }
}

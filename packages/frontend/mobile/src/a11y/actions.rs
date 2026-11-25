//! `PlatformAccessibility` bridge sink, semantic action dispatcher, and structural validator.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use affine_client::{
    AccessibilityBounds, AccessibilityTree, DirectKind, FolderForestState, NavTarget, Origin,
    PlatformAccessibility,
};
use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::SharedString;

use crate::state::{
    MobileAppState, MobileBackCoordinator, MobileRoute, MobileSheet, MobileTab, TocEntry,
};

use super::sheet_actions::perform_sheet_a11y_action;

/// Semantic action invoked by a screen reader or platform accessibility bridge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobileA11yAction {
    Activate,
    Dismiss,
    Focus,
    ScrollForward,
    ScrollBackward,
}

impl From<affine_client::AccessibilityAction> for MobileA11yAction {
    fn from(value: affine_client::AccessibilityAction) -> Self {
        match value {
            affine_client::AccessibilityAction::Activate => Self::Activate,
            affine_client::AccessibilityAction::Dismiss => Self::Dismiss,
            affine_client::AccessibilityAction::Focus => Self::Focus,
            affine_client::AccessibilityAction::ScrollForward => Self::ScrollForward,
            affine_client::AccessibilityAction::ScrollBackward => Self::ScrollBackward,
        }
    }
}

/// Thread-safe in-memory [`PlatformAccessibility`] sink for hosts and integration tests.
#[derive(Clone, Debug, Default)]
pub struct InMemoryPlatformAccessibility {
    latest: Arc<Mutex<Option<AccessibilityTree>>>,
    publish_count: Arc<Mutex<usize>>,
    announcements: Arc<Mutex<Vec<(String, bool)>>>,
}

impl InMemoryPlatformAccessibility {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn latest_tree(&self) -> Option<AccessibilityTree> {
        self.latest.lock().ok().and_then(|g| g.clone())
    }

    pub fn publish_count(&self) -> usize {
        self.publish_count.lock().map(|g| *g).unwrap_or(0)
    }

    pub fn announcements(&self) -> Vec<(String, bool)> {
        self.announcements
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl PlatformAccessibility for InMemoryPlatformAccessibility {
    fn publish_tree(&mut self, tree: &AccessibilityTree) {
        if let Ok(mut slot) = self.latest.lock() {
            if slot.as_ref() == Some(tree) {
                return;
            }
            *slot = Some(tree.clone());
        }
        if let Ok(mut count) = self.publish_count.lock() {
            *count += 1;
        }
    }

    fn announce(&mut self, message: &str, polite: bool) {
        if let Ok(mut log) = self.announcements.lock() {
            log.push((message.to_string(), polite));
        }
    }
}

/// Overwrite semantic bounds in `tree` with real post-layout painted rectangles.
pub fn apply_measured_bounds(
    tree: &mut AccessibilityTree,
    measured: &HashMap<SharedString, AccessibilityBounds>,
) {
    for (id, node) in &mut tree.nodes {
        if let Some(bounds) = measured.get(id.as_str()) {
            node.bounds = *bounds;
        }
    }
}

/// Parse a workspace-scoped Explorer collection/tag favorite toggle node ID into `(ws_id, target)`.
pub(crate) fn parse_explorer_star_id(node_id: &str) -> Option<(&str, FavoriteRef)> {
    if let Some(rest) = node_id.strip_prefix("mobile.explorer.star.collection.") {
        let (ws_id, id) = crate::decode_scoped_doc_target(rest)?;
        return (!ws_id.is_empty() && !id.is_empty())
            .then(|| (ws_id, FavoriteRef::new(FavoriteKind::Collection, id)));
    }
    let rest = node_id.strip_prefix("mobile.explorer.star.tag.")?;
    let (ws_id, id) = crate::decode_scoped_doc_target(rest)?;
    (!ws_id.is_empty() && !id.is_empty()).then(|| (ws_id, FavoriteRef::new(FavoriteKind::Tag, id)))
}

/// Derive the navigation [`Origin`] for opening `doc_id` from the current Explorer context.
///
/// Shared by both visual Explorer row clicks and semantic `perform_a11y_action` activations so
/// folder placements, collections, tags, and All Docs / Trash produce identical breadcrumbs.
pub fn derive_explorer_doc_origin(state: &mut MobileAppState, doc_id: &str) -> Origin {
    let target = state
        .active_workspace()
        .history
        .current()
        .map(|e| e.target.clone())
        .unwrap_or(NavTarget::AllDocs);
    match target {
        NavTarget::Folder(folder_id) => {
            if let FolderForestState::Ready(forest) = state.forest_state()
                && let Some(placement) = forest
                    .doc_links_in_folder(&folder_id)
                    .into_iter()
                    .find(|p| p.doc_id == doc_id)
            {
                return Origin::Placement {
                    link_id: placement.link_id.clone(),
                };
            }
            Origin::Direct(DirectKind::AllDocs)
        }
        NavTarget::Collection(col_id) if !col_id.is_empty() => Origin::Collection(col_id),
        NavTarget::Tag(tag_id) if !tag_id.is_empty() => Origin::Tag(tag_id),
        _ => Origin::Direct(DirectKind::AllDocs),
    }
}

/// Dispatch a semantic accessibility action against `node_id` on `state` using the default
/// `390x844` mobile viewport and zero safe-area insets.
///
/// While any modal sheet is open (`state.active_sheet != MobileSheet::None`), background nodes
/// outside the active sheet are rejected so screen-reader actions cannot leak behind a modal.
pub fn perform_a11y_action(
    state: &mut MobileAppState,
    node_id: &str,
    action: MobileA11yAction,
    now_ms: f64,
) -> bool {
    perform_a11y_action_with_viewport(
        state,
        node_id,
        action,
        now_ms,
        390.0,
        844.0,
        super::SafeAreaMetrics::default(),
    )
}

/// Dispatch a semantic accessibility action against `node_id` on `state` using the given
/// viewport dimensions and four-edge safe-area insets.
pub fn perform_a11y_action_with_viewport(
    state: &mut MobileAppState,
    node_id: &str,
    action: MobileA11yAction,
    now_ms: f64,
    viewport_width: f32,
    viewport_height: f32,
    safe_area: super::SafeAreaMetrics,
) -> bool {
    perform_a11y_action_with_layout(
        state,
        node_id,
        action,
        now_ms,
        viewport_width,
        viewport_height,
        safe_area,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn perform_a11y_action_with_layout(
    state: &mut MobileAppState,
    node_id: &str,
    action: MobileA11yAction,
    now_ms: f64,
    viewport_width: f32,
    viewport_height: f32,
    safe_area: super::SafeAreaMetrics,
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
        if state.active_sheet == MobileSheet::DocInfo {
            let visible = state.sheet_extent.viewport;
            let prev = state.sheet_scroll_y;
            let step = (visible - 44.0).max(44.0);
            let delta = if action == MobileA11yAction::ScrollForward {
                step
            } else {
                -step
            };
            state.sheet_scroll_y = (prev + delta).clamp(0.0, state.sheet_extent.max_scroll());
            return state.sheet_scroll_y != prev;
        }
        if state.active_sheet_isolates_background() {
            return false;
        }
        if state.route == MobileRoute::Home {
            return scroll_home(
                state,
                node_id,
                action,
                viewport_width,
                viewport_height,
                safe_area,
            );
        }
        // The week strip of Journals: forward is the next week, as a swipe toward the start.
        if node_id == crate::views::JOURNALS_WEEK_STRIP && state.route == MobileRoute::Journals {
            let step = if action == MobileA11yAction::ScrollForward {
                7
            } else {
                -7
            };
            let date = crate::views::shift_iso_date(&state.selected_journal_date, step);
            state.select_journal_date(&date);
            return true;
        }
        if node_id == crate::views::JOURNAL_MONTH_VIEWPORT
            && state.page_session.journal_month_expanded
            && let Some(date) = state
                .page_doc_id()
                .and_then(|id| state.journal_strip_date(id))
        {
            let height = crate::views::month_weeks(&date).len() as f32 * 48.0;
            let visible = crate::views::journal_month_viewport_height(
                viewport_height - safe_area.top - safe_area.bottom,
            );
            let max_scroll = (height - visible).max(0.0);
            let prev = state
                .page_session
                .journal_month_scroll_y
                .clamp(0.0, max_scroll);
            let step = (visible - 48.0).max(48.0);
            state.page_session.journal_month_scroll_y = (prev
                + if action == MobileA11yAction::ScrollForward {
                    step
                } else {
                    -step
                })
            .clamp(0.0, max_scroll);
            return state.page_session.journal_month_scroll_y != prev;
        }
        if state.route == MobileRoute::Search {
            return super::routes::scroll_search(
                state,
                node_id,
                action,
                viewport_width,
                viewport_height,
                safe_area,
            );
        }
        if state.route != MobileRoute::Explorer {
            return false;
        }
        let valid_scroll_target = node_id == "mobile.explorer.scroll_viewport"
            || node_id == "app.main"
            || node_id.starts_with("mobile.explorer.");
        if !valid_scroll_target
            || !super::build_accessibility_tree_with_layout(
                state,
                viewport_width,
                viewport_height,
                safe_area,
            )
            .nodes
            .contains_key(node_id)
        {
            return false;
        }
        let (avail_h, max_scroll) =
            super::explorer::explorer_scroll_metrics(state, viewport_height, safe_area);
        let step = (avail_h - 46.0).max(46.0);
        let prev = state.explorer_scroll_y.clamp(0.0, max_scroll);
        let delta = if action == MobileA11yAction::ScrollForward {
            step
        } else {
            -step
        };
        state.scroll_explorer_by(delta, max_scroll);
        return (state.explorer_scroll_y - prev).abs() > 0.5;
    }

    if action == MobileA11yAction::Focus {
        if state.active_sheet == MobileSheet::Toc
            && let Some(index) = node_id
                .strip_prefix("mobile.sheet.toc.")
                .and_then(|index| index.parse::<usize>().ok())
            && index < state.page_session.toc.len()
        {
            let top = index as f32 * TocEntry::ROW_H;
            let extent = state.sheet_extent;
            state.sheet_scroll_y = state
                .sheet_scroll_y
                .max(top + TocEntry::ROW_H - extent.viewport)
                .min(top)
                .clamp(0.0, extent.max_scroll());
            state.focused_a11y_id = Some(node_id.to_string());
            return true;
        }
        let tree = super::build_accessibility_tree_with_layout(
            state,
            viewport_width,
            viewport_height,
            safe_area,
        );
        if tree.nodes.contains_key(node_id) {
            state.focused_a11y_id = Some(node_id.to_string());
            return true;
        }
        return false;
    }

    if state.active_sheet_isolates_background() {
        return perform_sheet_a11y_action(state, node_id, now_ms);
    }

    // Reject stale node IDs that are not present in the live semantic tree for the current
    // workspace, route, and viewport.
    if !super::build_accessibility_tree_with_layout(
        state,
        viewport_width,
        viewport_height,
        safe_area,
    )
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

fn home_viewport_height(state: &MobileAppState, height: f32, safe: super::SafeAreaMetrics) -> f32 {
    let banner = if state.cloud.first_reauth_account().is_some() {
        crate::views::REAUTH_BANNER_H
    } else {
        0.0
    };
    let tab = if state.route.shows_tabbar(safe.keyboard > 0.0) {
        crate::state::TAB_BAR_HEIGHT
    } else {
        0.0
    };
    ((height - safe.top - safe.bottom - banner).max(160.0) - tab - crate::home_model::HEADER_H)
        .max(0.0)
}

fn scroll_home(
    state: &mut MobileAppState,
    node_id: &str,
    action: MobileA11yAction,
    width: f32,
    height: f32,
    safe: super::SafeAreaMetrics,
) -> bool {
    use crate::home_model::{HomeGeometry, ROW_H, clamp_scroll, home_model, recent_max_scroll};
    let model = home_model(state);
    let geometry = HomeGeometry::new(
        home_viewport_height(state, height, safe),
        state.home_scroll_y,
        &model,
    );
    let direction = if action == MobileA11yAction::ScrollForward {
        1.0
    } else {
        -1.0
    };
    if node_id == "mobile.home.recent.viewport" {
        let width = (width - safe.left - safe.right).max(44.0);
        let previous = state.home.recent_scroll_x;
        state.home.recent_scroll_x = clamp_scroll(
            previous + direction * (crate::home_model::CARD_W + crate::home_model::CARD_GAP),
            recent_max_scroll(model.recent.len(), width),
        );
        return state.home.recent_scroll_x != previous;
    }
    if node_id == "app.main" || node_id.starts_with("mobile.home.") {
        state.home_scroll_y = clamp_scroll(
            geometry.scroll_y + direction * (geometry.viewport_h - ROW_H).max(ROW_H),
            geometry.max_scroll,
        );
        return state.home_scroll_y != geometry.scroll_y;
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use affine_client::{
        AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
        AccessibilityTree, PlatformAccessibility,
    };

    use super::InMemoryPlatformAccessibility;

    fn sample_tree() -> AccessibilityTree {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "app.root".to_string(),
            AccessibilityNode {
                id: "app.root".to_string(),
                role: AccessibilityRole::Application,
                name: "AFFiNE Mobile".to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: 0.0,
                    y: 0.0,
                    width: 390.0,
                    height: 844.0,
                },
                children: vec!["mobile.home.doc.1".to_string()],
            },
        );
        nodes.insert(
            "mobile.home.doc.1".to_string(),
            AccessibilityNode {
                id: "mobile.home.doc.1".to_string(),
                role: AccessibilityRole::Button,
                name: "Architecture Notes".to_string(),
                value: Some("Updated today".to_string()),
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: 16.0,
                    y: 120.0,
                    width: 358.0,
                    height: 52.0,
                },
                children: Vec::new(),
            },
        );
        AccessibilityTree {
            root_id: "app.root".to_string(),
            nodes,
        }
    }

    #[test]
    fn in_memory_a11y_publish_dedups_equal_trees_and_republishes_changes() {
        let mut sink = InMemoryPlatformAccessibility::new();
        let baseline = sample_tree();
        assert_eq!(sink.publish_count(), 0);
        assert!(sink.latest_tree().is_none());

        // First publish stores the tree and increments the count.
        sink.publish_tree(&baseline);
        assert_eq!(sink.publish_count(), 1);
        assert_eq!(sink.latest_tree().as_ref(), Some(&baseline));

        // Identical steady-state frames skip redundant clones and publishes.
        for _ in 0..60 {
            sink.publish_tree(&baseline);
        }
        assert_eq!(sink.publish_count(), 1);
        assert_eq!(sink.latest_tree().as_ref(), Some(&baseline));

        // Any node field or structural mutation triggers a fresh publish.
        let mutations: [(&str, fn(&mut AccessibilityTree)); 6] = [
            ("node label change", |tree| {
                tree.nodes.get_mut("mobile.home.doc.1").unwrap().name = "Updated Title".to_string();
            }),
            ("node bounds.y change", |tree| {
                tree.nodes.get_mut("mobile.home.doc.1").unwrap().bounds.y += 12.5;
            }),
            ("node value change", |tree| {
                tree.nodes.get_mut("mobile.home.doc.1").unwrap().value = Some("Pinned".to_string());
            }),
            ("node focus change", |tree| {
                tree.nodes.get_mut("mobile.home.doc.1").unwrap().focused = true;
            }),
            ("node state change", |tree| {
                tree.nodes
                    .get_mut("mobile.home.doc.1")
                    .unwrap()
                    .state
                    .selected = true;
            }),
            ("child structure change", |tree| {
                tree.nodes
                    .get_mut("app.root")
                    .unwrap()
                    .children
                    .push("mobile.home.doc.2".to_string());
                tree.nodes.insert(
                    "mobile.home.doc.2".to_string(),
                    AccessibilityNode {
                        id: "mobile.home.doc.2".to_string(),
                        role: AccessibilityRole::Button,
                        name: "Second Doc".to_string(),
                        value: None,
                        state: AccessibilityState::default(),
                        focused: false,
                        bounds: AccessibilityBounds {
                            x: 16.0,
                            y: 180.0,
                            width: 358.0,
                            height: 52.0,
                        },
                        children: Vec::new(),
                    },
                );
            }),
        ];

        let mut current = baseline;
        let mut expected_count = 1usize;
        for (case, mutate) in mutations {
            mutate(&mut current);
            sink.publish_tree(&current);
            expected_count += 1;
            assert_eq!(
                sink.publish_count(),
                expected_count,
                "expected publish on {case}"
            );
            assert_eq!(
                sink.latest_tree().as_ref(),
                Some(&current),
                "expected latest_tree update on {case}"
            );

            // Repeating the mutated snapshot stays deduplicated.
            sink.publish_tree(&current);
            assert_eq!(
                sink.publish_count(),
                expected_count,
                "expected dedup after {case}"
            );
        }
    }
}

//! Accessibility scroll and focus handlers for mobile shell routes and modal sheets.

use crate::{
    a11y::{
        SafeAreaMetrics, build_accessibility_tree_with_layout, explorer::explorer_scroll_metrics,
        routes::scroll_search,
    },
    state::{MobileAppState, MobileRoute, MobileSheet, TocEntry},
};

use super::MobileA11yAction;

pub(super) fn perform_scroll_a11y_action(
    state: &mut MobileAppState,
    node_id: &str,
    action: MobileA11yAction,
    viewport_width: f32,
    viewport_height: f32,
    safe_area: SafeAreaMetrics,
) -> bool {
    if matches!(
        state.active_sheet,
        MobileSheet::DocInfo | MobileSheet::LanguagePicker
    ) {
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
        return scroll_search(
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
        || !build_accessibility_tree_with_layout(state, viewport_width, viewport_height, safe_area)
            .nodes
            .contains_key(node_id)
    {
        return false;
    }
    let (avail_h, max_scroll) = explorer_scroll_metrics(state, viewport_height, safe_area);
    let step = (avail_h - 46.0).max(46.0);
    let prev = state.explorer_scroll_y.clamp(0.0, max_scroll);
    let delta = if action == MobileA11yAction::ScrollForward {
        step
    } else {
        -step
    };
    state.scroll_explorer_by(delta, max_scroll);
    (state.explorer_scroll_y - prev).abs() > 0.5
}

pub(super) fn perform_focus_a11y_action(
    state: &mut MobileAppState,
    node_id: &str,
    viewport_width: f32,
    viewport_height: f32,
    safe_area: SafeAreaMetrics,
) -> bool {
    if state.active_sheet == MobileSheet::LanguagePicker
        && let Some(code) = node_id.strip_prefix("mobile.sheet.setting.language.")
        && let Some(index) = crate::Locale::ALL.iter().position(|loc| loc.code() == code)
    {
        const LIST_BORDER: f32 = 1.0;
        let row_h = crate::state::SettingPickerKind::ROW_H;
        let row_top = LIST_BORDER + index as f32 * row_h;
        let scroll_top = if index == 0 { 0.0 } else { row_top };
        let scroll_bottom = if index + 1 == crate::Locale::ALL.len() {
            row_top + row_h + LIST_BORDER
        } else {
            row_top + row_h
        };
        let extent = state.sheet_extent;
        state.sheet_scroll_y = state
            .sheet_scroll_y
            .max(scroll_bottom - extent.viewport)
            .min(scroll_top)
            .clamp(0.0, extent.max_scroll());
        state.focused_a11y_id = Some(node_id.to_string());
        return true;
    }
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
    let tree =
        build_accessibility_tree_with_layout(state, viewport_width, viewport_height, safe_area);
    if tree.nodes.contains_key(node_id) {
        state.focused_a11y_id = Some(node_id.to_string());
        return true;
    }
    false
}

pub(super) fn home_viewport_height(
    state: &MobileAppState,
    height: f32,
    safe: SafeAreaMetrics,
) -> f32 {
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
    safe: SafeAreaMetrics,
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

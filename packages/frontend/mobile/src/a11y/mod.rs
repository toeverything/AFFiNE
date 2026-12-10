//! Production frame-1 accessibility semantic tree builder, `PlatformAccessibility` bridge sink,
//! semantic action dispatcher, and structural validator.

mod actions;
mod cloud_sheet;
mod collab_sheet;
mod discussion_sheet;
mod explorer;
mod page;
mod probe;
mod routes;
mod sheet;
mod sheet_actions;
mod sheet_doc_info;

pub use actions::{
    InMemoryPlatformAccessibility, MobileA11yAction, apply_measured_bounds,
    derive_explorer_doc_origin, perform_a11y_action, perform_a11y_action_with_viewport,
};
pub(crate) use actions::{parse_explorer_star_id, perform_a11y_action_with_layout};
pub use probe::{A11yBoundsMap, a11y_bounds_probe, a11y_bounds_probe_border};
pub(crate) use probe::{a11y_bounds_probe_clipped, a11y_bounds_probe_clipped_border};

pub(crate) use page::measure_page_content;
pub(crate) use routes::{
    SEARCH_A11Y_OVERSCAN_BOTTOM, SEARCH_A11Y_OVERSCAN_TOP, search_avail_height,
    search_content_height, search_doc_hit_row_height, search_has_exact_title_hit,
};

use std::collections::{BTreeMap, HashSet};

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    AccessibilityTree,
};
use affine_i18n::Key;

use crate::{
    locale_format::{SETTINGS_GROUPS, WEEKDAY_SHORT},
    state::{
        MobileAppState, MobileRoute, MobileSheet, MobileTab, SettingRowInteraction, SettingsGroupId,
    },
};

use self::{
    explorer::insert_explorer_a11y_nodes,
    page::insert_page_a11y_nodes,
    routes::{insert_journals_a11y_nodes, insert_search_a11y_nodes},
    sheet::insert_sheet_a11y_nodes,
};

/// Four-edge physical safe-area insets and the software keyboard height in logical points for
/// accessibility geometry alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SafeAreaMetrics {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    /// Height of the software keyboard over the bottom edge (`0` while it is down).
    pub keyboard: f32,
}

/// Build the production accessibility tree for the current mobile shell state and viewport.
pub fn build_accessibility_tree(
    state: &mut MobileAppState,
    viewport_width: f32,
    viewport_height: f32,
) -> AccessibilityTree {
    build_accessibility_tree_with_layout(
        state,
        viewport_width,
        viewport_height,
        SafeAreaMetrics::default(),
    )
}

/// Build the production accessibility tree using the four safe-area insets.
///
/// While a modal sheet is open (`state.active_sheet != MobileSheet::None`), background landmarks
/// and controls are pruned so screen readers interact exclusively with the active dialog.
pub fn build_accessibility_tree_with_layout(
    state: &mut MobileAppState,
    viewport_width: f32,
    viewport_height: f32,
    safe: SafeAreaMetrics,
) -> AccessibilityTree {
    build_frame_accessibility_tree(state, viewport_width, viewport_height, safe, false)
}

/// Build the accessibility tree of one frame. With `defer_page_blocks`, a live editor shows the
/// document of the `Page` route in Page mode, and `measure_page_content` adds the document
/// blocks that it paints in this frame.
pub(crate) fn build_frame_accessibility_tree(
    state: &mut MobileAppState,
    viewport_width: f32,
    viewport_height: f32,
    safe: SafeAreaMetrics,
    defer_page_blocks: bool,
) -> AccessibilityTree {
    let locale = state.locale();
    let mut nodes: BTreeMap<String, AccessibilityNode> = BTreeMap::new();
    let mut root_children: Vec<String> = Vec::new();
    let is_rtl = locale.is_rtl();
    let content_left = safe.left;
    let content_w = (viewport_width - safe.left - safe.right).max(44.0);
    let safe_top = safe.top;
    let safe_bottom = safe.bottom;

    if state.active_sheet_isolates_background() {
        let sheet_id = insert_sheet_a11y_nodes(
            state,
            viewport_width,
            viewport_height,
            safe,
            is_rtl,
            &mut nodes,
        );
        root_children.push(sheet_id);

        let focus_target = state
            .focused_a11y_id
            .as_deref()
            .filter(|id| nodes.contains_key(*id))
            .unwrap_or("app.sheet.dialog")
            .to_string();
        if let Some(node) = nodes.get_mut(&focus_target) {
            node.focused = true;
        }

        let root_id = "app.root".to_string();
        nodes.insert(
            root_id.clone(),
            AccessibilityNode {
                id: root_id.clone(),
                role: AccessibilityRole::Application,
                name: "AFFiNE".to_string(),
                value: Some(state.active_workspace().summary.name.clone()),
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: 0.0,
                    y: 0.0,
                    width: viewport_width,
                    height: viewport_height,
                },
                children: root_children,
            },
        );
        return AccessibilityTree { root_id, nodes };
    }

    let main_id = "app.main".to_string();
    let mut main_children: Vec<String> = Vec::new();
    let mut safe_top = safe_top;
    if let Some(reauth) = state.cloud.first_reauth_account() {
        let btn_id = "mobile.banner.reauth_btn".to_string();
        nodes.insert(
            btn_id.clone(),
            AccessibilityNode {
                id: btn_id.clone(),
                role: AccessibilityRole::Button,
                name: format!(
                    "{} ({})",
                    Key::MobileShellSessionExpiredBanner.t(locale),
                    reauth.email
                ),
                value: Some(Key::MobileShellSignInLabel.t(locale).to_string()),
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: if is_rtl {
                        content_left + 8.0
                    } else {
                        content_left + (content_w - 84.0).max(0.0)
                    },
                    y: safe_top + 1.0,
                    width: 76.0_f32.min(content_w).max(44.0),
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(btn_id);
        safe_top += crate::views::REAUTH_BANNER_H;
    }

    let show_tabbar = state.shows_tabbar(viewport_width, viewport_height, safe.keyboard > 0.0);
    let chrome_hidden = state.page_chrome_hidden(viewport_width, viewport_height);
    let tabbar_h = if show_tabbar {
        crate::state::TAB_BAR_HEIGHT
    } else {
        0.0
    };
    if state.route == MobileRoute::Home {
        routes::insert_home_a11y_nodes(
            state,
            content_left,
            safe_top,
            content_w,
            ((viewport_height - safe_top - safe_bottom).max(160.0) - tabbar_h).max(0.0),
            &mut nodes,
            &mut main_children,
        );
    }

    if let MobileRoute::Journals = state.route {
        insert_journals_a11y_nodes(
            state,
            content_left,
            content_w,
            safe_top,
            is_rtl,
            &mut nodes,
            &mut main_children,
        );
    }

    if let MobileRoute::Explorer = state.route {
        insert_explorer_a11y_nodes(
            state,
            viewport_width,
            viewport_height,
            safe,
            is_rtl,
            &mut nodes,
            &mut main_children,
        );
    }

    if let MobileRoute::Search = state.route {
        insert_search_a11y_nodes(
            state,
            content_left,
            content_w,
            safe_top,
            (viewport_height - safe_top - safe_bottom).max(160.0),
            is_rtl,
            &mut nodes,
            &mut main_children,
        );
    }

    if let MobileRoute::Settings = state.route {
        let row_x = content_left + 14.0;
        let row_w = (content_w - 28.0).max(44.0);
        for (idx, group) in SettingsGroupId::ALL.iter().copied().enumerate() {
            let row_id = group.a11y_id();
            let val = state.setting_value(group);
            let (role, expanded) = match group.interaction() {
                SettingRowInteraction::Info => (AccessibilityRole::Region, None),
                SettingRowInteraction::Cycle => (AccessibilityRole::Button, None),
                SettingRowInteraction::Sheet(sheet) => {
                    (AccessibilityRole::Button, Some(state.active_sheet == sheet))
                }
            };
            nodes.insert(
                row_id.clone(),
                AccessibilityNode {
                    id: row_id.clone(),
                    role,
                    name: SETTINGS_GROUPS[idx].t(locale).to_string(),
                    value: Some(val),
                    state: AccessibilityState {
                        expanded,
                        ..AccessibilityState::default()
                    },
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: row_x,
                        y: safe_top + 66.0 + (idx as f32) * 44.0,
                        width: row_w,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(row_id);
        }
        let base_y = safe_top + 66.0 + (SettingsGroupId::ALL.len() as f32) * 44.0;
        let editor_version_id = crate::state::EDITOR_VERSION_ROW_ID.to_string();
        nodes.insert(
            editor_version_id.clone(),
            AccessibilityNode {
                id: editor_version_id.clone(),
                role: AccessibilityRole::Region,
                name: Key::MobileAuthAboutEditorVersionTitle.t(locale).to_string(),
                value: Some(state.settings.editor_version.to_string()),
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: row_x,
                    y: base_y,
                    width: row_w,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(editor_version_id);
        for (offset, link) in crate::state::SettingsOthersLink::ALL
            .into_iter()
            .enumerate()
        {
            let link_id = link.a11y_id().to_string();
            nodes.insert(
                link_id.clone(),
                AccessibilityNode {
                    id: link_id.clone(),
                    role: AccessibilityRole::Button,
                    name: link.label(locale).to_string(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: row_x,
                        y: base_y + ((offset + 1) as f32) * 44.0,
                        width: row_w,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(link_id);
        }
    }

    if let MobileRoute::Page(doc_id) = state.route.clone() {
        insert_page_a11y_nodes(
            state,
            &doc_id,
            (content_left, content_w),
            chrome_hidden,
            defer_page_blocks,
            viewport_height,
            safe,
            is_rtl,
            &mut nodes,
            &mut main_children,
        );
    }

    let main_name = match &state.route {
        MobileRoute::Home => Key::MobileShellTabHome.t(locale).to_string(),
        MobileRoute::Explorer => Key::MobileShellTabExplorer.t(locale).to_string(),
        MobileRoute::Journals => Key::MobileShellTabJournals.t(locale).to_string(),
        MobileRoute::Search => Key::MobileShellTabSearch.t(locale).to_string(),
        MobileRoute::Settings => Key::MobileShellSettingsTitle.t(locale).to_string(),
        MobileRoute::Page(id) => state
            .doc_by_id(id)
            .map(|d| d.display_title(locale))
            .unwrap_or_else(|| Key::MobileShellUntitledDoc.t(locale).to_string()),
    };

    if matches!(state.route, MobileRoute::Page(_) | MobileRoute::Settings) && !chrome_hidden {
        let back_id = match state.route {
            MobileRoute::Page(_) => "mobile.page.back_btn".to_string(),
            _ => "mobile.settings.back_btn".to_string(),
        };
        let back_w = 72.0_f32;
        let back_x = if is_rtl {
            content_left + (content_w - 8.0 - back_w).max(0.0)
        } else {
            content_left + 8.0
        };
        nodes.insert(
            back_id.clone(),
            AccessibilityNode {
                id: back_id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileShellBackLabel.t(locale).to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: back_x,
                    y: safe_top + 4.0,
                    width: back_w,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(back_id);
    }

    nodes.insert(
        main_id.clone(),
        AccessibilityNode {
            id: main_id.clone(),
            role: AccessibilityRole::Main,
            name: main_name,
            value: None,
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: content_left,
                y: safe_top,
                width: content_w,
                height: (viewport_height - safe_top - safe_bottom - tabbar_h).max(44.0),
            },
            children: main_children,
        },
    );
    root_children.push(main_id.clone());

    if show_tabbar {
        let tab_bar_id = "app.nav.tabbar".to_string();
        let gap = 15.5;
        let tab_w = ((content_w - 32.0 - gap * 3.0) / 4.0).max(0.0);
        let tab_bar_y = (viewport_height - safe_bottom - tabbar_h).max(0.0);
        let tab_y = tab_bar_y + (tabbar_h - 44.0 + 0.5) * 0.5;
        let mut tab_ids = Vec::with_capacity(4);
        for (idx, (tab, label)) in [
            (Some(MobileTab::Home), Key::MobileShellTabHome.t(locale)),
            (
                Some(MobileTab::Explorer),
                Key::MobileShellTabExplorer.t(locale),
            ),
            (
                Some(MobileTab::Journals),
                Key::MobileShellTabJournals.t(locale),
            ),
            (None, Key::MobileShellNewDocLabel.t(locale)),
        ]
        .into_iter()
        .enumerate()
        {
            let id = tab
                .map_or(crate::state::NEW_PAGE_ID, MobileTab::id)
                .to_string();
            let is_active = tab == Some(state.active_tab);
            let offset = if is_rtl { 3 - idx } else { idx };
            nodes.insert(
                id.clone(),
                AccessibilityNode {
                    id: id.clone(),
                    role: if tab.is_some() {
                        AccessibilityRole::Tab
                    } else {
                        AccessibilityRole::Button
                    },
                    name: label.to_string(),
                    value: None,
                    state: AccessibilityState {
                        selected: is_active,
                        current: is_active && !matches!(state.route, MobileRoute::Page(_)),
                        ..AccessibilityState::default()
                    },
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: content_left + 16.0 + offset as f32 * (tab_w + gap),
                        y: tab_y,
                        width: tab_w,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            tab_ids.push(id);
        }
        nodes.insert(
            tab_bar_id.clone(),
            AccessibilityNode {
                id: tab_bar_id.clone(),
                role: AccessibilityRole::TabList,
                name: "Bottom Tabs".to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left,
                    y: tab_bar_y,
                    width: content_w,
                    height: tabbar_h,
                },
                children: tab_ids,
            },
        );
        root_children.push(tab_bar_id);
    }

    if state.active_sheet == MobileSheet::Contributed && !state.active_sheet_isolates_background() {
        let sheet_id = insert_sheet_a11y_nodes(
            state,
            viewport_width,
            viewport_height,
            safe,
            is_rtl,
            &mut nodes,
        );
        root_children.push(sheet_id);
    }

    let focus_target = state
        .focused_a11y_id
        .as_deref()
        .filter(|id| nodes.contains_key(*id))
        .unwrap_or(main_id.as_str())
        .to_string();
    if let Some(node) = nodes.get_mut(&focus_target) {
        node.focused = true;
    }

    let root_id = "app.root".to_string();
    nodes.insert(
        root_id.clone(),
        AccessibilityNode {
            id: root_id.clone(),
            role: AccessibilityRole::Application,
            name: "AFFiNE".to_string(),
            value: Some(state.active_workspace().summary.name.clone()),
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: 0.0,
                y: 0.0,
                width: viewport_width,
                height: viewport_height,
            },
            children: root_children,
        },
    );

    AccessibilityTree { root_id, nodes }
}

/// Buttons of the journal week strip of `doc_id` in reading order, when the document is a
/// journal. Painted bounds replace these estimates once the frame is laid out.
#[allow(clippy::too_many_arguments)]
fn insert_journal_strip_nodes(
    state: &MobileAppState,
    viewport_h: f32,
    doc_id: &str,
    content_left: f32,
    content_w: f32,
    safe_top: f32,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
) -> Vec<String> {
    let (Some(selected), Some(week_date)) = (
        state
            .doc_by_id(doc_id)
            .and_then(|d| d.journal_date.as_deref()),
        state.journal_strip_date(doc_id),
    ) else {
        return Vec::new();
    };
    let locale = state.locale();
    let expanded = state.page_session.journal_month_expanded;
    let top = safe_top + 52.0;
    let inline_x = |start: f32, width: f32| {
        if is_rtl {
            content_left + (content_w - start - width).max(0.0)
        } else {
            content_left + start
        }
    };
    let mut buttons = vec![(
        "mobile.page.journal_strip.prev_btn".to_string(),
        if expanded {
            Key::MobileShellPrevMonth.t(locale)
        } else {
            Key::MobileShellPrevWeekLabel.t(locale)
        }
        .to_string(),
        false,
        (inline_x(4.0, 44.0), top, 44.0),
    )];
    buttons.push((
        "mobile.page.journal_strip.calendar_btn".to_string(),
        Key::MobileShellJournalCalendar.t(locale).to_string(),
        false,
        (
            inline_x(48.0, (content_w - 96.0).max(44.0)),
            top,
            (content_w - 96.0).max(44.0),
        ),
    ));
    if state.journal_strip_shows_today(doc_id) {
        buttons.push((
            "mobile.page.journal_strip.today_btn".to_string(),
            Key::MobileShellTodayBtnLabel.t(locale).to_string(),
            false,
            (inline_x(content_w - 112.0, 60.0), top, 60.0),
        ));
    }
    buttons.push((
        "mobile.page.journal_strip.next_btn".to_string(),
        if expanded {
            Key::MobileShellNextMonth.t(locale)
        } else {
            Key::MobileShellNextWeekLabel.t(locale)
        }
        .to_string(),
        false,
        (inline_x(content_w - 48.0, 44.0), top, 44.0),
    ));
    let cell_w = ((content_w - 8.0 - 3.0) / 7.0).max(1.0);
    let weeks = if expanded {
        crate::views::month_weeks(&week_date)
    } else {
        vec![crate::views::week_days_for_date(&week_date)]
    };
    let grid_height = weeks.len() as f32 * 48.0;
    let visible_height = crate::views::journal_month_viewport_height(viewport_h).min(grid_height);
    let scroll_limit = (grid_height - visible_height).max(0.0);
    let scroll_y = if expanded {
        state
            .page_session
            .journal_month_scroll_y
            .clamp(0.0, scroll_limit)
    } else {
        0.0
    };
    let mut region = None;
    if expanded {
        let id = crate::views::JOURNAL_MONTH_VIEWPORT.to_string();
        nodes.insert(
            id.clone(),
            AccessibilityNode {
                id: id.clone(),
                role: AccessibilityRole::Region,
                name: Key::MobileShellJournalCalendar.t(locale).to_string(),
                value: (scroll_limit > 0.0).then(|| format!("{scroll_y:.0}/{scroll_limit:.0}")),
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 4.0,
                    y: top + 64.0,
                    width: content_w - 8.0,
                    height: visible_height,
                },
                children: Vec::new(),
            },
        );
        region = Some(id);
    }
    for (row, week) in weeks.into_iter().enumerate() {
        let row_top = row as f32 * 48.0 - scroll_y;
        if expanded && (row_top < -0.5 || row_top + 48.0 > visible_height + 0.5) {
            continue;
        }
        for (idx, (_, day, date)) in week.into_iter().enumerate() {
            if expanded && date.get(..7) != week_date.get(..7) {
                continue;
            }
            buttons.push((
                format!("mobile.page.journal_strip.day.{date}"),
                format!("{} {day}, {date}", WEEKDAY_SHORT[idx].t(locale)),
                date == selected,
                (
                    inline_x(4.0 + idx as f32 * (cell_w + 0.5), cell_w),
                    top + 44.0 + if expanded { 20.0 } else { 0.0 } + row_top,
                    cell_w,
                ),
            ));
        }
    }
    region
        .into_iter()
        .chain(
            buttons
                .into_iter()
                .map(|(id, name, selected, (x, y, width))| {
                    nodes.insert(
                        id.clone(),
                        AccessibilityNode {
                            id: id.clone(),
                            role: AccessibilityRole::Button,
                            name,
                            value: None,
                            state: AccessibilityState {
                                selected,
                                expanded: id.ends_with(".calendar_btn").then_some(expanded),
                                disabled: id
                                    .strip_prefix("mobile.page.journal_strip.day.")
                                    .is_some_and(|date| {
                                        state.active_workspace_read_only()
                                            && !state.has_journal_on(date)
                                    }),
                                ..AccessibilityState::default()
                            },
                            focused: false,
                            bounds: AccessibilityBounds {
                                x,
                                y,
                                width,
                                height: 44.0,
                            },
                            children: Vec::new(),
                        },
                    );
                    id
                }),
        )
        .collect()
}

/// Validate that `tree` has no orphaned nodes, no missing children, and at most one `current`
/// node inside the active navigation landmark.
pub fn validate_accessibility_tree(tree: &AccessibilityTree) -> Vec<String> {
    let mut errors = Vec::new();
    if !tree.nodes.contains_key(&tree.root_id) {
        errors.push(format!("missing root node {}", tree.root_id));
        return errors;
    }

    let mut reachable: HashSet<&str> = HashSet::new();
    let mut stack = vec![tree.root_id.as_str()];
    while let Some(id) = stack.pop() {
        if !reachable.insert(id) {
            continue;
        }
        if let Some(node) = tree.nodes.get(id) {
            for child in &node.children {
                if !tree.nodes.contains_key(child) {
                    errors.push(format!("node {id} references missing child {child}"));
                } else {
                    stack.push(child.as_str());
                }
            }
        }
    }

    for id in tree.nodes.keys() {
        if !reachable.contains(id.as_str()) {
            errors.push(format!("orphaned accessibility node {id}"));
        }
    }

    let current_count = tree.nodes.values().filter(|n| n.state.current).count();
    if current_count > 1 {
        errors.push(format!(
            "expected at most 1 aria-current node, found {current_count}"
        ));
    }

    errors
}

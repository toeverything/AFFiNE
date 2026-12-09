//! Journals and Search route accessibility nodes.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
};

use crate::{
    state::{MobileAppState, MobileSheet},
    views::{DAY_CELL_H, DAY_TARGET_H, JOURNALS_WEEK_STRIP, day_target_inset, week_days_for_date},
};

/// Publish `Today`, the week strip with its days, and the journal call-to-action of Journals.
pub(super) fn insert_journals_a11y_nodes(
    state: &mut MobileAppState,
    content_left: f32,
    content_w: f32,
    safe_top: f32,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    let strings = state.locale().strings();
    let node = |id: &str, role, name: String, selected: bool, bounds| AccessibilityNode {
        id: id.to_string(),
        role,
        name,
        value: None,
        state: AccessibilityState {
            selected,
            ..AccessibilityState::default()
        },
        focused: false,
        bounds,
        children: Vec::new(),
    };
    let header_h = 44.0;
    if state.selected_journal_date != state.today_date {
        let today_id = "mobile.journals.today_btn";
        let width = 60.0;
        nodes.insert(
            today_id.to_string(),
            node(
                today_id,
                AccessibilityRole::Button,
                strings.today_btn_label.to_string(),
                false,
                AccessibilityBounds {
                    x: if is_rtl {
                        content_left + 6.0
                    } else {
                        content_left + (content_w - 6.0 - width).max(0.0)
                    },
                    y: safe_top,
                    width,
                    height: header_h,
                },
            ),
        );
        main_children.push(today_id.to_string());
    }

    // The week strip: the weekday header, the week, and a 10 px foot. Scrolling it moves the
    // selected day by one week, as a swipe does.
    let strip_id = JOURNALS_WEEK_STRIP;
    let strip_h = DAY_CELL_H + 4.0 + DAY_CELL_H + 10.0;
    nodes.insert(
        strip_id.to_string(),
        node(
            strip_id,
            AccessibilityRole::Region,
            strings.journal_month_title(state.locale(), &state.selected_journal_date),
            false,
            AccessibilityBounds {
                x: content_left,
                y: safe_top + header_h,
                width: content_w,
                height: strip_h,
            },
        ),
    );
    main_children.push(strip_id.to_string());
    let week = week_days_for_date(&state.selected_journal_date);
    let strip_w = (content_w - 32.0).max(44.0);
    let inset = day_target_inset(content_w);
    let day_w = (content_w - 2.0 * inset) / 7.0;
    for (idx, (_, _, iso_date)) in week.iter().enumerate() {
        let day_id = format!("mobile.journals.day.{iso_date}");
        let column = if is_rtl { 6 - idx } else { idx };
        nodes.insert(
            day_id.clone(),
            node(
                &day_id,
                AccessibilityRole::Button,
                iso_date.clone(),
                iso_date == &state.selected_journal_date,
                AccessibilityBounds {
                    x: content_left + inset + (column as f32) * day_w,
                    y: safe_top + header_h + DAY_CELL_H + 4.0 - (DAY_TARGET_H - DAY_CELL_H) / 2.0,
                    width: day_w,
                    height: DAY_TARGET_H,
                },
            ),
        );
        main_children.push(day_id);
    }
    let content_top = header_h + strip_h + 16.0;

    let has_entry = state.active_workspace().docs().iter().any(|d| {
        !d.trashed && d.journal_date.as_deref() == Some(state.selected_journal_date.as_str())
    });
    let cta_id = "mobile.journals.create_btn".to_string();
    nodes.insert(
        cta_id.clone(),
        AccessibilityNode {
            id: cta_id.clone(),
            role: AccessibilityRole::Button,
            name: if has_entry {
                strings.open_journal.to_string()
            } else {
                strings.create_journal.to_string()
            },
            value: None,
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: content_left + 16.0,
                y: safe_top + content_top + 110.0,
                width: strip_w,
                height: 46.0,
            },
            children: Vec::new(),
        },
    );
    main_children.push(cta_id);

    if state.has_journal_conflicts_on(&state.selected_journal_date) {
        let conflicts_id = "mobile.journals.conflicts_btn".to_string();
        nodes.insert(
            conflicts_id.clone(),
            AccessibilityNode {
                id: conflicts_id.clone(),
                role: AccessibilityRole::Button,
                name: strings.journal_conflicts.to_string(),
                value: None,
                state: AccessibilityState {
                    expanded: Some(state.active_sheet == MobileSheet::JournalConflicts),
                    ..AccessibilityState::default()
                },
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + 16.0,
                    y: safe_top + content_top + 170.0,
                    width: strip_w,
                    height: 46.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(conflicts_id);
    }
}

/// Publish the Search field, clear/cancel buttons, grouped Docs/Collections/Tags results, and
/// quick document creation action.
pub(super) fn insert_search_a11y_nodes(
    state: &mut MobileAppState,
    content_left: f32,
    content_w: f32,
    safe_top: f32,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    let locale = state.locale();
    let strings = locale.strings();
    let auth_strings = crate::strings::auth_settings::AuthSettingsStrings::for_locale(locale);
    let input_id = "mobile.search.input".to_string();
    nodes.insert(
        input_id.clone(),
        AccessibilityNode {
            id: input_id.clone(),
            role: AccessibilityRole::TextField,
            name: strings.search_placeholder.to_string(),
            value: Some(state.search_query.clone()),
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: content_left + 16.0,
                y: safe_top + 16.0,
                width: (content_w - 88.0).max(44.0),
                height: 44.0,
            },
            children: Vec::new(),
        },
    );
    main_children.push(input_id);

    if !state.search_query.is_empty() {
        let clear_id = "mobile.search.clear_btn".to_string();
        nodes.insert(
            clear_id.clone(),
            AccessibilityNode {
                id: clear_id.clone(),
                role: AccessibilityRole::Button,
                name: strings.close_label.to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: if is_rtl {
                        content_left + 72.0
                    } else {
                        content_left + (content_w - 116.0).max(0.0)
                    },
                    y: safe_top + 16.0,
                    width: 44.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(clear_id);
    }

    let cancel_id = "mobile.search.cancel_btn".to_string();
    nodes.insert(
        cancel_id.clone(),
        AccessibilityNode {
            id: cancel_id.clone(),
            role: AccessibilityRole::Button,
            name: strings.cancel_label.to_string(),
            value: None,
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: if is_rtl {
                    content_left + 16.0
                } else {
                    content_left + (content_w - 60.0).max(0.0)
                },
                y: safe_top + 16.0,
                width: 44.0,
                height: 44.0,
            },
            children: Vec::new(),
        },
    );
    main_children.push(cancel_id);

    let hits = state.search_route_hits();
    let trimmed = state.search_query.trim().to_string();
    let query_lower = trimmed.to_lowercase();
    let mut y = safe_top + 74.0 - state.search_scroll_y;

    if !hits.is_empty() {
        y += 26.0;
        for hit in hits.iter() {
            let row_h = if hit.matched_tags.is_empty() {
                64.0
            } else {
                88.0
            };
            let hit_id = format!("mobile.search.hit.{}", hit.doc_id);
            nodes.insert(
                hit_id.clone(),
                AccessibilityNode {
                    id: hit_id.clone(),
                    role: AccessibilityRole::Button,
                    name: hit.title.clone(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: content_left + 16.0,
                        y,
                        width: (content_w - 32.0).max(44.0),
                        height: row_h,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(hit_id);
            y += row_h;
        }
        y += 14.0;
    }

    let block_rows = state.search_block_rows(strings.untitled_doc);
    if !block_rows.is_empty() {
        y += 26.0;
        for row in block_rows {
            nodes.insert(
                row.id.clone(),
                AccessibilityNode {
                    id: row.id.clone(),
                    role: AccessibilityRole::Button,
                    name: format!("{}: {}", row.title, row.text),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: content_left + 16.0,
                        y,
                        width: (content_w - 32.0).max(44.0),
                        height: 64.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(row.id);
            y += 64.0;
        }
        y += 14.0;
    }

    let (matched_collections, matched_tags) =
        crate::views::search_nav_matches(state.active_workspace(), &trimmed);
    for group in [
        matched_collections
            .into_iter()
            .map(|(id, name)| (format!("mobile.search.collection.{id}"), name.to_owned()))
            .collect::<Vec<_>>(),
        matched_tags
            .into_iter()
            .map(|(id, name)| (format!("mobile.search.tag.{id}"), name.to_owned()))
            .collect::<Vec<_>>(),
    ] {
        if group.is_empty() {
            continue;
        }
        y += 26.0;
        for (row_id, name) in group {
            nodes.insert(
                row_id.clone(),
                AccessibilityNode {
                    id: row_id.clone(),
                    role: AccessibilityRole::Button,
                    name,
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: content_left + 16.0,
                        y,
                        width: (content_w - 32.0).max(44.0),
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(row_id);
            y += 44.0;
        }
        y += 14.0;
    }

    if !query_lower.is_empty() {
        let has_exact = hits
            .iter()
            .any(|h| h.title.trim().to_lowercase() == query_lower);
        if !has_exact && !state.active_workspace_read_only() {
            let create_id = "mobile.search.create_doc_btn".to_string();
            nodes.insert(
                create_id.clone(),
                AccessibilityNode {
                    id: create_id.clone(),
                    role: AccessibilityRole::Button,
                    name: auth_strings.create_doc_query_label(&trimmed),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: content_left + 16.0,
                        y,
                        width: (content_w - 32.0).max(44.0),
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(create_id);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_home_a11y_nodes(
    state: &mut MobileAppState,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    children: &mut Vec<String>,
) {
    use crate::home_model::{
        CARD_GAP, CARD_H, CARD_PAD, CARD_W, DENSE_AT, HEADER_H, HomeGeometry, HomeRowAction,
        HomeSection, ROW_H, TOP_H, clamp_scroll, home_model, recent_max_scroll,
    };

    let model = home_model(state);
    let geometry = HomeGeometry::new((height - HEADER_H).max(0.0), state.home_scroll_y, &model);
    let rtl = state.locale().direction().is_rtl();
    let strings = state.locale().strings();
    let mut add = |id: &str, name: &str, role, expanded, selected, x, y, w, h| {
        let x = if rtl { width - x - w } else { x };
        nodes.insert(
            id.to_owned(),
            AccessibilityNode {
                id: id.to_owned(),
                role,
                name: name.to_owned(),
                value: None,
                state: AccessibilityState {
                    expanded,
                    selected,
                    ..AccessibilityState::default()
                },
                focused: false,
                bounds: AccessibilityBounds {
                    x: left + x,
                    y: top + y,
                    width: w,
                    height: h,
                },
                children: Vec::new(),
            },
        );
        children.push(id.to_owned());
    };
    let dense = geometry.scroll_y >= DENSE_AT;
    let content_y = HEADER_H - geometry.scroll_y;
    let inbox = &state.discussion.inbox;
    let bell_w = 48.0;
    add(
        "mobile.home.workspace_btn",
        &state.active_workspace().summary.name,
        AccessibilityRole::Button,
        Some(false),
        false,
        16.0,
        if dense {
            6.0
        } else {
            (content_y + 4.0).max(HEADER_H)
        },
        if dense {
            (width - 74.0 - bell_w).max(0.0)
        } else {
            width - 32.0
        },
        if dense {
            44.0
        } else {
            (DENSE_AT - geometry.scroll_y).min(48.0)
        },
    );
    add(
        "mobile.home.settings_btn",
        strings.settings_title,
        AccessibilityRole::Button,
        None,
        false,
        width - 54.0,
        6.0,
        44.0,
        44.0,
    );
    for (idx, (id, label)) in state.contrib_home_header_a11y.iter().enumerate() {
        let slot = (idx as f32) + 2.0;
        add(
            id,
            label,
            AccessibilityRole::Button,
            None,
            false,
            (width - 54.0 - slot * 48.0).max(0.0),
            6.0,
            44.0,
            44.0,
        );
    }
    {
        let d = strings.discussion;
        let name = match inbox.available().then(|| inbox.badge()).flatten() {
            Some(count) => format!(
                "{}, {}",
                d.notifications_title,
                d.unread.replace("{count}", &count)
            ),
            None => d.notifications_title.to_owned(),
        };
        add(
            "mobile.home.notifications_btn",
            &name,
            AccessibilityRole::Button,
            None,
            false,
            width - 102.0,
            6.0,
            44.0,
            44.0,
        );
    }
    let search_y = content_y + 67.0;
    let visible_search_top = search_y.max(HEADER_H);
    let visible_search_bottom = (search_y + 44.0).min(height);
    if visible_search_bottom > visible_search_top {
        add(
            "mobile.home.quick_search",
            crate::state::home_copy(state.locale()).quick_search,
            AccessibilityRole::Button,
            None,
            false,
            16.0,
            visible_search_top,
            width - 32.0,
            visible_search_bottom - visible_search_top,
        );
    }

    if !model.recent.is_empty() && geometry.visible(TOP_H, ROW_H) {
        let y = (content_y + TOP_H).max(HEADER_H);
        let h = (content_y + TOP_H + ROW_H).min(height) - y;
        add(
            HomeSection::Recent.id(),
            HomeSection::Recent.title(state.locale()),
            AccessibilityRole::Button,
            Some(model.recent_expanded),
            false,
            0.0,
            y,
            width,
            h,
        );
    }
    let card_top = TOP_H + ROW_H + 8.0;
    if model.recent_expanded && !model.recent.is_empty() && geometry.visible(card_top, CARD_H) {
        let y = (content_y + card_top).max(HEADER_H);
        let h = (content_y + card_top + CARD_H).min(height) - y;
        add(
            "mobile.home.recent.viewport",
            HomeSection::Recent.title(state.locale()),
            AccessibilityRole::List,
            None,
            false,
            0.0,
            y,
            width,
            h,
        );
        let offset = clamp_scroll(
            state.home.recent_scroll_x,
            recent_max_scroll(model.recent.len(), width),
        );
        for (idx, doc) in model.recent.iter().enumerate() {
            let x = CARD_PAD + idx as f32 * (CARD_W + CARD_GAP) - offset;
            let visible_x = x.max(0.0);
            let visible_w = (x + CARD_W).min(width) - visible_x;
            if visible_w <= 0.0 {
                continue;
            }
            add(
                &format!("mobile.home.doc.{}", doc.id),
                &doc.title,
                AccessibilityRole::Button,
                None,
                false,
                visible_x,
                y,
                visible_w,
                h,
            );
            if !state.can_write_doc(state.active_workspace_id(), &doc.id) {
                continue;
            }
            let star_x = x + CARD_W - 48.5;
            let star_y = content_y + card_top + 16.5;
            let clipped_x = star_x.max(0.0);
            let clipped_y = star_y.max(HEADER_H);
            let clipped_w = (star_x + 32.0).min(width) - clipped_x;
            let clipped_h = (star_y + 32.0).min(height) - clipped_y;
            if clipped_w > 0.0 && clipped_h > 0.0 {
                let name = if doc.is_favorite {
                    strings.remove_from_favorites
                } else {
                    strings.add_to_favorites
                };
                add(
                    &format!("mobile.home.star.{}", doc.id),
                    name,
                    AccessibilityRole::Button,
                    None,
                    doc.is_favorite,
                    clipped_x,
                    clipped_y,
                    clipped_w,
                    clipped_h,
                );
            }
        }
    }
    for idx in geometry.tree_window(model.rows.len()).visible_range {
        let row = &model.rows[idx];
        let top = geometry.tree_top + idx as f32 * ROW_H;
        if !geometry.contains(top, ROW_H) {
            continue;
        }
        let y = (content_y + top).max(HEADER_H);
        let h = (content_y + top + ROW_H).min(height) - y;
        let expanded = match row.action {
            HomeRowAction::Section(_, expanded) | HomeRowAction::Folder(_, expanded) => {
                Some(expanded)
            }
            _ => None,
        };
        let role = if matches!(row.action, HomeRowAction::None) {
            AccessibilityRole::Status
        } else {
            AccessibilityRole::Button
        };
        add(&row.id, &row.title, role, expanded, false, 0.0, y, width, h);
    }
}

//! Journals and Search route accessibility nodes.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
};

use affine_i18n::Key;

use crate::{
    locale_format,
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
    let locale = state.locale();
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
                Key::MobileShellTodayBtnLabel.t(locale).to_string(),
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
            locale_format::journal_month_title(state.locale(), &state.selected_journal_date),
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
    for (idx, (_, iso_date)) in week.iter().enumerate() {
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

    let has_entry = state.has_journal_on(&state.selected_journal_date);
    let cta_id = if has_entry {
        "mobile.journals.open_btn"
    } else {
        "mobile.journals.create_btn"
    }
    .to_string();
    nodes.insert(
        cta_id.clone(),
        AccessibilityNode {
            id: cta_id.clone(),
            role: AccessibilityRole::Button,
            name: if has_entry {
                Key::MobileShellOpenJournal.t(locale).to_string()
            } else {
                Key::MobileShellCreateJournal.t(locale).to_string()
            },
            value: None,
            state: AccessibilityState {
                disabled: !has_entry && state.active_workspace_read_only(),
                ..AccessibilityState::default()
            },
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
                name: Key::MobileShellJournalConflicts.t(locale).to_string(),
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

pub(crate) const SEARCH_A11Y_OVERSCAN_TOP: f32 = 96.0;
pub(crate) const SEARCH_A11Y_OVERSCAN_BOTTOM: f32 = 128.0;
const SEARCH_BLOCK_ROW_H: f32 = 64.0;

pub(crate) fn search_doc_hit_row_height(hit: &affine_client::SearchHit) -> f32 {
    if hit.matched_tags.is_empty() {
        64.0
    } else {
        88.0
    }
}

pub(crate) fn search_avail_height(body_h: f32) -> f32 {
    (body_h - 64.0 - 32.0 - 46.0 - 12.0).max(60.0)
}

pub(crate) fn search_content_height(
    hits: &[affine_client::SearchHit],
    block_rows_len: usize,
    collections_len: usize,
    tags_len: usize,
    show_create_doc: bool,
) -> f32 {
    let doc_rows_h: f32 = hits.iter().map(search_doc_hit_row_height).sum();
    let docs_h = if hits.is_empty() {
        0.0
    } else {
        26.0 + doc_rows_h + 14.0
    };
    let blocks_h = if block_rows_len == 0 {
        0.0
    } else {
        26.0 + (block_rows_len as f32) * SEARCH_BLOCK_ROW_H + 14.0
    };
    let cols_h = if collections_len == 0 {
        0.0
    } else {
        26.0 + (collections_len as f32) * 44.0 + 14.0
    };
    let tags_h = if tags_len == 0 {
        0.0
    } else {
        26.0 + (tags_len as f32) * 44.0 + 14.0
    };
    let create_h = if show_create_doc { 56.0 } else { 0.0 };
    docs_h + blocks_h + cols_h + tags_h + create_h + 8.0
}

pub(crate) fn search_has_exact_title_hit(hits: &[affine_client::SearchHit], trimmed: &str) -> bool {
    let query_ascii = trimmed.is_ascii();
    let mut query_lower: Option<String> = None;
    hits.iter().any(|h| {
        let title = h.title.trim();
        if query_ascii && title.is_ascii() {
            title.eq_ignore_ascii_case(trimmed)
        } else {
            let needle = query_lower.get_or_insert_with(|| trimmed.to_lowercase());
            title.to_lowercase() == *needle
        }
    })
}

/// Scroll the Search results list for screen-reader `ScrollForward` / `ScrollBackward` actions.
pub(super) fn scroll_search(
    state: &mut MobileAppState,
    node_id: &str,
    action: super::MobileA11yAction,
    viewport_width: f32,
    viewport_height: f32,
    safe_area: super::SafeAreaMetrics,
) -> bool {
    let valid_target = node_id == "app.main" || node_id.starts_with("mobile.search.");
    if !valid_target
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
    let banner_h = if state.cloud.first_reauth_account().is_some() {
        crate::views::REAUTH_BANNER_H
    } else {
        0.0
    };
    let body_h = (viewport_height - (safe_area.top + banner_h) - safe_area.bottom).max(160.0);
    let avail_h = search_avail_height(body_h);
    let hits = state.search_route_hits();
    let trimmed = state.search_query.trim();
    let show_create_doc = !trimmed.is_empty()
        && !search_has_exact_title_hit(&hits, trimmed)
        && !state.active_workspace_read_only();
    let block_rows_len = state
        .search_block_rows(Key::MobileShellUntitledDoc.t(state.locale()))
        .len();
    let (matched_collections, matched_tags) =
        crate::views::search_nav_matches(state.active_workspace(), trimmed);
    let any_results = !hits.is_empty()
        || block_rows_len > 0
        || !matched_collections.is_empty()
        || !matched_tags.is_empty();
    let content_h = search_content_height(
        &hits,
        block_rows_len,
        matched_collections.len(),
        matched_tags.len(),
        show_create_doc,
    );
    let max_scroll = if any_results {
        (content_h - avail_h).max(0.0)
    } else {
        0.0
    };
    let prev = state.search_scroll_y.clamp(0.0, max_scroll);
    let step = (avail_h - 44.0).max(44.0);
    let delta = if action == super::MobileA11yAction::ScrollForward {
        step
    } else {
        -step
    };
    state.search_scroll_y = (prev + delta).clamp(0.0, max_scroll);
    (state.search_scroll_y - prev).abs() > 0.5
}

/// Publish the Search field, clear/cancel buttons, grouped Docs/Collections/Tags results, and
/// quick document creation action.
#[allow(clippy::too_many_arguments)]
pub(super) fn insert_search_a11y_nodes(
    state: &mut MobileAppState,
    content_left: f32,
    content_w: f32,
    safe_top: f32,
    body_h: f32,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    let locale = state.locale();
    let input_id = "mobile.search.input".to_string();
    nodes.insert(
        input_id.clone(),
        AccessibilityNode {
            id: input_id.clone(),
            role: AccessibilityRole::TextField,
            name: Key::MobileShellSearchPlaceholder.t(locale).to_string(),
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
                name: Key::MobileShellCloseLabel.t(locale).to_string(),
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
            name: Key::MobileShellCancelLabel.t(locale).to_string(),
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
    let trimmed = state.search_query.trim();
    let show_create_doc = !trimmed.is_empty()
        && !search_has_exact_title_hit(&hits, trimmed)
        && !state.active_workspace_read_only();
    let block_rows = state.search_block_rows(Key::MobileShellUntitledDoc.t(locale));
    let (matched_collections, matched_tags) =
        crate::views::search_nav_matches(state.active_workspace(), trimmed);

    let avail_h = search_avail_height(body_h);
    let any_results = !hits.is_empty()
        || !block_rows.is_empty()
        || !matched_collections.is_empty()
        || !matched_tags.is_empty();
    let content_h = search_content_height(
        &hits,
        block_rows.len(),
        matched_collections.len(),
        matched_tags.len(),
        show_create_doc,
    );
    let max_scroll = if any_results {
        (content_h - avail_h).max(0.0)
    } else {
        0.0
    };
    let scroll_y = state.search_scroll_y.clamp(0.0, max_scroll);
    let mount_top = scroll_y - SEARCH_A11Y_OVERSCAN_TOP;
    let mount_bottom = scroll_y + avail_h + SEARCH_A11Y_OVERSCAN_BOTTOM;
    let focused_id = state.focused_a11y_id.as_deref();
    let base_y = safe_top + 74.0 - scroll_y;
    let row_x = content_left + 16.0;
    let row_w = (content_w - 32.0).max(44.0);
    let mut local_y = 0.0_f32;
    let mut push_row = |id: String, name: String, y: f32, height: f32| {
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
                    x: row_x,
                    y,
                    width: row_w,
                    height,
                },
                children: Vec::new(),
            },
        );
        main_children.push(id);
    };

    if !hits.is_empty() {
        local_y += 26.0;
        for hit in hits.iter() {
            let row_h = search_doc_hit_row_height(hit);
            let is_focused = focused_id.and_then(|f| f.strip_prefix("mobile.search.hit."))
                == Some(hit.doc_id.as_str());
            if (local_y < mount_bottom && local_y + row_h > mount_top) || is_focused {
                push_row(
                    format!("mobile.search.hit.{}", hit.doc_id),
                    hit.title.clone(),
                    base_y + local_y,
                    row_h,
                );
            }
            local_y += row_h;
        }
        local_y += 14.0;
    }

    if !block_rows.is_empty() {
        local_y += 26.0;
        for row in block_rows {
            let is_focused = focused_id == Some(row.id.as_str());
            if (local_y < mount_bottom && local_y + SEARCH_BLOCK_ROW_H > mount_top) || is_focused {
                let name = format!("{}: {}", row.title, row.text);
                push_row(row.id, name, base_y + local_y, SEARCH_BLOCK_ROW_H);
            }
            local_y += SEARCH_BLOCK_ROW_H;
        }
        local_y += 14.0;
    }

    for (prefix, group) in [
        ("mobile.search.collection.", matched_collections),
        ("mobile.search.tag.", matched_tags),
    ] {
        if group.is_empty() {
            continue;
        }
        local_y += 26.0;
        for (id, name) in group {
            let is_focused = focused_id.and_then(|f| f.strip_prefix(prefix)) == Some(id);
            if (local_y < mount_bottom && local_y + 44.0 > mount_top) || is_focused {
                push_row(
                    format!("{prefix}{id}"),
                    name.to_owned(),
                    base_y + local_y,
                    44.0,
                );
            }
            local_y += 44.0;
        }
        local_y += 14.0;
    }

    if show_create_doc {
        push_row(
            "mobile.search.create_doc_btn".to_string(),
            locale_format::create_doc_query_label(locale, trimmed),
            base_y + local_y,
            44.0,
        );
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{
        SearchHit,
        search::{BlockSearchHit, SnippetPart},
    };
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileA11yAction, MobileCollection, MobileDocBlock, MobileDocRecord, MobileRoute,
        SafeAreaMetrics, build_accessibility_tree, perform_a11y_action_with_viewport,
        seed_showcase_state, state::DocMode, validate_accessibility_tree,
    };

    use super::{search_avail_height, search_content_height, search_doc_hit_row_height};

    fn seed_heavy_search_state(doc_count: usize, block_count: usize) -> crate::MobileAppState {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.collections = (0..30)
            .map(|i| MobileCollection {
                id: format!("col-{i}"),
                name: format!("Hit Collection {i}"),
                doc_ids: Vec::new(),
            })
            .collect();
        ws.tags = (0..30)
            .map(|i| (format!("tag-{i}"), format!("Hit Tag {i}")))
            .collect();
        let mut docs = Vec::with_capacity(doc_count);
        for i in 0..doc_count {
            let mut blocks = Vec::new();
            if i < block_count {
                blocks.push(MobileDocBlock::Paragraph {
                    id: format!("blk-{i}"),
                    text: format!("Hit block snippet {i}"),
                });
            }
            docs.push(MobileDocRecord {
                id: format!("doc-{i:04}"),
                title: format!("Hit Document {i:04}"),
                body_preview: format!("Hit body {i}"),
                tags: if i % 3 == 0 {
                    vec!["tag-0".into()]
                } else {
                    Vec::new()
                },
                updated_date_ms: Some(10_000 + i as i64),
                updated_at_ms: 10_000 + i as i64,
                is_favorite: false,
                trashed: false,
                journal_date: None,
                primary_mode: DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks,
            });
        }
        *ws.docs_mut() = docs;
        state.route = MobileRoute::Search;
        state.search_query = "Hit".into();
        state
    }

    #[test]
    fn search_a11y_window_virtualization_keeps_exact_geometry_focus_and_create_btn() {
        let mut state = seed_heavy_search_state(500, 200);
        let ws_id = state.active_workspace().scope.workspace_id.clone();
        let answer: Vec<BlockSearchHit> = (0..200)
            .map(|i| BlockSearchHit {
                doc_id: format!("doc-{i:04}"),
                block_id: format!("blk-{i}"),
                snippet: vec![SnippetPart {
                    text: format!("Hit block snippet {i}"),
                    matched: true,
                }],
            })
            .collect();
        state.block_search.apply_answer(ws_id, "Hit".into(), answer);

        let hits = state.search_route_hits();
        assert_eq!(hits.len(), 20);
        let avail_h = search_avail_height(844.0);
        let block_rows =
            state.search_block_rows(affine_i18n::Key::MobileShellUntitledDoc.t(state.locale()));
        let (cols, tags) = crate::views::search_nav_matches(state.active_workspace(), "Hit");
        let content_h =
            search_content_height(&hits, block_rows.len(), cols.len(), tags.len(), true);
        let max_scroll = (content_h - avail_h).max(0.0);

        for scroll in [0.0_f32, max_scroll * 0.5, 1.0e6_f32] {
            state.search_scroll_y = scroll;
            let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
            let issues = validate_accessibility_tree(&tree);
            assert!(issues.is_empty(), "invalid virtualized tree: {issues:?}");
            assert!(
                tree.nodes.contains_key("mobile.search.create_doc_btn"),
                "create_doc_btn must stay alive at scroll={scroll}"
            );
            assert!(
                tree.nodes.len() < 40,
                "expected O(visible) nodes, got {}",
                tree.nodes.len()
            );
            let clamped = scroll.clamp(0.0, max_scroll);
            let mut expected_y = 74.0 - clamped + 26.0;
            for hit in hits.iter() {
                let id = format!("mobile.search.hit.{}", hit.doc_id);
                if let Some(node) = tree.nodes.get(&id) {
                    assert_eq!(node.bounds.y, expected_y, "hit {id} y mismatch");
                }
                expected_y += search_doc_hit_row_height(hit);
            }
        }

        // Offscreen focused node must stay alive and marked focused.
        state.search_scroll_y = max_scroll;
        state.focused_a11y_id = Some("mobile.search.hit.doc-0000".to_string());
        let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
        let issues = validate_accessibility_tree(&tree);
        assert!(
            issues.is_empty(),
            "invalid tree with offscreen focus: {issues:?}"
        );
        let focused = tree
            .nodes
            .get("mobile.search.hit.doc-0000")
            .expect("offscreen focused node kept");
        assert!(focused.focused);

        // Verify 500-hit direct call bounds via search_doc_hit_row_height.
        let five_hundred_hits: Vec<SearchHit> = (0..500)
            .map(|i| SearchHit {
                doc_id: format!("doc-{i:04}"),
                title: format!("Doc {i}"),
                score: 1.0,
                title_highlights: Vec::new(),
                body_highlights: Vec::new(),
                matched_tags: Vec::new(),
                updated_at_ms: i as i64,
            })
            .collect();
        assert!(search_content_height(&five_hundred_hits, 200, 20, 20, true) > 40_000.0);
    }

    #[test]
    fn search_a11y_scroll_forward_and_backward_reaches_bottom_tag_and_activates() {
        let mut state = seed_heavy_search_state(40, 0);
        state.search_scroll_y = 0.0;
        let initial = build_accessibility_tree(&mut state, 390.0, 844.0);
        assert!(
            !initial.nodes.contains_key("mobile.search.tag.tag-19"),
            "bottom tag should start offscreen"
        );

        let mut scrolled = false;
        for _ in 0..20 {
            if !perform_a11y_action_with_viewport(
                &mut state,
                "app.main",
                MobileA11yAction::ScrollForward,
                1.0,
                390.0,
                844.0,
                SafeAreaMetrics::default(),
            ) {
                break;
            }
            scrolled = true;
            let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
            if tree.nodes.contains_key("mobile.search.tag.tag-19") {
                break;
            }
        }
        assert!(scrolled, "ScrollForward should advance Search scroll");
        let after = build_accessibility_tree(&mut state, 390.0, 844.0);
        assert!(
            after.nodes.contains_key("mobile.search.tag.tag-19"),
            "bottom tag should enter A11y tree after ScrollForward"
        );
        assert!(perform_a11y_action_with_viewport(
            &mut state,
            "mobile.search.tag.tag-19",
            MobileA11yAction::Activate,
            2.0,
            390.0,
            844.0,
            SafeAreaMetrics::default(),
        ));
        assert_eq!(state.route, MobileRoute::Explorer);

        // ScrollBackward on Search returns to the top.
        state.route = MobileRoute::Search;
        state.search_scroll_y = 400.0;
        let prev = state.search_scroll_y;
        assert!(super::scroll_search(
            &mut state,
            "app.main",
            MobileA11yAction::ScrollBackward,
            390.0,
            844.0,
            SafeAreaMetrics::default(),
        ));
        assert!(state.search_scroll_y < prev);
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
        CARD_GAP, CARD_H, CARD_PAD, CARD_W, DENSE_AT, DISCLOSURE_WIDTH, HEADER_H, HomeGeometry,
        HomeRowAction, HomeSection, RECENT_HEADER_H, TOP_H, clamp_scroll, home_model,
        recent_max_scroll,
    };

    let model = home_model(state);
    let geometry = HomeGeometry::new((height - HEADER_H).max(0.0), state.home_scroll_y, &model);
    let rtl = state.locale().is_rtl();
    let locale = state.locale();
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
        Key::MobileShellSettingsTitle.t(locale),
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
        let name = match inbox.available().then(|| inbox.badge()).flatten() {
            Some(count) => format!(
                "{}, {}",
                Key::MobileDiscussionNotificationsTitle.t(locale),
                affine_i18n::mobile_discussion_unread(locale, &count)
            ),
            None => Key::MobileDiscussionNotificationsTitle.t(locale).to_owned(),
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
            Key::MobileHomeQuickSearch.t(state.locale()),
            AccessibilityRole::Button,
            None,
            false,
            16.0,
            visible_search_top,
            width - 32.0,
            visible_search_bottom - visible_search_top,
        );
    }

    if !model.recent.is_empty() && geometry.visible(TOP_H, RECENT_HEADER_H) {
        let y = (content_y + TOP_H).max(HEADER_H);
        let h = (content_y + TOP_H + RECENT_HEADER_H).min(height) - y;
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
    let card_top = TOP_H + RECENT_HEADER_H + 8.0;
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
            if !state.can_favorite_doc(state.active_workspace_id(), &doc.id) {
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
                    Key::ShellWorkbenchRemoveFromFavourites.t(locale)
                } else {
                    Key::ShellWorkbenchAddToFavourites.t(locale)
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
    for idx in geometry.tree_window(&model).visible_range {
        let row = &model.rows[idx];
        let top = geometry.row_top(&model, idx);
        let row_h = row.height();
        if !geometry.contains(top, row_h) {
            continue;
        }
        let y = (content_y + top).max(HEADER_H);
        let h = (content_y + top + row_h).min(height) - y;
        let expanded = match row.action {
            HomeRowAction::Section(_, expanded) => Some(expanded),
            _ => None,
        };
        let role = if matches!(row.action, HomeRowAction::None) {
            AccessibilityRole::Status
        } else {
            AccessibilityRole::Button
        };
        let row_width = if row.disclosure().is_some() {
            width - DISCLOSURE_WIDTH - 4.0
        } else {
            width
        };
        add(
            &row.id, &row.title, role, expanded, false, 0.0, y, row_width, h,
        );
        if let Some(expanded) = row.disclosure() {
            add(
                &row.disclosure_id(),
                &row.title,
                AccessibilityRole::Button,
                Some(expanded),
                false,
                row_width,
                y,
                DISCLOSURE_WIDTH,
                h,
            );
        }
    }
}

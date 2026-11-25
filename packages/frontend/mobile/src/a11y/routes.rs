//! Journals and Search route accessibility nodes.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
};

use crate::{
    state::{MobileAppState, MobileSheet},
    views::week_days_for_date,
};

/// Publish the Journals header buttons, week strip, and journal call-to-action.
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
    if state.selected_journal_date != state.today_date {
        let today_id = "mobile.journals.today_btn".to_string();
        nodes.insert(
            today_id.clone(),
            AccessibilityNode {
                id: today_id.clone(),
                role: AccessibilityRole::Button,
                name: strings.today_btn_label.to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + (content_w - 224.0).max(0.0),
                    y: safe_top + 6.0,
                    width: 52.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(today_id);
    }
    for (btn_id, name, offset) in [
        ("mobile.journals.prev_week_btn", "<", 168.0_f32),
        ("mobile.journals.next_week_btn", ">", 52.0_f32),
    ] {
        nodes.insert(
            btn_id.to_string(),
            AccessibilityNode {
                id: btn_id.to_string(),
                role: AccessibilityRole::Button,
                name: name.to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: content_left + (content_w - offset).max(0.0),
                    y: safe_top + 6.0,
                    width: 44.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(btn_id.to_string());
    }

    let week = week_days_for_date(&state.selected_journal_date);
    let strip_w = (content_w - 32.0).max(44.0);
    let day_w = ((strip_w - 24.0) / 7.0).max(32.0);
    for (idx, (_, _, iso_date)) in week.iter().enumerate() {
        let day_id = format!("mobile.journals.day.{iso_date}");
        let day_x = if is_rtl {
            content_left + 16.0 + ((6 - idx) as f32) * (day_w + 4.0)
        } else {
            content_left + 16.0 + (idx as f32) * (day_w + 4.0)
        };
        nodes.insert(
            day_id.clone(),
            AccessibilityNode {
                id: day_id.clone(),
                role: AccessibilityRole::Button,
                name: iso_date.clone(),
                value: None,
                state: AccessibilityState {
                    selected: iso_date == &state.selected_journal_date,
                    ..AccessibilityState::default()
                },
                focused: false,
                bounds: AccessibilityBounds {
                    x: day_x,
                    y: safe_top + 72.0,
                    width: day_w,
                    height: 52.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(day_id);
    }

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
                y: safe_top + 250.0,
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
                    y: safe_top + 310.0,
                    width: strip_w,
                    height: 46.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(conflicts_id);
    }
}

/// Publish the Search field, clear button, and the shared ordered search hits.
pub(super) fn insert_search_a11y_nodes(
    state: &mut MobileAppState,
    content_left: f32,
    content_w: f32,
    safe_top: f32,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    let strings = state.locale().strings();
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
                width: (content_w - 32.0).max(44.0),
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
                        content_left + 20.0
                    } else {
                        content_left + (content_w - 64.0).max(0.0)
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

    for (idx, hit) in state.search_hits().iter().enumerate() {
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
                    y: safe_top + 72.0 + (idx as f32) * 68.0,
                    width: (content_w - 32.0).max(44.0),
                    height: 64.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(hit_id);
    }
}

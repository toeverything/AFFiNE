//! Explorer route accessibility tree builder covering root and all drill-down sub-views.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState, NavTarget,
};

use crate::{
    explorer_model::{
        ExplorerRow, LIST_ROW_H, LIST_TOP, RootGeometry, current_target, explorer_model, row_window,
    },
    state::MobileAppState,
};

use super::SafeAreaMetrics;

/// Publish visible Explorer controls (drill-down back button and list rows) into `main_children`.
pub(super) fn insert_explorer_a11y_nodes(
    state: &mut MobileAppState,
    viewport_width: f32,
    viewport_height: f32,
    safe: SafeAreaMetrics,
    is_rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    main_children: &mut Vec<String>,
) {
    let content_left = safe.left;
    let content_w = (viewport_width - safe.left - safe.right).max(44.0);
    let safe_top = safe.top;
    let effective_h = (viewport_height - safe.top - safe.bottom).max(160.0);
    let avail_h = (effective_h - 56.0 - 64.0).max(44.0);
    let strings = state.locale().strings();
    let scroll_y = state.explorer_scroll_y.max(0.0);
    let model = explorer_model(state);

    if !model.is_root {
        let back_id = "mobile.explorer.back_btn".to_string();
        let back_w = 88.0_f32;
        nodes.insert(
            back_id.clone(),
            AccessibilityNode {
                id: back_id.clone(),
                role: AccessibilityRole::Button,
                name: model.back_label.clone(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: if is_rtl {
                        content_left + (content_w - 8.0 - back_w).max(0.0)
                    } else {
                        content_left + 8.0
                    },
                    y: safe_top + 6.0,
                    width: back_w,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(back_id);
    }

    if matches!(
        current_target(state),
        NavTarget::AllDocs | NavTarget::Folder(_)
    ) {
        let new_doc_id = "mobile.explorer.new_doc_btn".to_string();
        nodes.insert(
            new_doc_id.clone(),
            AccessibilityNode {
                id: new_doc_id.clone(),
                role: AccessibilityRole::Button,
                name: strings.new_doc_label.to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: if is_rtl {
                        content_left + 12.0
                    } else {
                        content_left + (content_w - 56.0).max(0.0)
                    },
                    y: safe_top + 6.0,
                    width: 44.0,
                    height: 44.0,
                },
                children: Vec::new(),
            },
        );
        main_children.push(new_doc_id);
    }

    let (_, max_scroll) = model.scroll_metrics(effective_h);
    let clamped_scroll = scroll_y.clamp(0.0, max_scroll);
    let row_x = content_left + 16.0;
    let row_w = (content_w - 32.0).max(44.0);
    let mut viewport_children = Vec::new();
    let mut publish = |id: &str, name: &str, top_in_content: f32, h: f32| {
        let vis_top = top_in_content - clamped_scroll;
        if vis_top < -1.0 || vis_top + h > avail_h + 1.0 {
            return;
        }
        nodes.insert(
            id.to_string(),
            AccessibilityNode {
                id: id.to_string(),
                role: AccessibilityRole::Button,
                name: name.to_string(),
                value: None,
                state: AccessibilityState::default(),
                focused: false,
                bounds: AccessibilityBounds {
                    x: row_x,
                    y: safe_top + 56.0 + vis_top,
                    width: row_w,
                    height: h,
                },
                children: Vec::new(),
            },
        );
        viewport_children.push(id.to_string());
    };
    if model.is_root {
        let g = RootGeometry::new(effective_h, model.folders.len(), model.rows.len());
        let meta_top = |slot: f32| {
            if g.tight_portrait {
                g.org_top
            } else {
                g.org_top + g.row_h * slot
            }
        };
        let (scroll, rows) = (clamped_scroll, &model.rows);
        publish_window(
            &model.folders,
            g.row_h,
            g.folder_top,
            scroll,
            avail_h,
            &mut publish,
        );
        publish(
            "mobile.explorer.collections",
            strings.collections,
            g.org_top,
            g.row_h,
        );
        publish("mobile.explorer.tags", strings.tags, meta_top(1.0), g.row_h);
        publish(
            "mobile.explorer.trash",
            strings.trash,
            meta_top(2.0),
            g.row_h,
        );
        publish_window(rows, g.row_h, g.docs_top, scroll, avail_h, &mut publish);
    } else {
        publish_window(
            &model.rows,
            LIST_ROW_H,
            LIST_TOP,
            clamped_scroll,
            avail_h,
            &mut publish,
        );
    }

    let viewport_id = "mobile.explorer.scroll_viewport".to_string();
    nodes.insert(
        viewport_id.clone(),
        AccessibilityNode {
            id: viewport_id.clone(),
            role: AccessibilityRole::Region,
            name: strings.tab_explorer.to_string(),
            value: (max_scroll > 0.5).then(|| format!("{clamped_scroll:.0}/{max_scroll:.0}")),
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: content_left,
                y: safe_top + 56.0,
                width: content_w,
                height: avail_h,
            },
            children: viewport_children,
        },
    );
    main_children.push(viewport_id);
}

/// Publish the rows of the window that the view mounts, in row order.
fn publish_window(
    rows: &[ExplorerRow],
    row_h: f32,
    list_top: f32,
    scroll_y: f32,
    avail_h: f32,
    publish: &mut impl FnMut(&str, &str, f32, f32),
) {
    let window = row_window(rows.len(), row_h, list_top, scroll_y, avail_h);
    for idx in window.visible_range {
        let row = &rows[idx];
        publish(&row.id, &row.label, list_top + (idx as f32) * row_h, row_h);
    }
}

/// Compute `(avail_h, max_scroll)` for the active Explorer sub-view matching visual layout.
pub(super) fn explorer_scroll_metrics(
    state: &mut MobileAppState,
    viewport_height: f32,
    safe: SafeAreaMetrics,
) -> (f32, f32) {
    let effective_h = (viewport_height - safe.top - safe.bottom).max(160.0);
    explorer_model(state).scroll_metrics(effective_h)
}

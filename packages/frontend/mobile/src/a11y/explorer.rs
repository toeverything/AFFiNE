//! Explorer route accessibility tree builder covering root and all drill-down sub-views.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState, NavTarget,
};
use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

use crate::{
    explorer_model::{
        EXPLORER_CARD_GAP, EXPLORER_TAB_GAP, EXPLORER_TABS_H, ExplorerRow, LIST_ROW_H, LIST_TOP,
        RootGeometry, RowAction, current_target, explorer_model, row_window,
    },
    state::MobileAppState,
};

use super::SafeAreaMetrics;

/// Estimated width of a 17 px tab label: the view replaces it with the laid-out bounds.
fn tab_label_w(label: &str, selected: bool) -> f32 {
    let narrow = if selected { 9.0 } else { 8.5 };
    label
        .chars()
        .map(|ch| {
            if u32::from(ch) >= 0x2E80 {
                17.0
            } else {
                narrow
            }
        })
        .sum()
}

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
    let locale = state.locale();
    let scroll_y = state.explorer_scroll_y.max(0.0);
    let model = explorer_model(state);
    let (avail_h, max_scroll) = model.scroll_metrics(effective_h);
    let header_h = model.header_h();
    if model.tabs {
        let mut offset = 16.0;
        for (id, label, target) in crate::views::explorer_cards::tabs(state) {
            let selected = current_target(state) == &target;
            let width = tab_label_w(label, selected);
            nodes.insert(
                id.to_string(),
                AccessibilityNode {
                    id: id.to_string(),
                    role: AccessibilityRole::Button,
                    name: label.to_string(),
                    value: None,
                    state: AccessibilityState {
                        selected,
                        ..AccessibilityState::default()
                    },
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: content_left
                            + if is_rtl {
                                content_w - offset - width
                            } else {
                                offset
                            },
                        y: safe_top,
                        width,
                        height: EXPLORER_TABS_H,
                    },
                    children: Vec::new(),
                },
            );
            main_children.push(id.to_string());
            offset += width + EXPLORER_TAB_GAP;
        }
    }

    if !model.tabs {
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

    if matches!(current_target(state), NavTarget::Folder(_)) {
        let new_doc_id = "mobile.explorer.new_doc_btn".to_string();
        nodes.insert(
            new_doc_id.clone(),
            AccessibilityNode {
                id: new_doc_id.clone(),
                role: AccessibilityRole::Button,
                name: Key::MobileShellNewDocLabel.t(locale).to_string(),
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

    let clamped_scroll = scroll_y.clamp(0.0, max_scroll);
    let row_x = content_left + 16.0;
    let row_w = (content_w - 32.0).max(44.0);
    let mut viewport_children = Vec::new();
    let row_bounds = |vis_top: f32, h: f32| AccessibilityBounds {
        x: row_x,
        y: safe_top + header_h + vis_top,
        width: row_w,
        height: h,
    };
    if model.is_root {
        let g = RootGeometry::new(effective_h, model.folders.len(), model.cards_height());
        let scroll = clamped_scroll;
        let mut publish =
            |id: &str, name: &str, count: Option<usize>, top_in_content: f32, h: f32| {
                let vis_top = top_in_content - clamped_scroll;
                if vis_top < -1.0 || vis_top + h > avail_h + 1.0 {
                    return;
                }
                push_explorer_row(
                    nodes,
                    &mut viewport_children,
                    id,
                    name,
                    count,
                    row_bounds(vis_top, h),
                );
            };
        publish_window(
            &model.folders,
            g.row_h,
            g.folder_top,
            scroll,
            avail_h,
            &mut publish,
        );
        publish(
            "mobile.explorer.trash",
            Key::MobileShellTrash.t(locale),
            Some(model.trash_count),
            g.org_top,
            g.row_h,
        );
        let docs_w = if g.compact {
            (content_w - 2.0 * g.pad - 20.0) / 3.0
        } else {
            content_w - 2.0 * g.pad
        };
        let width = ((docs_w - EXPLORER_CARD_GAP) / 2.0).max(1.0);
        let mut cards: Vec<_> = model
            .cards_in_view(scroll - g.docs_top, avail_h, 0.0)
            .collect();
        cards.sort_by_key(|(_, card)| card.index);
        for (col, card) in cards {
            let y = g.docs_top + card.top - scroll;
            let clip = |top: f32, height: f32| {
                let visible_top = top.max(0.0);
                let visible_height = (top + height).min(avail_h) - visible_top;
                (visible_height > 0.0)
                    .then_some((safe_top + header_h + visible_top, visible_height))
            };
            let Some((visible_y, visible_height)) = clip(y, card.height) else {
                continue;
            };
            let row = &model.rows[card.index];
            let offset = g.pad
                + col as f32 * (width + EXPLORER_CARD_GAP)
                + if g.compact {
                    2.0 * (docs_w + 10.0)
                } else {
                    0.0
                };
            let x = content_left
                + if is_rtl {
                    content_w - offset - width
                } else {
                    offset
                };
            let bounds = AccessibilityBounds {
                x,
                y: visible_y,
                width,
                height: visible_height,
            };
            let mut add = |id: String, name: String, bounds| {
                viewport_children.push(id.clone());
                nodes.insert(
                    id.clone(),
                    AccessibilityNode {
                        id,
                        name,
                        bounds,
                        role: AccessibilityRole::Button,
                        value: None,
                        focused: false,
                        state: AccessibilityState::default(),
                        children: Vec::new(),
                    },
                );
            };
            add(row.id.to_string(), row.label.to_string(), bounds);
            if let crate::explorer_model::RowAction::Doc(doc) = &row.action
                && state.can_write_doc(state.active_workspace_id(), doc)
                && let Some((menu_y, menu_h)) = clip(y + 1.0, 44.0)
            {
                add(
                    format!("mobile.explorer.card_menu.{}", row.id),
                    Key::MobileShellDocActionsTitle.t(locale).to_string(),
                    AccessibilityBounds {
                        x: if is_rtl { x } else { x + width - 44.0 },
                        y: menu_y,
                        width: 44.0,
                        height: menu_h,
                    },
                );
            }
        }
    } else {
        let writable = !state.active_workspace_read_only();
        let ws = state.active_workspace();
        let ws_id = ws.scope.workspace_id.as_str();
        let window = row_window(
            model.rows.len(),
            LIST_ROW_H,
            LIST_TOP,
            clamped_scroll,
            avail_h,
        );
        for idx in window.visible_range {
            let row = &model.rows[idx];
            let top_in_content = LIST_TOP + (idx as f32) * LIST_ROW_H;
            let vis_top = top_in_content - clamped_scroll;
            if vis_top < -1.0 || vis_top + LIST_ROW_H > avail_h + 1.0 {
                continue;
            }
            let nav_fav = match &row.action {
                RowAction::Navigate(NavTarget::Collection(id)) if !id.is_empty() => Some((
                    FavoriteRef::new(FavoriteKind::Collection, id.as_str()),
                    format!(
                        "mobile.explorer.star.collection.{}",
                        crate::encode_scoped_doc_target(ws_id, id)
                    ),
                )),
                RowAction::Navigate(NavTarget::Tag(id)) if !id.is_empty() => Some((
                    FavoriteRef::new(FavoriteKind::Tag, id.as_str()),
                    format!(
                        "mobile.explorer.star.tag.{}",
                        crate::encode_scoped_doc_target(ws_id, id)
                    ),
                )),
                _ => None,
            };
            let count = nav_fav.as_ref().map(|_| row.count);
            push_explorer_row(
                nodes,
                &mut viewport_children,
                &row.id,
                &row.label,
                count,
                row_bounds(vis_top, LIST_ROW_H),
            );
            if writable && let Some((fav_ref, star_id)) = nav_fav {
                let is_favorite = ws.is_favorite_target(&fav_ref);
                nodes.insert(
                    star_id.clone(),
                    AccessibilityNode {
                        id: star_id.clone(),
                        role: AccessibilityRole::Button,
                        name: if is_favorite {
                            Key::MobileShellRemoveFromFavorites.t(locale)
                        } else {
                            Key::MobileShellAddToFavorites.t(locale)
                        }
                        .to_string(),
                        value: None,
                        state: AccessibilityState {
                            selected: is_favorite,
                            ..AccessibilityState::default()
                        },
                        focused: false,
                        bounds: AccessibilityBounds {
                            x: if is_rtl {
                                row_x + 6.0
                            } else {
                                row_x + row_w - 6.0 - 36.0
                            },
                            y: safe_top + header_h + vis_top + (LIST_ROW_H - 36.0) * 0.5,
                            width: 36.0,
                            height: 36.0,
                        },
                        children: Vec::new(),
                    },
                );
                viewport_children.push(star_id);
            }
        }
    }

    let viewport_id = "mobile.explorer.scroll_viewport".to_string();
    nodes.insert(
        viewport_id.clone(),
        AccessibilityNode {
            id: viewport_id.clone(),
            role: AccessibilityRole::Region,
            name: Key::MobileShellTabExplorer.t(locale).to_string(),
            value: (max_scroll > 0.5).then(|| format!("{clamped_scroll:.0}/{max_scroll:.0}")),
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: content_left,
                y: safe_top + header_h,
                width: content_w,
                height: avail_h,
            },
            children: viewport_children,
        },
    );
    main_children.push(viewport_id);
}

/// Publish the rows of the window that the view mounts, in row order.
fn push_explorer_row(
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    viewport_children: &mut Vec<String>,
    id: &str,
    name: &str,
    count: Option<usize>,
    bounds: AccessibilityBounds,
) {
    nodes.insert(
        id.to_string(),
        AccessibilityNode {
            id: id.to_string(),
            role: AccessibilityRole::Button,
            name: name.to_string(),
            value: count.map(|count| count.to_string()),
            state: AccessibilityState::default(),
            focused: false,
            bounds,
            children: Vec::new(),
        },
    );
    viewport_children.push(id.to_string());
}

fn publish_window(
    rows: &[ExplorerRow],
    row_h: f32,
    list_top: f32,
    scroll_y: f32,
    avail_h: f32,
    publish: &mut impl FnMut(&str, &str, Option<usize>, f32, f32),
) {
    let window = row_window(rows.len(), row_h, list_top, scroll_y, avail_h);
    for idx in window.visible_range {
        let row = &rows[idx];
        let count = matches!(
            row.action,
            crate::explorer_model::RowAction::Navigate(
                NavTarget::Collection(_) | NavTarget::Tag(_)
            )
        )
        .then_some(row.count);
        publish(
            &row.id,
            &row.label,
            count,
            list_top + (idx as f32) * row_h,
            row_h,
        );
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

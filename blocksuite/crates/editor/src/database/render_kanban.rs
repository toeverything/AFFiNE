//! Kanban view renderer for `affine:database` (`0.27.5` `kanban/kanban-view-manager.ts`).

use blocksuite_playground_doc::read::DatabaseColumn;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseActiveCellLayout, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitTarget,
    DatabasePopoverAnchor, InlineAxis,
    add_group::{ADD_GROUP_W, can_add_group, push_add_group_button},
    column_ops::SelectColumnStyleCache,
    group_view_rows_with_titles,
    render::{DatabasePrim, DbRenderCtx},
    render_kanban_card::render_kanban_card,
    resolve_effective_group_by, resolve_tag_color,
};

const LANE_WIDTH: f32 = 260.0;
const LANE_GAP: f32 = 12.0;
const LANE_PAD: f32 = 4.0;
const CARD_GAP: f32 = 12.0;
const LANE_HEADER_HEIGHT: f32 = 36.0;
const PAD_X: f32 = 8.0;

impl DatabaseAuthoringHit {
    /// The title bar of a Kanban lane, in the same coordinates as its drop target.
    pub fn kanban_lane_header(&self) -> Option<FlowRect> {
        matches!(
            self.kind,
            DatabaseAuthoringHitKind::KanbanLaneDropTarget { .. }
        )
        .then(|| FlowRect::new(self.rect.x, self.rect.y, self.rect.w, LANE_HEADER_HEIGHT))
    }
}

#[allow(clippy::type_complexity)]
pub(super) fn render_kanban_view<'a>(
    ctx: &DbRenderCtx<'a>,
    top_y: f32,
) -> (
    f32,
    f32,
    Vec<DatabasePrim>,
    Vec<DatabaseHitTarget>,
    Vec<DatabaseAuthoringHit>,
    Option<DatabasePopoverAnchor>,
    Option<DatabaseActiveCellLayout>,
) {
    let mut prims = Vec::new();
    let mut hits = Vec::new();
    let mut authoring_hits = Vec::new();
    let mut popover_anchor = None;
    let mut active_cell_rect = None;

    // Resolve groupBy column via shared canonical helper.
    let Some(group_by) = resolve_effective_group_by(ctx.view, ctx.data) else {
        let empty_rect = FlowRect::new(PAD_X, top_y, (ctx.width - 2.0 * PAD_X).max(1.0), 64.0);
        prims.push(DatabasePrim::Quad {
            rect: empty_rect,
            fill: Some(ctx.palette.background_secondary),
            border: Some(ctx.palette.border),
            radius: 6.0,
            dashed: false,
        });
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseKanbanNoGroupableProperty.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_sm_px,
                400.0,
                ctx.palette.text_secondary,
            ),
            empty_rect.x + 12.0,
            empty_rect.y,
            (empty_rect.w - 24.0).max(1.0),
            64.0,
            InlineAlign::Center,
        ));
        return (
            64.0,
            0.0,
            prims,
            hits,
            authoring_hits,
            popover_anchor,
            active_cell_rect,
        );
    };

    let buckets = group_view_rows_with_titles(
        ctx.rows,
        ctx.view,
        &group_by,
        ctx.data,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
    );
    let lane_count = buckets.len().max(1);
    let add_group = can_add_group(ctx, &group_by);
    let add_group_w = if add_group {
        ADD_GROUP_W + LANE_GAP
    } else {
        0.0
    };
    let total_kanban_w = lane_count as f32 * LANE_WIDTH
        + lane_count.saturating_sub(1) as f32 * LANE_GAP
        + add_group_w;
    let axis = InlineAxis::new(ctx.direction, total_kanban_w - add_group_w);
    let ordered_lanes = axis.order_indices(buckets.len());

    // Visible card properties ordered by `view.columns` first, then remaining schema columns
    // (mirroring `0.27.5` `kanban-view-manager.ts` `propertiesRaw$`), excluding title & groupBy.
    let visible_prop_ids = kanban_visible_columns(ctx.view, ctx.data, &group_by.column_id);
    let mut select_caches: Vec<Option<SelectColumnStyleCache<'a>>> = visible_prop_ids
        .iter()
        .map(|col| {
            matches!(col.column_type.as_str(), "select" | "multi-select")
                .then(|| SelectColumnStyleCache::new(Some(col), ctx.theme))
        })
        .collect();

    let align = if ctx.direction.is_rtl() {
        InlineAlign::Right
    } else {
        InlineAlign::Left
    };

    let mut max_lane_h = 110.0_f32;
    let inner_avail_w = (ctx.width - 2.0 * PAD_X).max(1.0);
    let mut lane_x = if ctx.direction.is_rtl() && total_kanban_w < inner_avail_w {
        ctx.width - PAD_X - total_kanban_w
    } else {
        PAD_X
    };
    if add_group && ctx.direction.is_rtl() {
        push_add_group_button(ctx, lane_x, top_y + 6.0, &mut prims, &mut authoring_hits);
        lane_x += add_group_w;
    }

    for &b_idx in &ordered_lanes {
        let bucket = &buckets[b_idx];
        let is_drag_target = ctx
            .ui_state
            .authoring
            .kanban_drag
            .as_ref()
            .is_some_and(|d| d.target_bucket_key == bucket.key);
        let show_lane_ops = ctx.form_factor.is_touch_form_factor() || is_drag_target;

        // Reserve optional drag-target highlight slot (`kanban/pc/group.ts`: borderless transparent lane).
        let lane_highlight_idx = is_drag_target.then(|| {
            let idx = prims.len();
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(lane_x, top_y, LANE_WIDTH, 110.0),
                fill: Some(ctx.palette.brand.opacity(0.06)),
                border: Some(ctx.palette.brand),
                radius: 8.0,
                dashed: false,
            });
            idx
        });

        let mut cy = top_y + 6.0;
        // Lane header (`group-header`: 32px, colored tag pill + 20x20 count badge + hover `+`/`⋯`).
        let (pill_bg, pill_ink) = bucket
            .color
            .as_deref()
            .map_or((ctx.palette.hover, ctx.palette.text_primary), |c| {
                resolve_tag_color(c, ctx.theme)
            });
        let pill_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, pill_ink);
        let max_pill_w = (LANE_WIDTH - 92.0).max(24.0);
        let (_, pill_layout) = ctx.truncate_text(
            &bucket.label.text(ctx.locale),
            pill_style,
            (max_pill_w - 14.0).max(1.0),
            22.0,
        );
        let pill_w = (pill_layout.content_width().ceil() + 14.0).min(max_pill_w);
        let pill_x = if ctx.direction.is_rtl() {
            lane_x + LANE_WIDTH - LANE_PAD - pill_w
        } else {
            lane_x + LANE_PAD
        };
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(pill_x, cy, pill_w, 22.0),
            fill: Some(pill_bg),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: pill_x + 7.0,
            y: cy,
            layout: pill_layout,
            clip: Some(FlowRect::new(
                pill_x + 4.0,
                cy,
                (pill_w - 8.0).max(1.0),
                22.0,
            )),
        });

        if !bucket.rows.is_empty() {
            let count_str = bucket.rows.len().to_string();
            let count_x = if ctx.direction.is_rtl() {
                pill_x - 28.0
            } else {
                pill_x + pill_w + 8.0
            };
            let count_rect = FlowRect::new(count_x, cy + 1.0, 20.0, 20.0);
            prims.push(DatabasePrim::Quad {
                rect: count_rect,
                fill: Some(ctx.palette.background_secondary),
                border: None,
                radius: 4.0,
                dashed: false,
            });
            prims.push(ctx.single_line_clipped(
                &count_str,
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    ctx.palette.text_secondary,
                ),
                count_rect.x,
                count_rect.y,
                count_rect.w,
                count_rect.h,
                InlineAlign::Center,
            ));
        }

        if !ctx.mobile_readonly && show_lane_ops {
            let plus_x = if ctx.direction.is_rtl() {
                lane_x + LANE_PAD
            } else {
                lane_x + LANE_WIDTH - LANE_PAD - 22.0
            };
            let plus_rect = FlowRect::new(plus_x, cy + 1.0, 20.0, 20.0);
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(plus_rect.x + 3.0, plus_rect.y + 3.0, 14.0, 14.0),
                icon: IconPaint::from_def(&ui_tokens::icons::PLUS),
                color: ctx.palette.icon,
            });
            authoring_hits.push(DatabaseAuthoringHit {
                rect: plus_rect,
                kind: DatabaseAuthoringHitKind::KanbanAddRowInGroup {
                    column_id: group_by.column_id.clone(),
                    seed_value: bucket.seed_value.clone(),
                },
                scrolls_x: true,
            });
        }
        cy = top_y + LANE_HEADER_HEIGHT;

        // Cards inside this lane.
        let card_w = LANE_WIDTH - 2.0 * LANE_PAD;
        for row in &bucket.rows {
            let card_h = render_kanban_card(
                ctx,
                row,
                &group_by.column_id,
                &bucket.key,
                &visible_prop_ids,
                &mut select_caches,
                lane_x + LANE_PAD,
                cy,
                card_w,
                align,
                &mut prims,
                &mut hits,
                &mut authoring_hits,
                &mut popover_anchor,
                &mut active_cell_rect,
            );
            cy += card_h + CARD_GAP;
        }

        // Lane footer `+ Add` trigger (`kanban/pc/group.ts`: always reserves 28px height so
        // hovering never shifts document flow; painted only on lane hover or touch form factors).
        if !ctx.mobile_readonly {
            let add_h = 28.0_f32;
            let add_rect = FlowRect::new(lane_x + LANE_PAD, cy, card_w, add_h);
            if show_lane_ops {
                prims.push(DatabasePrim::Quad {
                    rect: add_rect,
                    fill: Some(ctx.palette.hover),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
                let icon_x = if ctx.direction.is_rtl() {
                    add_rect.right() - 20.0
                } else {
                    add_rect.x + 6.0
                };
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(icon_x, add_rect.y + 7.0, 14.0, 14.0),
                    icon: IconPaint::from_def(&ui_tokens::icons::PLUS),
                    color: ctx.palette.icon,
                });
                let text_x = if ctx.direction.is_rtl() {
                    add_rect.x + 6.0
                } else {
                    add_rect.x + 24.0
                };
                prims.push(ctx.single_line_clipped(
                    Key::EditorCommonAdd.t(ctx.locale),
                    InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_xs_px + 1.0,
                        400.0,
                        ctx.palette.text_secondary,
                    ),
                    text_x,
                    add_rect.y,
                    (add_rect.w - 30.0).max(1.0),
                    add_h,
                    align,
                ));
            }
            authoring_hits.push(DatabaseAuthoringHit {
                rect: add_rect,
                kind: DatabaseAuthoringHitKind::KanbanAddRowInGroup {
                    column_id: group_by.column_id.clone(),
                    seed_value: bucket.seed_value.clone(),
                },
                scrolls_x: true,
            });
            cy += add_h + CARD_GAP;
        }

        let lane_h = (cy - top_y + LANE_PAD - CARD_GAP).max(110.0);
        if let Some(idx) = lane_highlight_idx
            && let Some(DatabasePrim::Quad { rect, .. }) = prims.get_mut(idx)
        {
            rect.h = lane_h;
        }
        if !ctx.mobile_readonly
            && ctx
                .ui_state
                .authoring
                .lane_menu
                .as_ref()
                .is_some_and(|m| m.column_id == group_by.column_id && m.bucket_key == bucket.key)
        {
            popover_anchor = Some(DatabasePopoverAnchor {
                rect: FlowRect::new(
                    (lane_x + LANE_WIDTH - 24.0 - 8.0).max(lane_x + 2.0),
                    top_y + 8.0,
                    24.0,
                    24.0,
                ),
                scrolls_x: true,
            });
        }
        if !ctx.mobile_readonly {
            authoring_hits.push(DatabaseAuthoringHit {
                rect: FlowRect::new(lane_x, top_y, LANE_WIDTH, lane_h),
                kind: DatabaseAuthoringHitKind::KanbanLaneDropTarget {
                    column_id: group_by.column_id.clone(),
                    bucket_key: bucket.key.clone(),
                    seed_value: bucket.seed_value.clone(),
                },
                scrolls_x: true,
            });
        }
        max_lane_h = max_lane_h.max(lane_h);
        lane_x += LANE_WIDTH + LANE_GAP;
    }

    if add_group && !ctx.direction.is_rtl() {
        push_add_group_button(ctx, lane_x, top_y + 6.0, &mut prims, &mut authoring_hits);
    }
    let max_scroll_x = (total_kanban_w + 2.0 * PAD_X - ctx.width).max(0.0).ceil();
    (
        max_lane_h,
        max_scroll_x,
        prims,
        hits,
        authoring_hits,
        popover_anchor,
        active_cell_rect,
    )
}

pub(crate) fn kanban_visible_columns<'a>(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &'a blocksuite_playground_doc::read::DatabaseData,
    group_by_col_id: &str,
) -> Vec<&'a DatabaseColumn> {
    let mut visible: Vec<&DatabaseColumn> = Vec::new();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for vc in &view.columns {
        seen.insert(vc.id.as_str());
        if vc.hide == Some(true) || vc.id == group_by_col_id {
            continue;
        }
        if let Some(col) = data.columns.iter().find(|c| c.id == vc.id)
            && col.column_type != "title"
        {
            visible.push(col);
        }
    }
    for col in &data.columns {
        if seen.contains(col.id.as_str()) || col.column_type == "title" || col.id == group_by_col_id
        {
            continue;
        }
        visible.push(col);
    }
    visible
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::{
        DatabaseColumn, DatabaseData, DatabaseView, DatabaseViewColumn, DatabaseViewMode, RichText,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn kanban_card_fields_follow_view_columns_order() {
        let col = |id: &str, ty: &str| DatabaseColumn {
            id: id.into(),
            column_type: ty.into(),
            name: id.into(),
            data: json!({}),
        };
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![
                col("title", "title"),
                col("col-status", "select"),
                col("col-tags", "multi-select"),
                col("col-start", "date"),
                col("col-end", "date"),
                col("col-progress", "progress"),
                col("col-budget", "number"),
            ],
            views: vec![],
            cells: BTreeMap::new(),
            rows: vec![],
        };
        let mut view = DatabaseView {
            id: "v-k".into(),
            name: "Kanban".into(),
            mode: DatabaseViewMode::Kanban,
            columns: vec![
                DatabaseViewColumn {
                    id: "title".into(),
                    width: None,
                    hide: None,
                    stat_calc_type: None,
                },
                DatabaseViewColumn {
                    id: "col-tags".into(),
                    width: None,
                    hide: None,
                    stat_calc_type: None,
                },
                DatabaseViewColumn {
                    id: "col-progress".into(),
                    width: None,
                    hide: None,
                    stat_calc_type: None,
                },
                DatabaseViewColumn {
                    id: "col-budget".into(),
                    width: None,
                    hide: None,
                    stat_calc_type: None,
                },
            ],
            filter: None,
            sort: None,
            group_by: None,
            group_properties: vec![],
            header: None,
            date: None,
            card: None,
            ui: None,
            extra: BTreeMap::new(),
        };
        let ids: Vec<&str> = kanban_visible_columns(&view, &data, "col-status")
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "col-tags",
                "col-progress",
                "col-budget",
                "col-start",
                "col-end"
            ]
        );

        // Reordering `view.columns` and hiding `col-progress` changes card visible fields
        // without truncating at 3 columns (`0.27.5` `kanban/pc/card.ts`).
        view.columns = vec![
            DatabaseViewColumn {
                id: "col-budget".into(),
                width: None,
                hide: None,
                stat_calc_type: None,
            },
            DatabaseViewColumn {
                id: "col-progress".into(),
                width: None,
                hide: Some(true),
                stat_calc_type: None,
            },
            DatabaseViewColumn {
                id: "col-start".into(),
                width: None,
                hide: None,
                stat_calc_type: None,
            },
        ];
        let reordered: Vec<&str> = kanban_visible_columns(&view, &data, "col-status")
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            reordered,
            vec!["col-budget", "col-start", "col-tags", "col-end"]
        );
    }
}

//! Kanban view renderer for `affine:database` (`0.27.5` `kanban/kanban-view-manager.ts`).

use std::collections::HashMap;

use blocksuite_playground_doc::read::{DatabaseColumn, DatabaseGroupBy};
use ui_tokens::icons::{self, IconDef};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseActiveCellLayout, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseGroupBucket,
    DatabaseHitTarget, DatabasePopoverAnchor, InlineAxis,
    add_group::{add_group_button_width, can_add_group, push_add_group_button},
    column_ops::SelectColumnStyleCache,
    group_view_rows_with_titles,
    render::{DatabasePrim, DbRenderCtx},
    render_kanban_card::render_kanban_card,
    resolve_effective_group_by, resolve_tag_color,
};

pub(super) const LANE_WIDTH: f32 = 260.0;
pub(super) const LANE_GAP: f32 = 20.0;
const LANE_PAD: f32 = 4.0;
const CARD_GAP: f32 = 12.0;
pub(super) const LANE_HEADER_HEIGHT: f32 = 36.0;
const PAD_X: f32 = 8.0;

pub(super) struct KanbanLaneLayout {
    pub group_by: DatabaseGroupBy,
    pub buckets: Vec<DatabaseGroupBucket>,
    pub order: Vec<usize>,
    pub first_x: f32,
    pub add_group_w: f32,
    pub total_width: f32,
}

pub(super) fn layout_kanban_lanes(ctx: &DbRenderCtx<'_>) -> Option<KanbanLaneLayout> {
    let group_by = resolve_effective_group_by(ctx.view, ctx.data)?;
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
    let add_group_w = if can_add_group(ctx, &group_by) {
        add_group_button_width(ctx) + LANE_GAP
    } else {
        0.0
    };
    let total_width = lane_count as f32 * LANE_WIDTH
        + lane_count.saturating_sub(1) as f32 * LANE_GAP
        + add_group_w;
    let axis = InlineAxis::new(ctx.direction, total_width - add_group_w);
    let order = axis.order_indices(buckets.len());
    let inner_avail_w = (ctx.width - 2.0 * PAD_X).max(1.0);
    let first_x = if ctx.direction.is_rtl() && total_width < inner_avail_w {
        ctx.width - PAD_X - total_width
    } else {
        PAD_X
    };
    Some(KanbanLaneLayout {
        group_by,
        buckets,
        order,
        first_x,
        add_group_w,
        total_width,
    })
}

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
    row_icons: &HashMap<&str, &'static IconDef>,
    top_y: f32,
    layout: Option<&KanbanLaneLayout>,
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

    let Some(layout) = layout else {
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

    let group_by = &layout.group_by;
    let add_group = layout.add_group_w > 0.0;

    // Visible card properties ordered by `view.columns` first, then remaining schema columns
    // (mirroring `0.27.5` `kanban-view-manager.ts` `propertiesRaw$`).
    let visible_prop_ids = kanban_visible_columns(ctx.view, ctx.data);
    let mut prop_lines = Vec::with_capacity(visible_prop_ids.len());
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
    let mut lane_x = layout.first_x;
    if add_group && ctx.direction.is_rtl() {
        push_add_group_button(ctx, lane_x, top_y, &mut prims, &mut authoring_hits);
        lane_x += layout.add_group_w;
    }

    for &b_idx in &layout.order {
        let bucket = &layout.buckets[b_idx];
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
                row_icons
                    .get(row.row_id.as_str())
                    .copied()
                    .unwrap_or(&icons::TEXT),
                &group_by.column_id,
                &bucket.key,
                &visible_prop_ids,
                &mut select_caches,
                &mut prop_lines,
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
        push_add_group_button(ctx, lane_x, top_y, &mut prims, &mut authoring_hits);
    }
    let max_scroll_x = (layout.total_width + 2.0 * PAD_X - ctx.width)
        .max(0.0)
        .ceil();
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

pub(super) fn kanban_title_column_id(data: &blocksuite_playground_doc::read::DatabaseData) -> &str {
    data.columns
        .iter()
        .find(|col| col.column_type == "title")
        .map_or("title", |col| col.id.as_str())
}

pub(crate) fn kanban_visible_columns<'a>(
    view: &blocksuite_playground_doc::read::DatabaseView,
    data: &'a blocksuite_playground_doc::read::DatabaseData,
) -> Vec<&'a DatabaseColumn> {
    // The native header renders the row title and type icon. Configured columns
    // that the header does not render still belong in the property rows.
    let title_id = kanban_title_column_id(data);
    let in_header = |col: &DatabaseColumn| col.id == title_id && col.column_type == "title";
    let mut visible: Vec<&DatabaseColumn> = Vec::new();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for vc in &view.columns {
        seen.insert(vc.id.as_str());
        if vc.hide == Some(true) {
            continue;
        }
        if let Some(col) = data.columns.iter().find(|c| c.id == vc.id)
            && !in_header(col)
        {
            visible.push(col);
        }
    }
    for col in &data.columns {
        if seen.contains(col.id.as_str()) || in_header(col) {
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
        let ids: Vec<&str> = kanban_visible_columns(&view, &data)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "col-tags",
                "col-progress",
                "col-budget",
                "col-status",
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
        let reordered: Vec<&str> = kanban_visible_columns(&view, &data)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(
            reordered,
            vec![
                "col-budget",
                "col-start",
                "col-status",
                "col-tags",
                "col-end"
            ]
        );
    }
}

#[cfg(test)]
mod visual_tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{
        DatabaseColumn, DatabaseData, DatabaseRow, DatabaseViewMode, RichText,
    };
    use serde_json::json;
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::{
        block_flow::FormFactor,
        database::{DatabaseUiState, layout_database_block, view_tabs::default_table_view},
        i18n::Locale,
        theme::PlaygroundTheme,
    };

    #[test]
    fn database_kanban_renders_empty_grouping_property_and_grows_for_each_visible_field() {
        let mut view = default_table_view(Locale::En);
        view.mode = DatabaseViewMode::Kanban;
        let column = |id: &str, column_type: &str| DatabaseColumn {
            id: id.into(),
            column_type: column_type.into(),
            name: id.into(),
            data: json!({}),
        };
        let mut data = DatabaseData {
            title: RichText::default(),
            columns: vec![column("Status", "select")],
            views: vec![view],
            cells: BTreeMap::new(),
            rows: vec![DatabaseRow {
                row_id: "empty".into(),
                ..Default::default()
            }],
        };
        let app = Application::with_platform(HeadlessPlatform::new(900, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let layout = |data: &DatabaseData| {
                    layout_database_block(
                        data,
                        &DatabaseUiState::default(),
                        860.0,
                        PlaygroundTheme::Light,
                        Direction::Ltr,
                        Locale::En,
                        FormFactor::Desktop,
                        false,
                        0,
                        &|_| 0,
                        &BTreeMap::new(),
                        window,
                    )
                };
                let card = |out: &crate::database::DatabaseLayoutOutput| {
                    out.authoring_hits.iter().find(|hit| matches!(
                        &hit.kind, DatabaseAuthoringHitKind::KanbanCardDragRegion { row_id, .. }
                            if row_id == "empty"
                    )).unwrap().rect
                };
                let out = layout(&data);
                let rect = card(&out);
                let divider_ink = PlaygroundTheme::Light
                    .css_var("--affine-v2-layer-insideBorder-border")
                    .unwrap();
                let property_icon =
                    crate::theme::IconPaint::named(crate::database::column_icon_name("select"));
                assert!(out.prims.iter().any(|p| matches!(
                    p, DatabasePrim::Icon { rect: icon_rect, icon, .. }
                        if rect.contains(icon_rect.x, icon_rect.y)
                            && icon.svg_str() == property_icon.svg_str()
                )));
                assert!(out.authoring_hits.iter().any(|hit| matches!(
                    &hit.kind, DatabaseAuthoringHitKind::EditCell { column_id, .. }
                        if column_id == "Status" && rect.contains(hit.rect.x, hit.rect.y)
                )));
                assert!(out.prims.iter().any(|prim| matches!(
                    prim,
                    DatabasePrim::Quad { rect: line, fill: Some(ink), border: None, .. }
                        if line.x == rect.x + 1.0
                            && line.w == rect.w - 2.0
                            && line.h == 1.0
                            && line.y == line.y.round()
                            && rect.contains(line.x, line.y)
                            && *ink == divider_ink
                )));
                data.columns.push(column("Notes", "rich-text"));
                let more = layout(&data);
                assert!(card(&more).h > rect.h);
            })
            .unwrap();
        });
    }

    #[test]
    fn kanban_add_group_button_matches_js_icon_geometry_across_direction_and_form_factor() {
        let mut view = default_table_view(Locale::En);
        view.mode = DatabaseViewMode::Kanban;
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "Status".into(),
                column_type: "select".into(),
                name: "Status".into(),
                data: json!({ "options": [] }),
            }],
            views: vec![view],
            cells: BTreeMap::new(),
            rows: vec![DatabaseRow {
                row_id: "r1".into(),
                ..Default::default()
            }],
        };
        let app = Application::with_platform(HeadlessPlatform::new(900, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let expected_icon =
                    crate::theme::IconPaint::from_def(&ui_tokens::icons::ADD_CURSOR);
                let hover_fill = PlaygroundTheme::Light.palette().hover;
                for (direction, form_factor, active, expected_hit_size) in [
                    (Direction::Ltr, FormFactor::Desktop, false, 24.0),
                    (Direction::Rtl, FormFactor::Desktop, true, 24.0),
                    (Direction::Ltr, FormFactor::Phone, false, 44.0),
                    (Direction::Rtl, FormFactor::Phone, true, 44.0),
                ] {
                    let mut ui_state = DatabaseUiState::default();
                    if active {
                        ui_state.authoring.toolbar_panel =
                            Some(crate::database::ActiveToolbarPanel::AddGroup);
                    }
                    let (out, snapshots_enabled) = crate::database::with_database_snapshots(|| {
                        let out = layout_database_block(
                            &data,
                            &ui_state,
                            860.0,
                            PlaygroundTheme::Light,
                            direction,
                            Locale::En,
                            form_factor,
                            false,
                            0,
                            &|_| 0,
                            &BTreeMap::new(),
                            window,
                        );
                        (out, crate::database::database_snapshots_enabled())
                    });
                    let hit = out
                        .authoring_hits
                        .iter()
                        .find(|h| {
                            h.kind
                                == DatabaseAuthoringHitKind::View(
                                    crate::database::DatabaseViewAction::OpenAddGroup,
                                )
                        })
                        .expect("OpenAddGroup hit");
                    assert_eq!(
                        (hit.rect.w, hit.rect.h),
                        (expected_hit_size, expected_hit_size)
                    );
                    assert!(hit.scrolls_x);
                    let icon = out
                        .prims
                        .iter()
                        .find_map(|p| match p {
                            DatabasePrim::Icon { rect, icon, .. }
                                if hit.rect.contains(rect.x + 1.0, rect.y + 1.0) =>
                            {
                                Some((*rect, icon))
                            }
                            _ => None,
                        })
                        .expect("AddCursorIcon primitive");
                    assert_eq!((icon.0.w, icon.0.h), (16.0, 16.0));
                    assert_eq!(icon.1.svg_str(), expected_icon.svg_str());
                    assert!(
                        !out.prims.iter().any(|p| matches!(
                            p,
                            DatabasePrim::Text { x, y, .. } if hit.rect.contains(*x, *y)
                        )),
                        "Add Group button must not draw a text label"
                    );
                    let has_active_bg = out.prims.iter().any(|p| {
                        matches!(
                            p,
                            DatabasePrim::Quad { rect, fill: Some(fill), radius, .. }
                                if hit.rect.contains(rect.x + 1.0, rect.y + 1.0)
                                    && (rect.w, rect.h) == (24.0, 24.0)
                                    && *fill == hover_fill
                                    && (*radius - 4.0).abs() < 0.01
                        )
                    });
                    assert_eq!(has_active_bg, active);
                    if snapshots_enabled {
                        let region = out
                            .snapshots
                            .regions()
                            .expect("kanban snapshot regions must be collected under harness")
                            .iter()
                            .find(|r| r.suffix == "kanban.add_group")
                            .expect("kanban.add_group snapshot region");
                        assert_eq!(region.text, "Add Group");
                        assert_eq!(region.rect, hit.rect);
                    }
                }
            })
            .unwrap();
        });
    }
}

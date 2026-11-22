//! Database toolbar and screen-space rule popovers
//! for `affine:database`, persisting rules losslessly to `DataView` JSON (`0.27.5` wire format).

mod json_ops;
mod panels;
mod toolbar;

use blocksuite_playground_doc::read::DatabaseView;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    COLUMN_TYPES, DatabaseUiState, DatabaseViewAction, InlineAxis,
    authoring::{ActiveToolbarPanel, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    calendar_edit::resolve_calendar_date_columns,
    cell_editor::parse_date_input_ms,
    column_icon_name,
    column_ops::ordered_properties,
    format_database_date,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
    view_settings::property_hidden,
};

pub(super) use json_ops::insert_filter_condition;
use json_ops::parse_filter_chips;
pub use json_ops::{
    FilterRuleItem, SortRuleItem, append_filter_rule_json, build_group_by_for_column,
    default_operator_for_column_type, filter_op_label, filter_op_takes_no_arg,
    normalize_operator_for_column_type, operators_for_column_type, parse_sort_rules,
    remove_filter_condition_json, remove_sort_rule_json, rule_to_condition_json,
    toggle_sort_rule_dir_json, upsert_sort_rule_json,
};
pub use toolbar::{desktop_view_tools_hover_only, view_toolbar_active_rules};
pub(super) use toolbar::{
    render_active_rule_chips, render_inline_toolbar_triggers, render_view_toolbar,
};

/// Transient draft rule inside the Filter panel before clicking Apply.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FilterDraftState {
    pub column_id: String,
    pub function: String,
    pub value: String,
}

impl Default for FilterDraftState {
    fn default() -> Self {
        Self {
            column_id: String::new(),
            function: "is".to_string(),
            value: String::new(),
        }
    }
}

/// Compute the screen-space `(width, height)` for an open toolbar popover (`Filter` / `Sort` /
/// `GroupBy`).
pub(super) fn measure_toolbar_panel_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel: ActiveToolbarPanel,
) -> (f32, f32) {
    match panel {
        ActiveToolbarPanel::Filter => {
            let draft = &ctx.ui_state.authoring.filter_draft;
            let col = ctx.data.columns.iter().find(|c| c.id == draft.column_id);
            let col_type = col.map_or("rich-text", |c| c.column_type.as_str());
            let is_select = matches!(col_type, "select" | "multi-select");
            let opts_count = if is_select {
                col.map_or(0, |c| c.select_options().len())
            } else {
                0
            };
            let extra_chips_h =
                if is_select && !filter_op_takes_no_arg(&draft.function) && opts_count > 0 {
                    30.0
                } else {
                    0.0
                };
            let existing = parse_filter_chips(
                view.filter.as_ref(),
                &ctx.data.columns,
                ctx.offset_at_ms,
                ctx.locale,
            );
            let rows_h = existing.len().min(5) as f32 * 24.0;
            (310.0, 96.0 + extra_chips_h + rows_h)
        }
        _ => {
            let count = if matches!(
                panel,
                ActiveToolbarPanel::CalendarStart | ActiveToolbarPanel::CalendarEnd
            ) {
                ctx.data
                    .columns
                    .iter()
                    .filter(|col| col.column_type == "date")
                    .count()
            } else {
                ctx.data.columns.len()
            };
            (
                248.0,
                (36.0 + 28.0 * panel_row_count(count, panel) as f32).min(360.0),
            )
        }
    }
}

/// Paint an open toolbar popover at `panel_rect` (screen space) and return the screen-space rect
/// of its Filter value text input box when active.
pub(super) fn render_toolbar_panel_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel: ActiveToolbarPanel,
    panel_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<FlowRect> {
    match panel {
        ActiveToolbarPanel::Filter => render_filter_panel_at(ctx, view, panel_rect, prims, hits),
        _ => {
            panels::render_column_list(ctx, view, panel, panel_rect, prims, hits);
            None
        }
    }
}

fn render_filter_panel_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<FlowRect> {
    let draft = &ctx.ui_state.authoring.filter_draft;
    let col = ctx
        .data
        .columns
        .iter()
        .find(|c| c.id == draft.column_id)
        .or_else(|| ctx.data.columns.first());
    let col_id = col.map_or("title", |c| c.id.as_str());
    let col_name = col.map_or(Key::EditorDatabaseColumnTitle.t(ctx.locale), |c| {
        c.name.as_str()
    });
    let col_type = col.map_or("title", |c| c.column_type.as_str());
    let op_func = normalize_operator_for_column_type(col_type, &draft.function, &draft.value);
    let op_label = filter_op_label(&op_func, ctx.locale);
    let needs_arg = !filter_op_takes_no_arg(&op_func);
    let is_select = matches!(col_type, "select" | "multi-select");

    prims.push(DatabasePrim::Quad {
        rect: panel_rect,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let mut py = panel_rect.y + 8.0;
    let title_inset = if ctx.ui_state.authoring.toolbar_from_settings {
        panels::push_back(ctx, panel_rect.x + 6.0, panel_rect.y + 4.0, prims, hits);
        34.0
    } else {
        10.0
    };
    prims.push(ctx.single_line_clipped(
        Key::EditorDatabaseFilterAddRule.t(ctx.locale),
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            600.0,
            ctx.palette.text_secondary,
        ),
        panel_rect.x + title_inset,
        py,
        panel_rect.w - title_inset - 10.0,
        18.0,
        InlineAlign::Left,
    ));
    py += 22.0;

    // Row 1: [Column v] [Operator v]
    let col_rect = FlowRect::new(panel_rect.x + 10.0, py, 138.0, 26.0);
    prims.push(DatabasePrim::Quad {
        rect: col_rect,
        fill: Some(ctx.palette.background_secondary),
        border: Some(ctx.palette.border),
        radius: 4.0,
        dashed: false,
    });
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(col_rect.x + 6.0, col_rect.y + 5.0, 16.0, 16.0),
        icon: IconPaint::named(column_icon_name(col_type)),
        color: ctx.palette.icon,
    });
    prims.push(ctx.single_line_clipped(
        col_name,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        ),
        col_rect.x + 26.0,
        col_rect.y,
        col_rect.w - 46.0,
        col_rect.h,
        InlineAlign::Left,
    ));
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(col_rect.right() - 16.0, col_rect.y + 7.0, 12.0, 12.0),
        icon: IconPaint::from_def(&ui_tokens::icons::ARROW_DOWN_SMALL),
        color: ctx.palette.text_secondary,
    });
    hits.push(DatabaseAuthoringHit {
        rect: col_rect,
        kind: DatabaseAuthoringHitKind::FilterDraftCycleColumn,
        scrolls_x: false,
    });

    let op_rect = FlowRect::new(col_rect.right() + 6.0, py, 146.0, 26.0);
    prims.push(DatabasePrim::Quad {
        rect: op_rect,
        fill: Some(ctx.palette.background_secondary),
        border: Some(ctx.palette.border),
        radius: 4.0,
        dashed: false,
    });
    prims.push(ctx.single_line_clipped(
        &op_label,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        ),
        op_rect.x + 8.0,
        op_rect.y,
        op_rect.w - 24.0,
        op_rect.h,
        InlineAlign::Left,
    ));
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(op_rect.right() - 16.0, op_rect.y + 7.0, 12.0, 12.0),
        icon: IconPaint::from_def(&ui_tokens::icons::ARROW_DOWN_SMALL),
        color: ctx.palette.text_secondary,
    });
    hits.push(DatabaseAuthoringHit {
        rect: op_rect,
        kind: DatabaseAuthoringHitKind::FilterDraftCycleOp,
        scrolls_x: false,
    });
    py += 32.0;

    // Optional Select/Multi-select option chips row.
    if is_select && needs_arg {
        let opts = col.map(|c| c.select_options()).unwrap_or_default();
        if !opts.is_empty() {
            let selected: Vec<&str> = draft
                .value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let mut cx = panel_rect.x + 10.0;
            let max_x = panel_rect.right() - 10.0;
            for opt in &opts {
                let active = selected.iter().any(|s| *s == opt.id || *s == opt.value);
                let (bg, ink) = resolve_tag_color(&opt.color, ctx.theme);
                let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
                let (_, layout) = ctx.truncate_text(&opt.value, style, 90.0, 22.0);
                let w = (layout.content_width().ceil() + 14.0).clamp(38.0, 96.0);
                if cx + w > max_x {
                    break;
                }
                let chip_rect = FlowRect::new(cx, py, w, 22.0);
                prims.push(DatabasePrim::Quad {
                    rect: chip_rect,
                    fill: Some(bg),
                    border: Some(if active {
                        ctx.palette.brand
                    } else {
                        ctx.palette.border
                    }),
                    radius: 4.0,
                    dashed: false,
                });
                prims.push(DatabasePrim::Text {
                    x: chip_rect.x + 7.0,
                    y: chip_rect.y,
                    layout,
                    clip: Some(FlowRect::new(
                        chip_rect.x + 4.0,
                        chip_rect.y,
                        (chip_rect.w - 8.0).max(1.0),
                        chip_rect.h,
                    )),
                });
                hits.push(DatabaseAuthoringHit {
                    rect: chip_rect,
                    kind: DatabaseAuthoringHitKind::FilterDraftToggleOption {
                        option_id: opt.id.clone(),
                    },
                    scrolls_x: false,
                });
                cx += w + 5.0;
            }
            py += 28.0;
        }
    }

    // Row 2: [Value input (when operator takes arg)] [Apply]
    let apply_w = 64.0;
    let mut input_rect_out = None;
    if needs_arg {
        let val_w = (panel_rect.w - 20.0 - apply_w - 6.0).max(80.0);
        let val_rect = FlowRect::new(panel_rect.x + 10.0, py, val_w, 26.0);
        prims.push(DatabasePrim::Quad {
            rect: val_rect,
            fill: Some(ctx.palette.background_secondary),
            border: Some(ctx.palette.brand),
            radius: 4.0,
            dashed: false,
        });
        if draft.value.is_empty() {
            let placeholder = if col_type == "date" {
                Key::EditorDatabaseFilterDatePlaceholder
            } else if is_select {
                Key::EditorDatabaseFilterOptionPlaceholder
            } else {
                Key::EditorDatabaseFilterValuePlaceholder
            };
            prims.push(ctx.single_line_clipped(
                placeholder.t(ctx.locale),
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    400.0,
                    ctx.palette.placeholder,
                ),
                val_rect.x + 7.0,
                val_rect.y,
                val_rect.w - 14.0,
                val_rect.h,
                InlineAlign::Left,
            ));
        }
        input_rect_out = Some(val_rect);
    }

    let apply_rect = FlowRect::new(panel_rect.right() - 10.0 - apply_w, py, apply_w, 26.0);
    prims.push(DatabasePrim::Quad {
        rect: apply_rect,
        fill: Some(ctx.palette.brand),
        border: None,
        radius: 4.0,
        dashed: false,
    });
    prims.push(ctx.single_line_clipped(
        Key::EditorCommonApply.t(ctx.locale),
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            600.0,
            ctx.palette.background,
        ),
        apply_rect.x,
        apply_rect.y,
        apply_rect.w,
        apply_rect.h,
        InlineAlign::Center,
    ));
    hits.push(DatabaseAuthoringHit {
        rect: apply_rect,
        kind: DatabaseAuthoringHitKind::FilterDraftApply,
        scrolls_x: false,
    });
    py += 32.0;

    // Existing filter rows inside panel.
    let existing = parse_filter_chips(
        view.filter.as_ref(),
        &ctx.data.columns,
        ctx.offset_at_ms,
        ctx.locale,
    );
    let _ = col_id;
    for chip in existing.iter().take(5) {
        let row_rect = FlowRect::new(panel_rect.x + 10.0, py, panel_rect.w - 20.0, 22.0);
        prims.push(ctx.single_line_clipped(
            &format!("• {}", chip.label),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                ctx.palette.text_primary,
            ),
            row_rect.x,
            row_rect.y,
            row_rect.w - 24.0,
            row_rect.h,
            InlineAlign::Left,
        ));
        let rm_rect = FlowRect::new(row_rect.right() - 20.0, row_rect.y, 20.0, 22.0);
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                rm_rect.x + (rm_rect.w - 14.0) * 0.5,
                rm_rect.y + (rm_rect.h - 14.0) * 0.5,
                14.0,
                14.0,
            ),
            icon: IconPaint::from_def(&ui_tokens::icons::CLOSE),
            color: ctx.palette.text_secondary,
        });
        hits.push(DatabaseAuthoringHit {
            rect: rm_rect,
            kind: DatabaseAuthoringHitKind::ToolbarRemoveFilter {
                index: chip.condition_index,
            },
            scrolls_x: false,
        });
        py += 24.0;
    }

    input_rect_out
}

pub fn panel_row_count(cols: usize, panel: ActiveToolbarPanel) -> usize {
    match panel {
        ActiveToolbarPanel::NewView => 3,
        ActiveToolbarPanel::NewProperty => COLUMN_TYPES.len() - 1,
        ActiveToolbarPanel::GroupBy | ActiveToolbarPanel::CalendarStart => cols + 1,
        ActiveToolbarPanel::CalendarEnd => cols + 2,
        _ => cols,
    }
}

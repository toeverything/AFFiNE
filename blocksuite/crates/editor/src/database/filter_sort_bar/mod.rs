//! Top view control bar (`Filter` / `Sort` / `Group by`) and screen-space overlay rule popovers
//! for `affine:database`, persisting rules losslessly to `DataView` JSON (`0.27.5` wire format).

mod json_ops;
mod panels;

use std::rc::Rc;

use blocksuite_playground_doc::read::DatabaseView;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineLayout, InlineStyle},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    COLUMN_TYPES, DatabaseViewAction, InlineAxis,
    authoring::{ActiveToolbarPanel, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    cell_editor::parse_date_input_ms,
    format_database_date,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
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
use panels::{column_name_for, toolbar_buttons, toolbar_icon};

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

/// Render right-aligned borderless `Filter` / `Sort` / `Group by` triggers on the same horizontal
/// toolbar row as the desktop view-switcher tabs (`databaseToolbarRowStyles`).
///
/// Returns `(total_width_used, active_panel_trigger_anchor)`.
pub(super) fn render_inline_toolbar_triggers(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    row_y: f32,
    row_h: f32,
    strip_right: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> (f32, Option<FlowRect>) {
    if ctx.mobile_readonly {
        return (0.0, None);
    }
    let filter_chips =
        parse_filter_chips(view.filter.as_ref(), &ctx.data.columns, ctx.offset_at_ms);
    let sort_rules = parse_sort_rules(view.sort.as_ref());
    let active_panel = ctx.ui_state.authoring.toolbar_panel;
    let axis = InlineAxis::new(ctx.direction, ctx.width);
    let btn_h = 26.0_f32.min(row_h);
    let btn_y = row_y + (row_h - btn_h) * 0.5;
    let gap = 4.0_f32;

    let buttons = toolbar_buttons(ctx, view, filter_chips.len(), sort_rules.len());
    let mut measured = Vec::with_capacity(buttons.len());
    let mut total_w = 0.0_f32;
    for (idx, (panel_kind, label, is_active_rule, hit_kind)) in buttons.into_iter().enumerate() {
        let is_open = active_panel == Some(panel_kind);
        let ink = if is_open || is_active_rule {
            ctx.palette.brand
        } else {
            ctx.palette.text_secondary
        };
        let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, ink);
        let (_, layout) = ctx.truncate_text(&label, style, 150.0, btn_h);
        let tool = ToolFace::new(toolbar_icon(panel_kind), is_active_rule, layout);
        let btn_w = tool.width();
        if idx > 0 {
            total_w += gap;
        }
        total_w += btn_w;
        measured.push((is_open, is_active_rule, hit_kind, tool, btn_w, ink));
    }

    let mut cursor = (strip_right - total_w).max(8.0);
    let mut panel_anchor = None;
    for (is_open, is_active_rule, hit_kind, tool, btn_w, ink) in measured {
        let rect = axis.map_rect(FlowRect::new(cursor, btn_y, btn_w, btn_h));
        let fill = if is_open {
            Some(ctx.palette.brand.opacity(0.14))
        } else if is_active_rule {
            Some(ctx.palette.brand.opacity(0.08))
        } else {
            None
        };
        if fill.is_some() {
            prims.push(DatabasePrim::Quad {
                rect,
                fill,
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        tool.paint(rect, ink, prims);
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: hit_kind,
            scrolls_x: false,
        });
        if is_open {
            panel_anchor = Some(rect);
        }
        cursor += btn_w + gap;
    }

    (total_w, panel_anchor)
}

const TOOL_ICON: f32 = 16.0;
const TOOL_ICON_GAP: f32 = 4.0;
/// `0.27.5` data-view tool buttons are a 16 px icon in 6 px padding.
const TOOL_ICON_BUTTON: f32 = TOOL_ICON + 12.0;

/// What a toolbar button shows: a tool with a `ui-tokens` icon shows only that icon, as the
/// `0.27.5` data-view tools do, and adds its label while it carries a state (`Search: <query>`);
/// a tool without an icon shows its label.
struct ToolFace {
    icon: Option<&'static ui_tokens::icons::IconDef>,
    label: Option<Rc<InlineLayout>>,
}

impl ToolFace {
    fn new(
        icon: Option<&'static ui_tokens::icons::IconDef>,
        stateful: bool,
        layout: Rc<InlineLayout>,
    ) -> Self {
        let label = (icon.is_none() || stateful).then_some(layout);
        Self { icon, label }
    }

    fn width(&self) -> f32 {
        let icon_w = if self.icon.is_some() {
            TOOL_ICON + TOOL_ICON_GAP
        } else {
            0.0
        };
        match &self.label {
            Some(label) => {
                (label.content_width().ceil() + 14.0 + icon_w).clamp(44.0, 160.0 + icon_w)
            }
            None => TOOL_ICON_BUTTON,
        }
    }

    fn paint(self, rect: FlowRect, ink: ui::Hsla, prims: &mut Vec<DatabasePrim>) {
        let icon_x = if self.label.is_some() {
            rect.x + 7.0
        } else {
            rect.x + (rect.w - TOOL_ICON) * 0.5
        };
        let mut text_x = rect.x + 7.0;
        if let Some(def) = self.icon {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(
                    icon_x,
                    rect.y + (rect.h - TOOL_ICON) * 0.5,
                    TOOL_ICON,
                    TOOL_ICON,
                ),
                icon: IconPaint::from_def(def),
                color: ink,
            });
            text_x += TOOL_ICON + TOOL_ICON_GAP;
        }
        if let Some(layout) = self.label {
            prims.push(DatabasePrim::Text {
                x: text_x,
                y: rect.y,
                layout,
                clip: Some(FlowRect::new(
                    rect.x + 3.0,
                    rect.y,
                    (rect.w - 6.0).max(1.0),
                    rect.h,
                )),
            });
        }
    }
}

/// Render active Filter / Sort rule chips below the toolbar row when at least one rule exists.
/// Returns `start_y` unchanged when there are no active rules.
pub(super) fn render_active_rule_chips(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    start_y: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> f32 {
    if ctx.mobile_readonly {
        return start_y;
    }
    let filter_chips =
        parse_filter_chips(view.filter.as_ref(), &ctx.data.columns, ctx.offset_at_ms);
    let sort_rules = parse_sort_rules(view.sort.as_ref());
    if filter_chips.is_empty() && sort_rules.is_empty() {
        return start_y;
    }
    let strip_left = 8.0_f32;
    let strip_right = (ctx.width - 8.0).max(strip_left + 1.0);
    let axis = InlineAxis::new(ctx.direction, ctx.width);
    let btn_h = 24.0_f32;
    let gap = 6.0_f32;
    let mut cursor = strip_left;
    let mut y = start_y;
    let chip_bg = ctx
        .theme
        .css_var("--affine-hover-color-filled")
        .unwrap_or(ctx.palette.hover);
    let chip_border = ctx.palette.border.opacity(0.65);

    for chip in &filter_chips {
        let style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        );
        let (_, layout) = ctx.truncate_text(&chip.label, style, 166.0, btn_h);
        let chip_w = (layout.content_width().ceil() + 34.0).clamp(68.0, 200.0);
        if cursor + chip_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, chip_w, btn_h));
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(chip_bg),
            border: Some(chip_border),
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: rect.x + 8.0,
            y: rect.y,
            layout,
            clip: Some(FlowRect::new(
                rect.x + 4.0,
                rect.y,
                (rect.w - 26.0).max(1.0),
                btn_h,
            )),
        });
        let rm_rect = FlowRect::new(rect.right() - 20.0, rect.y + 2.0, 18.0, 20.0);
        prims.push(ctx.single_line_clipped(
            "×",
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                600.0,
                ctx.palette.text_secondary,
            ),
            rm_rect.x,
            rm_rect.y,
            rm_rect.w,
            rm_rect.h,
            InlineAlign::Center,
        ));
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::ToolbarRemoveFilter {
                index: chip.condition_index,
            },
            scrolls_x: false,
        });
        cursor += chip_w + gap;
    }

    for (idx, rule) in sort_rules.iter().enumerate() {
        let col_name = column_name_for(&ctx.data.columns, &rule.column_id);
        let arrow = if rule.desc { "↓" } else { "↑" };
        let label = format!("{col_name} {arrow}");
        let style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        );
        let (_, layout) = ctx.truncate_text(&label, style, 140.0, btn_h);
        let chip_w = (layout.content_width().ceil() + 34.0).clamp(72.0, 180.0);
        if cursor + chip_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, chip_w, btn_h));
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(chip_bg),
            border: Some(chip_border),
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: rect.x + 8.0,
            y: rect.y,
            layout,
            clip: Some(FlowRect::new(
                rect.x + 4.0,
                rect.y,
                (rect.w - 26.0).max(1.0),
                btn_h,
            )),
        });
        let rm_rect = FlowRect::new(rect.right() - 20.0, rect.y + 2.0, 18.0, 20.0);
        prims.push(ctx.single_line_clipped(
            "×",
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                600.0,
                ctx.palette.text_secondary,
            ),
            rm_rect.x,
            rm_rect.y,
            rm_rect.w,
            rm_rect.h,
            InlineAlign::Center,
        ));
        authoring_hits.push(DatabaseAuthoringHit {
            rect: FlowRect::new(rect.x, rect.y, (rect.w - 22.0).max(1.0), rect.h),
            kind: DatabaseAuthoringHitKind::ToolbarToggleSortDir { index: idx },
            scrolls_x: false,
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect: rm_rect,
            kind: DatabaseAuthoringHitKind::ToolbarRemoveSort { index: idx },
            scrolls_x: false,
        });
        cursor += chip_w + gap;
    }

    y + btn_h + 6.0
}

/// Render the touch/narrow-viewport view control bar (`Filter`, `Sort`, `Group by` + active chips)
/// on its own wrapping row below the horizontally scrollable view-switcher tab strip.
///
/// Returns `(next_y, active_panel_trigger_anchor)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_view_toolbar(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    start_y: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> (f32, Option<FlowRect>) {
    if ctx.mobile_readonly {
        return (start_y, None);
    }

    let filter_chips =
        parse_filter_chips(view.filter.as_ref(), &ctx.data.columns, ctx.offset_at_ms);
    let sort_rules = parse_sort_rules(view.sort.as_ref());
    let active_panel = ctx.ui_state.authoring.toolbar_panel;

    let strip_left = 8.0_f32;
    let strip_right = (ctx.width - 8.0).max(strip_left + 1.0);
    let axis = InlineAxis::new(ctx.direction, ctx.width);
    let btn_h = 26.0_f32;
    let gap = 4.0_f32;
    let mut cursor = strip_left;
    let mut y = start_y;
    let mut panel_anchor = None;

    let buttons = toolbar_buttons(ctx, view, filter_chips.len(), sort_rules.len());
    for (panel_kind, label, is_active_rule, hit_kind) in buttons {
        let is_open = active_panel == Some(panel_kind);
        let ink = if is_open || is_active_rule {
            ctx.palette.brand
        } else {
            ctx.palette.text_secondary
        };
        let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
        let (_, layout) = ctx.truncate_text(&label, style, 150.0, btn_h);
        let tool = ToolFace::new(toolbar_icon(panel_kind), is_active_rule, layout);
        let btn_w = tool.width();
        if cursor + btn_w > strip_right && cursor > strip_left {
            cursor = strip_left;
            y += btn_h + 4.0;
        }
        let rect = axis.map_rect(FlowRect::new(cursor, y, btn_w, btn_h));
        let fill = if is_open {
            Some(ctx.palette.brand.opacity(0.14))
        } else if is_active_rule {
            Some(ctx.palette.brand.opacity(0.08))
        } else {
            None
        };
        if fill.is_some() {
            prims.push(DatabasePrim::Quad {
                rect,
                fill,
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        tool.paint(rect, ink, prims);
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: hit_kind,
            scrolls_x: false,
        });
        if is_open {
            panel_anchor = Some(rect);
        }
        cursor += btn_w + gap;
    }

    let next_y = render_active_rule_chips(ctx, view, y + btn_h + 6.0, prims, authoring_hits);
    (next_y, panel_anchor)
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
            let existing =
                parse_filter_chips(view.filter.as_ref(), &ctx.data.columns, ctx.offset_at_ms);
            let rows_h = existing.len().min(5) as f32 * 24.0;
            (310.0, 96.0 + extra_chips_h + rows_h)
        }
        _ => (
            248.0,
            (36.0 + 28.0 * panel_row_count(ctx.data.columns.len(), panel) as f32).min(360.0),
        ),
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
    let col_name = col.map_or("Title", |c| c.name.as_str());
    let col_type = col.map_or("title", |c| c.column_type.as_str());
    let op_func = normalize_operator_for_column_type(col_type, &draft.function, &draft.value);
    let op_label = filter_op_label(&op_func);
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
    prims.push(ctx.single_line_clipped(
        "Add filter rule",
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            600.0,
            ctx.palette.text_secondary,
        ),
        panel_rect.x + 10.0,
        py,
        panel_rect.w - 20.0,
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
    prims.push(ctx.single_line_clipped(
        col_name,
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            500.0,
            ctx.palette.text_primary,
        ),
        col_rect.x + 8.0,
        col_rect.y,
        col_rect.w - 24.0,
        col_rect.h,
        InlineAlign::Left,
    ));
    prims.push(DatabasePrim::Chevron {
        rect: FlowRect::new(col_rect.right() - 16.0, col_rect.y + 7.0, 12.0, 12.0),
        collapsed: false,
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
    prims.push(DatabasePrim::Chevron {
        rect: FlowRect::new(op_rect.right() - 16.0, op_rect.y + 7.0, 12.0, 12.0),
        collapsed: false,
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
                "YYYY-MM-DD..."
            } else if is_select {
                "Pick option..."
            } else {
                "Enter value..."
            };
            prims.push(ctx.single_line_clipped(
                placeholder,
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
        "Apply",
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
    let existing = parse_filter_chips(view.filter.as_ref(), &ctx.data.columns, ctx.offset_at_ms);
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
        prims.push(ctx.single_line_clipped(
            "×",
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                600.0,
                ctx.palette.text_secondary,
            ),
            rm_rect.x,
            rm_rect.y,
            rm_rect.w,
            rm_rect.h,
            InlineAlign::Center,
        ));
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
        ActiveToolbarPanel::GroupBy => cols + 1,
        _ => cols,
    }
}

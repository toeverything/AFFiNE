//! Table view parts around the cell grid: group headers, the row selection bar and checkbox
//! targets, and the focused cell outline.

use blocksuite_playground_doc::read::DatabaseViewMode;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseGroupBucket, DatabaseHitKind,
    DatabaseHitTarget, DatabaseViewAction, ROW_SELECT_GUTTER_W,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
    table_selection::{selectable_row_ids, table_row_slots},
};

pub(super) const GROUP_HEADER_HEIGHT: f32 = 30.0;
const SELECTION_BAR_H: f32 = 32.0;

/// Paint the collapsible header of one group (`table/pc/group.ts`) at `y` and return its height.
pub(super) fn render_group_header(
    ctx: &DbRenderCtx<'_>,
    bucket: &DatabaseGroupBucket,
    start_x: f32,
    y: f32,
    total_w: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
) -> f32 {
    let collapsed = ctx.ui_state.collapsed_groups.contains(&bucket.key);
    let group_rect = FlowRect::new(start_x, y, total_w, GROUP_HEADER_HEIGHT);
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(group_rect.x, group_rect.bottom() - 1.0, group_rect.w, 1.0),
        ctx.inside_border(),
    ));
    let rtl = ctx.direction.is_rtl();
    let chev_x = if rtl {
        group_rect.right() - 22.0
    } else {
        group_rect.x + 8.0
    };
    prims.push(DatabasePrim::Chevron {
        rect: FlowRect::new(chev_x, group_rect.y + 8.0, 14.0, 14.0),
        collapsed,
        color: ctx.palette.icon,
    });
    let pill_label = format!("{} ({})", bucket.label, bucket.rows.len());
    let (pill_bg, pill_ink) = bucket
        .color
        .as_deref()
        .map_or((ctx.palette.hover, ctx.palette.text_primary), |c| {
            resolve_tag_color(c, ctx.theme)
        });
    let label_w = (group_rect.w - 36.0).max(1.0);
    let pill_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, pill_ink);
    let (_, pill_layout) =
        ctx.truncate_text(&pill_label, pill_style, (label_w - 12.0).max(1.0), 20.0);
    let pill_w = (pill_layout.content_width().ceil() + 12.0).min(label_w);
    let pill_x = if rtl {
        group_rect.right() - 28.0 - pill_w
    } else {
        group_rect.x + 28.0
    };
    prims.push(DatabasePrim::Quad {
        rect: FlowRect::new(pill_x, group_rect.y + 5.0, pill_w, 20.0),
        fill: Some(pill_bg),
        border: None,
        radius: 4.0,
        dashed: false,
    });
    prims.push(DatabasePrim::Text {
        x: pill_x + 6.0,
        y: group_rect.y + 5.0,
        layout: pill_layout,
        clip: Some(FlowRect::new(
            pill_x + 4.0,
            group_rect.y + 5.0,
            (pill_w - 8.0).max(1.0),
            20.0,
        )),
    });
    hits.push(DatabaseHitTarget {
        rect: group_rect,
        kind: DatabaseHitKind::ToggleGroup {
            group_key: bucket.key.clone(),
        },
        scrolls_x: true,
    });
    GROUP_HEADER_HEIGHT
}

/// The checkbox target of a Table row (or of the header, for select-all) in the gutter left of
/// `start_x`. It never scrolls with the cells.
fn gutter_rect(start_x: f32, y: f32, h: f32) -> FlowRect {
    FlowRect::new(start_x - ROW_SELECT_GUTTER_W, y, ROW_SELECT_GUTTER_W, h)
}

/// Highlight a checked row and add the checkbox target of `row_id`.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_row_select(
    ctx: &DbRenderCtx<'_>,
    row_id: &str,
    start_x: f32,
    y: f32,
    row_w: f32,
    row_h: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if ctx.mobile_readonly {
        return;
    }
    if ctx.ui_state.selected_rows.contains(row_id) {
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(start_x, y, row_w, row_h),
            fill: Some(ctx.palette.brand.opacity(0.06)),
            border: None,
            radius: 0.0,
            dashed: false,
        });
    }
    authoring_hits.push(DatabaseAuthoringHit {
        rect: gutter_rect(start_x, y, row_h),
        kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::ToggleRowSelected {
            row_id: row_id.to_string(),
        }),
        scrolls_x: false,
    });
}

/// The rows that select-all and the selection bar of the Table in `ctx` act on (see
/// [`table_row_slots`]). A Kanban or Calendar view has none.
pub(super) fn selectable_rows(ctx: &DbRenderCtx<'_>) -> Vec<String> {
    if matches!(
        ctx.view.mode,
        DatabaseViewMode::Kanban | DatabaseViewMode::Calendar
    ) {
        return Vec::new();
    }
    let slots = table_row_slots(
        ctx.view,
        ctx.data,
        ctx.rows,
        &ctx.ui_state.collapsed_groups,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
    );
    selectable_row_ids(&slots)
}

/// Add the select-all checkbox target of the header row at `y`.
pub(super) fn push_header_select(
    ctx: &DbRenderCtx<'_>,
    start_x: f32,
    y: f32,
    h: f32,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) {
    if ctx.mobile_readonly || ctx.selectable_rows.is_empty() {
        return;
    }
    authoring_hits.push(DatabaseAuthoringHit {
        rect: gutter_rect(start_x, y, h),
        kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::ToggleAllRowsSelected {
            row_ids: ctx.selectable_rows.to_vec(),
        }),
        scrolls_x: false,
    });
}

/// Paint the bar that counts the checked rows and offers `Delete` and `Clear` at `y`. Returns
/// its height, or `0` when no row is checked.
pub(super) fn render_selection_bar(
    ctx: &DbRenderCtx<'_>,
    start_x: f32,
    y: f32,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> f32 {
    let selected: Vec<String> = ctx
        .selectable_rows
        .iter()
        .filter(|id| ctx.ui_state.selected_rows.contains(*id))
        .cloned()
        .collect();
    if ctx.mobile_readonly || selected.is_empty() {
        return 0.0;
    }
    let count = selected.len();
    let bar_h = SELECTION_BAR_H - 6.0;
    let label = format!("{count} selected");
    let style = |ink| InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, ink);
    let label_prim = ctx.single_line_clipped(
        &label,
        style(ctx.palette.text_primary),
        start_x + 10.0,
        y,
        110.0,
        bar_h,
        InlineAlign::Left,
    );
    let mut x = start_x + 120.0;
    let mut buttons = Vec::new();
    for (text, ink, action) in [
        (
            "Delete",
            ctx.theme
                .css_var("--affine-v2-status-error")
                .unwrap_or(ctx.palette.brand),
            DatabaseViewAction::DeleteSelectedRows { row_ids: selected },
        ),
        (
            "Clear",
            ctx.palette.text_secondary,
            DatabaseViewAction::ClearRowSelection,
        ),
    ] {
        let rect = FlowRect::new(x, y + 1.0, 60.0, bar_h - 2.0);
        buttons.push(ctx.single_line_clipped(
            text,
            style(ink),
            rect.x,
            y,
            rect.w,
            bar_h,
            InlineAlign::Center,
        ));
        authoring_hits.push(DatabaseAuthoringHit {
            rect,
            kind: DatabaseAuthoringHitKind::View(action),
            scrolls_x: false,
        });
        x += 64.0;
    }
    prims.push(DatabasePrim::Quad {
        rect: FlowRect::new(start_x, y, x - start_x + 4.0, bar_h),
        fill: Some(ctx.palette.brand.opacity(0.08)),
        border: Some(ctx.palette.brand.opacity(0.3)),
        radius: 6.0,
        dashed: false,
    });
    prims.push(label_prim);
    prims.extend(buttons);
    SELECTION_BAR_H
}

/// Outline the focused cell `(row_id, column_id)` when no inline editor is open on it.
pub(super) fn push_focus_outline(
    ctx: &DbRenderCtx<'_>,
    (row_id, column_id): (&str, &str),
    group_key: Option<&str>,
    focus_slot: bool,
    cell_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
) {
    let focused = focus_slot
        && ctx
            .ui_state
            .focused_cell
            .as_ref()
            .is_some_and(|(r, c)| r == row_id && c == column_id);
    let selected = ctx.ui_state.cell_range.as_ref().is_some_and(|range| {
        range.columns.contains(column_id) && range.contains_row(group_key, row_id)
    });
    if (focused || selected) && ctx.ui_state.authoring.active_cell.is_none() && !ctx.mobile_readonly
    {
        prims.push(DatabasePrim::Quad {
            rect: cell_rect,
            fill: selected.then(|| ctx.palette.brand.opacity(0.16)),
            border: focused.then_some(ctx.palette.brand),
            radius: 0.0,
            dashed: false,
        });
    }
}

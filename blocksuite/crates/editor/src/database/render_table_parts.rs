//! Table view parts around the cell grid: group headers, the row selection bar and checkbox
//! targets, and the focused cell outline.

use std::sync::Arc;

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseRow, DatabaseViewMode};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    clipboard::sanitize::sanitize_url,
    i18n::{self, Key},
    overlays::database_link_url,
    rich_text::LaidOutRichParagraph,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseGroupBucket, DatabaseHitKind,
    DatabaseHitTarget, DatabasePopoverAnchor, DatabaseViewAction, ROW_SELECT_GUTTER_W,
    cell_editor::{is_editable_column_type, rich_cell_prim},
    column_ops::{ResolvedTableCol, SelectColumnStyleCache, render_table_select_pills},
    format_database_created_time, format_database_date, format_database_progress,
    format_number_cell, isolate_ltr,
    render::{DatabasePrim, DbRenderCtx},
    row_ops,
    table_selection::{selectable_row_ids, table_row_slots},
};

pub(super) const GROUP_HEADER_HEIGHT: f32 = 30.0;
const SELECTION_BAR_H: f32 = 32.0;

/// Paint the collapsible header of one group (`table/pc/group.ts` + `core/group-by/group-title.ts`)
/// at `y` and return its height.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_group_header(
    ctx: &DbRenderCtx<'_>,
    bucket: &DatabaseGroupBucket,
    group_column_id: &str,
    group_column_type: &str,
    group_column_name: &str,
    start_x: f32,
    y: f32,
    total_w: f32,
    prims: &mut Vec<DatabasePrim>,
    sticky_prim_ranges: &mut Vec<std::ops::Range<usize>>,
    hits: &mut Vec<DatabaseHitTarget>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
) -> f32 {
    let collapsed = ctx.ui_state.collapsed_groups.contains(&bucket.key);
    let is_touch = ctx.form_factor.is_touch_form_factor();
    let visible_w = (ctx.width - start_x - 8.0).min(total_w).max(1.0);
    let max_scroll_x = (start_x + total_w - ctx.width).max(0.0).ceil();
    let header_x = if is_touch && ctx.direction.is_rtl() && max_scroll_x > 0.0 {
        start_x + max_scroll_x
    } else {
        start_x
    };
    let header_rect = FlowRect::new(header_x, y, visible_w, GROUP_HEADER_HEIGHT);
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(start_x, y + GROUP_HEADER_HEIGHT - 1.0, total_w, 1.0),
        ctx.inside_border(),
    ));
    let sticky_start = prims.len();
    let layout = super::group_title::render_group_title(
        ctx,
        &super::group_title::GroupTitleSpec {
            bucket,
            group_column_id,
            group_column_type,
            group_column_name,
            rect: header_rect,
            collapsible: Some(collapsed),
            pad_x: 8.0,
            value_h: 20.0,
            value_font_px: TYPOGRAPHY.font_xs_px,
            ops_reserved_w: if ctx.mobile_readonly { 0.0 } else { 60.0 },
            paint_inline_ops: is_touch,
        },
        prims,
        authoring_hits,
    );
    if !is_touch && prims.len() > sticky_start {
        sticky_prim_ranges.push(sticky_start..prims.len());
    }
    if !ctx.mobile_readonly
        && ctx
            .ui_state
            .authoring
            .lane_menu
            .as_ref()
            .is_some_and(|m| m.column_id == group_column_id && m.bucket_key == bucket.key)
    {
        *popover_anchor = Some(DatabasePopoverAnchor {
            rect: layout.menu_rect,
            scrolls_x: is_touch,
        });
    }
    hits.push(DatabaseHitTarget {
        rect: header_rect,
        kind: DatabaseHitKind::ToggleGroup {
            group_key: bucket.key.clone(),
        },
        scrolls_x: is_touch,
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
    gutter_x: f32,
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
        rect: gutter_rect(gutter_x, y, row_h),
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
    let label = i18n::editor_database_table_selected_count(ctx.locale, &count);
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
            Key::EditorCommonDelete.t(ctx.locale),
            ctx.theme
                .css_var("--affine-v2-status-error")
                .unwrap_or(ctx.palette.brand),
            DatabaseViewAction::DeleteSelectedRows { row_ids: selected },
        ),
        (
            Key::EditorCommonClear.t(ctx.locale),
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

/// Outline the focused cell `(row_id, column_id)` when no inline editor is open on it, with a
/// dashed border while a fill drag runs. Returns whether the cell is the focused one.
pub(super) fn push_focus_outline(
    ctx: &DbRenderCtx<'_>,
    (row_id, column_id): (&str, &str),
    group_key: Option<&str>,
    focus_slot: bool,
    cell_rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
) -> bool {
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
            dashed: focused && ctx.ui_state.cell_range.as_ref().is_some_and(|r| r.filling),
        });
    }
    focused
}

/// Paint one non-editing Table cell value (using zero-allocation `DatabaseData::cell` lookup)
/// and record its interactive hit targets.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_table_cell_value<'a>(
    ctx: &DbRenderCtx<'a>,
    col: &ResolvedTableCol<'a>,
    select_cache: Option<&mut SelectColumnStyleCache<'a>>,
    row: &DatabaseRow,
    rich_layout: Option<&Arc<LaidOutRichParagraph>>,
    cell_rect: FlowRect,
    inner_x: f32,
    inner_w: f32,
    min_row_h: f32,
    align: InlineAlign,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
) -> bool {
    let cell_val = ctx.data.cell(&row.row_id, &col.id);

    match col.col_type.as_str() {
        "title" => {
            if !ctx.form_factor.is_touch_form_factor() {
                row_ops::maybe_set_row_menu_anchor(
                    ctx,
                    &row.row_id,
                    false,
                    cell_rect,
                    popover_anchor,
                );
            }
            if let Some(laid) = rich_layout {
                prims.push(rich_cell_prim(
                    laid.clone(),
                    inner_x,
                    inner_w,
                    cell_rect,
                    min_row_h,
                ));
            }
        }
        "select" | "multi-select" => {
            if let Some(cache) = select_cache {
                render_table_select_pills(ctx, cache, cell_val, cell_rect, inner_x, inner_w, prims);
            } else {
                let mut fallback = SelectColumnStyleCache::new(col.schema, ctx.theme);
                render_table_select_pills(
                    ctx,
                    &mut fallback,
                    cell_val,
                    cell_rect,
                    inner_x,
                    inner_w,
                    prims,
                );
            }
        }
        "checkbox" => {
            let checked = cell_val
                .and_then(DatabaseCellValue::as_bool)
                .unwrap_or(false);
            let box_x = if ctx.direction.is_rtl() {
                cell_rect.right() - 26.0
            } else {
                inner_x
            };
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(box_x, cell_rect.y + 8.0, 18.0, 18.0),
                icon: IconPaint::from_def(if checked {
                    &ui_tokens::icons::CHECKBOX_CHECKED_SOLID
                } else {
                    &ui_tokens::icons::CHECKBOX_UNCHECKED
                }),
                color: if checked {
                    ctx.palette.brand
                } else {
                    ctx.palette.icon
                },
            });
            let kind = if ctx.mobile_readonly {
                DatabaseHitKind::CellReadOnly
            } else {
                DatabaseHitKind::ToggleCheckbox {
                    row_id: row.row_id.clone(),
                    column_id: col.id.clone(),
                    current: checked,
                }
            };
            hits.push(DatabaseHitTarget {
                rect: cell_rect,
                kind,
                scrolls_x: true,
            });
        }
        "progress" => {
            let raw = ctx
                .ui_state
                .authoring
                .progress_preview
                .as_ref()
                .filter(|p| p.row_id == row.row_id && p.column_id == col.id)
                .map_or_else(
                    || cell_val.and_then(DatabaseCellValue::as_f64).unwrap_or(0.0),
                    |p| p.value as f64,
                );
            let (ratio, is_complete, label) = format_database_progress(raw);
            let bar_w = (inner_w - 42.0).max(24.0);
            let bar_y = cell_rect.y + 13.0;
            ctx.push_progress_bar(prims, inner_x, bar_y, bar_w, ratio, is_complete);
            prims.push(ctx.single_line_clipped(
                &label,
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    ctx.palette.text_secondary,
                ),
                inner_x + bar_w + 6.0,
                cell_rect.y,
                36.0,
                min_row_h,
                InlineAlign::Right,
            ));
            if !ctx.mobile_readonly {
                authoring_hits.push(DatabaseAuthoringHit {
                    rect: FlowRect::new(inner_x, cell_rect.y + 4.0, bar_w, min_row_h - 8.0),
                    kind: DatabaseAuthoringHitKind::SetProgress {
                        row_id: row.row_id.clone(),
                        column_id: col.id.clone(),
                    },
                    scrolls_x: true,
                });
            }
        }
        "number" | "date" | "created-time" | "link" => {
            let mut push_text = |text: &str, size: f32, color, a: InlineAlign| {
                let style = InlineStyle::new(FONT_SANS, size, 400.0, color);
                prims.push(ctx.single_line_clipped(
                    text,
                    style,
                    inner_x,
                    cell_rect.y,
                    inner_w,
                    min_row_h,
                    a,
                ));
            };
            match col.col_type.as_str() {
                "number" => {
                    if let Some(val) = cell_val.and_then(DatabaseCellValue::as_f64) {
                        let formatted = format_number_cell(
                            val,
                            col.schema.map_or(&serde_json::Value::Null, |c| &c.data),
                        );
                        push_text(
                            &formatted,
                            TYPOGRAPHY.font_sm_px,
                            ctx.palette.text_primary,
                            InlineAlign::Right,
                        );
                    }
                }
                "date" => {
                    if let Some(ts) = cell_val.and_then(DatabaseCellValue::as_i64) {
                        let formatted = format_database_date(ts, (ctx.offset_at_ms)(ts));
                        push_text(
                            &formatted,
                            TYPOGRAPHY.font_sm_px,
                            ctx.palette.text_primary,
                            align,
                        );
                    }
                }
                "created-time" => {
                    if let Some(ts) = row.created_at.filter(|&ts| ts != 0) {
                        let formatted = format_database_created_time(ts, (ctx.offset_at_ms)(ts));
                        push_text(
                            &formatted,
                            TYPOGRAPHY.font_xs_px + 1.0,
                            ctx.palette.text_secondary,
                            align,
                        );
                    }
                }
                "link" => {
                    // `LinkCell.renderLink`: a valid URL is a link, any other text plain text.
                    // Only a URL that the host may open (`sanitize_url`) gets a click target.
                    if let Some(text) = cell_val.and_then(DatabaseCellValue::as_str)
                        && !text.is_empty()
                    {
                        if let Some(url) = database_link_url(text) {
                            let formatted = isolate_ltr(text);
                            push_text(&formatted, TYPOGRAPHY.font_sm_px, ctx.palette.link, align);
                            if let Some(url) = sanitize_url(&url) {
                                authoring_hits.push(DatabaseAuthoringHit {
                                    rect: cell_rect,
                                    kind: DatabaseAuthoringHitKind::OpenLinkUrl { url },
                                    scrolls_x: true,
                                });
                            }
                        } else {
                            push_text(text, TYPOGRAPHY.font_sm_px, ctx.palette.text_primary, align);
                        }
                    }
                }
                _ => {}
            }
        }
        _ => {
            if let Some(laid) = rich_layout {
                prims.push(rich_cell_prim(
                    laid.clone(),
                    inner_x,
                    inner_w,
                    cell_rect,
                    min_row_h,
                ));
            } else {
                let text = match cell_val {
                    Some(DatabaseCellValue::RichText(rt)) => rt.plain.clone(),
                    Some(DatabaseCellValue::Text(s)) => s.clone(),
                    Some(DatabaseCellValue::Integer(n)) => isolate_ltr(&n.to_string()),
                    Some(DatabaseCellValue::Number(n)) => isolate_ltr(&n.to_string()),
                    Some(DatabaseCellValue::Bool(b)) => b.to_string(),
                    Some(DatabaseCellValue::MultiSelect(v)) => v.join(", "),
                    Some(DatabaseCellValue::Json(v)) if !v.is_null() => v.to_string(),
                    _ => String::new(),
                };
                if !text.is_empty() {
                    let style = InlineStyle::new(
                        FONT_SANS,
                        TYPOGRAPHY.font_sm_px,
                        400.0,
                        ctx.palette.text_primary,
                    );
                    prims.push(ctx.single_line_clipped(
                        &text,
                        style,
                        inner_x,
                        cell_rect.y,
                        inner_w,
                        min_row_h,
                        align,
                    ));
                }
            }
        }
    }
    let title = ctx
        .view
        .header
        .as_ref()
        .and_then(|header| header.title_column.as_deref())
        .filter(|id| !id.is_empty())
        .map_or(col.col_type == "title", |id| col.id == id);
    if title && is_editable_column_type(&col.col_type) {
        if cell_rect.w < row_ops::NARROW_TITLE_ROW_OPS_THRESHOLD {
            return true;
        }
        row_ops::push_touch_row_ops(
            ctx,
            &row.row_id,
            None,
            cell_rect,
            cell_rect.y + 5.0,
            prims,
            authoring_hits,
            popover_anchor,
        );
    }
    false
}

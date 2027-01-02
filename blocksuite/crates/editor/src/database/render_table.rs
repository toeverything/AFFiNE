//! Table view renderer for `affine:database` (`0.27.5` `table/consts.ts` & `table-view-manager.ts`).

use std::collections::HashMap;

use blocksuite_playground_doc::{read::DatabaseRow, schema::min_database_column_width};
use ui_tokens::icons::{self, IconDef};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseActiveCellLayout, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseGroupBucket,
    DatabaseHitKind, DatabaseHitTarget, DatabasePopoverAnchor, InlineAxis,
    calculate::render_calc_footer,
    cell_editor::{
        TABLE_TITLE_ICON_SPACE, TableRichStyles, is_editable_column_type,
        prelayout_table_row_rich_cells, rich_cell_prim_with_hit,
    },
    column_icon_name,
    column_ops::{ResolvedTableCol, SelectColumnStyleCache, resolve_visible_columns},
    render::{DatabasePrim, DbRenderCtx},
    render_table_parts::{
        push_focus_outline, push_header_select, push_row_select, render_group_header,
        render_table_cell_value,
    },
};

const HEADER_HEIGHT: f32 = 34.0;
const ROW_HEIGHT: f32 = 34.0;
const PAD_X: f32 = 8.0;

/// What every row of one Table view shares, with the rich cell layouts of the current row.
struct TableRowShared {
    align: InlineAlign,
    row_w: f32,
    rule_w: f32,
    border: ui::Hsla,
    rich_styles: TableRichStyles,
    rich_layouts: Vec<Option<std::sync::Arc<crate::rich_text::LaidOutRichParagraph>>>,
    /// The box of the focused cell, where the fill handle goes.
    focus_rect: Option<FlowRect>,
}

#[allow(clippy::type_complexity)]
/// Lay out the Table view of `ctx`. `groups` are its groups when the view is grouped (see
/// `table_selection::table_groups`).
pub(super) fn render_table_view<'a>(
    ctx: &DbRenderCtx<'a>,
    row_icons: &HashMap<&str, &'static IconDef>,
    groups: Option<Vec<DatabaseGroupBucket>>,
    top_y: f32,
    writable: bool,
    frozen_width: &mut f32,
    sticky_prim_ranges: &mut Vec<std::ops::Range<usize>>,
    mut table_geometry: Option<&mut super::accessibility::TableAccessibility>,
) -> (
    f32,
    f32,
    Vec<DatabasePrim>,
    Vec<DatabaseHitTarget>,
    Vec<DatabaseAuthoringHit>,
    Option<DatabasePopoverAnchor>,
    Option<DatabaseActiveCellLayout>,
) {
    let mut cols = resolve_visible_columns(ctx.view, ctx.data);
    if let Some(resize) = &ctx.ui_state.authoring.column_resize {
        if let Some(col) = cols.iter_mut().find(|c| c.id == resize.column_id) {
            let min_w = f32::from(min_database_column_width(&col.col_type));
            col.width = (resize.preview_width_px as f32).max(min_w);
        }
    }
    let add_col_w = if ctx.mobile_readonly {
        0.0_f32
    } else if ctx.form_factor.is_touch_form_factor() {
        34.0
    } else {
        40.0
    };
    let columns_w = cols.iter().map(|c| c.width).sum::<f32>();
    let total_table_w = columns_w.max(180.0) + add_col_w + 2.0 * PAD_X;
    let rule_w = total_table_w.max(ctx.width);
    let table_left = if ctx.direction.is_rtl() && total_table_w < ctx.width {
        ctx.width - PAD_X - columns_w.max(180.0) - add_col_w
    } else {
        PAD_X
    };
    let start_x = if ctx.direction.is_rtl() {
        table_left + add_col_w
    } else {
        table_left
    };
    let axis = InlineAxis::new(ctx.direction, columns_w);
    let ordered_col_indices = axis.order_indices(cols.len());

    let mut prims = Vec::new();
    let mut hits = Vec::new();
    let mut authoring_hits = Vec::new();
    let mut popover_anchor = None;
    let mut active_cell_rect = None;
    let mut y = top_y;

    let border_col = ctx.inside_border();
    let show_calc = !ctx.mobile_readonly
        || ctx.view.columns.iter().any(|c| {
            c.stat_calc_type
                .as_deref()
                .is_some_and(|calc| calc != "none")
        });
    push_header_select(ctx, table_left, y, HEADER_HEIGHT, &mut authoring_hits);
    // 1. Table header row (`table/pc/header/styles.ts`: primary bg + 1px top/bottom hairlines).
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(0.0, y, rule_w, 1.0),
        border_col,
    ));
    if !ctx.mobile_readonly {
        let add_col_x = if ctx.direction.is_rtl() {
            table_left
        } else {
            start_x + columns_w
        };
        let add_col_rect = FlowRect::new(add_col_x, y, add_col_w, HEADER_HEIGHT);
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                add_col_rect.x + (add_col_w - 14.0) * 0.5,
                add_col_rect.y + 10.0,
                14.0,
                14.0,
            ),
            icon: IconPaint::from_def(&ui_tokens::icons::PLUS),
            color: ctx.palette.icon,
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect: add_col_rect,
            kind: DatabaseAuthoringHitKind::AddColumn,
            scrolls_x: true,
        });
    }
    let mut col_x = start_x;
    for (slot_idx, &c_idx) in ordered_col_indices.iter().enumerate() {
        let col = &cols[c_idx];
        let cell_rect = FlowRect::new(col_x, y, col.width, HEADER_HEIGHT);
        let menu_open = ctx
            .ui_state
            .authoring
            .column_menu
            .as_ref()
            .is_some_and(|m| m.column_id == col.id);
        if menu_open {
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(
                    cell_rect.x,
                    cell_rect.y + 1.0,
                    cell_rect.w,
                    (cell_rect.h - 2.0).max(1.0),
                ),
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 0.0,
                dashed: false,
            });
        }
        let is_logical_last = if ctx.direction.is_rtl() {
            slot_idx == 0
        } else {
            slot_idx + 1 == ordered_col_indices.len()
        };
        if !is_logical_last || !ctx.mobile_readonly {
            let hairline_x = if ctx.direction.is_rtl() {
                cell_rect.x
            } else {
                cell_rect.right() - 1.0
            };
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(hairline_x, cell_rect.y, 1.0, HEADER_HEIGHT),
                border_col,
            ));
        }
        let (icon_x, text_x, align) = if ctx.direction.is_rtl() {
            (
                cell_rect.right() - 20.0,
                cell_rect.x + 6.0,
                InlineAlign::Right,
            )
        } else {
            (cell_rect.x + 6.0, cell_rect.x + 24.0, InlineAlign::Left)
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(icon_x, cell_rect.y + 10.0, 14.0, 14.0),
            icon: IconPaint::named(column_icon_name(&col.col_type)),
            color: if menu_open {
                ctx.palette.brand
            } else {
                ctx.palette.icon
            },
        });
        let ink = if menu_open {
            ctx.palette.text_primary
        } else {
            ctx.palette.text_secondary
        };
        let title = Key::EditorDatabaseColumnTitle.t(ctx.locale);
        let label = col.name.as_deref().unwrap_or(title);
        prims.push(ctx.single_line_clipped(
            label,
            InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, ink),
            text_x,
            cell_rect.y,
            (cell_rect.w - 30.0).max(1.0),
            HEADER_HEIGHT,
            align,
        ));
        if let Some(table) = &mut table_geometry {
            table.add_column(&col.id, label, cell_rect);
        }
        if !ctx.mobile_readonly {
            if menu_open {
                popover_anchor = Some(DatabasePopoverAnchor {
                    rect: cell_rect,
                    scrolls_x: true,
                });
            }
            authoring_hits.push(DatabaseAuthoringHit {
                rect: FlowRect::new(
                    cell_rect.x + 4.0,
                    cell_rect.y,
                    (cell_rect.w - 8.0).max(1.0),
                    HEADER_HEIGHT,
                ),
                kind: DatabaseAuthoringHitKind::OpenColumnMenu {
                    column_id: col.id.clone(),
                },
                scrolls_x: true,
            });
            let resize_x = if ctx.direction.is_rtl() {
                cell_rect.x - 4.0
            } else {
                cell_rect.right() - 4.0
            };
            authoring_hits.push(DatabaseAuthoringHit {
                rect: FlowRect::new(resize_x, cell_rect.y, 8.0, HEADER_HEIGHT),
                kind: DatabaseAuthoringHitKind::ResizeColumnHandle {
                    column_id: col.id.clone(),
                    current_width_px: col.width.round() as i32,
                },
                scrolls_x: true,
            });
        }
        col_x += col.width;
    }
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(0.0, y + HEADER_HEIGHT - 1.0, rule_w, 1.0),
        border_col,
    ));
    y += HEADER_HEIGHT;

    // 2. Rows (optionally grouped by `view.group_by`).
    let mut select_caches: Vec<Option<SelectColumnStyleCache<'a>>> = cols
        .iter()
        .map(|col| {
            matches!(col.col_type.as_str(), "select" | "multi-select")
                .then(|| SelectColumnStyleCache::new(col.schema, ctx.theme))
        })
        .collect();
    let row_align = if ctx.direction.is_rtl() {
        InlineAlign::Right
    } else {
        InlineAlign::Left
    };
    let mut shared = TableRowShared {
        align: row_align,
        row_w: columns_w,
        rule_w,
        border: border_col,
        rich_styles: TableRichStyles::new(ctx, row_align),
        rich_layouts: Vec::with_capacity(ordered_col_indices.len()),
        focus_rect: None,
    };
    if let Some(buckets) = groups {
        // A multi-select row shows in each group of its tags; only the focused group (or the
        // first group that shows the row) outlines its focused cell.
        let shows = |b: &&DatabaseGroupBucket, row: &str| {
            !ctx.ui_state.collapsed_groups.contains(&b.key)
                && b.rows.iter().any(|r| r.row_id == row)
        };
        let focus_group = ctx.ui_state.focused_cell.as_ref().and_then(|(row, _)| {
            let focused = ctx.ui_state.focused_group.as_deref();
            buckets
                .iter()
                .filter(|b| shows(b, row))
                .find(|b| Some(b.key.as_str()) == focused)
                .or_else(|| buckets.iter().find(|b| shows(b, row)))
                .map(|b| b.key.clone())
        });
        let (group_col_id, group_col_type, group_col_name) = ctx
            .view
            .group_by
            .as_ref()
            .map(|gb| {
                let col = ctx.data.columns.iter().find(|c| c.id == gb.column_id);
                (
                    gb.column_id.as_str(),
                    col.map_or(gb.name.as_str(), |c| c.column_type.as_str()),
                    col.map_or("", |c| c.name.as_str()),
                )
            })
            .unwrap_or(("", "", ""));
        for bucket in buckets {
            let collapsed = ctx.ui_state.collapsed_groups.contains(&bucket.key);
            let focus_slot = focus_group.as_deref() == Some(bucket.key.as_str());
            y += render_group_header(
                ctx,
                &bucket,
                group_col_id,
                group_col_type,
                group_col_name,
                table_left,
                y,
                (rule_w - table_left).max(1.0),
                &mut prims,
                sticky_prim_ranges,
                &mut hits,
                &mut authoring_hits,
                &mut popover_anchor,
            );
            if !collapsed {
                let group = table_geometry
                    .as_mut()
                    .map(|table| table.add_group(&bucket.key));
                for row in &bucket.rows {
                    y += render_table_row(
                        ctx,
                        &cols,
                        &mut select_caches,
                        &mut shared,
                        &ordered_col_indices,
                        row,
                        row_icons
                            .get(row.row_id.as_str())
                            .copied()
                            .unwrap_or(&icons::TEXT),
                        focus_slot,
                        Some(bucket.key.as_str()),
                        table_left,
                        start_x,
                        y,
                        &mut prims,
                        &mut hits,
                        &mut authoring_hits,
                        &mut popover_anchor,
                        &mut active_cell_rect,
                        table_geometry.as_deref_mut(),
                        group,
                    );
                }
                if show_calc {
                    y += render_calc_footer(
                        ctx,
                        &cols,
                        &ordered_col_indices,
                        &bucket.rows,
                        &bucket.key,
                        start_x,
                        y,
                        &mut prims,
                        &mut authoring_hits,
                        &mut popover_anchor,
                    );
                }
            }
        }
    } else {
        for row in ctx.rows {
            y += render_table_row(
                ctx,
                &cols,
                &mut select_caches,
                &mut shared,
                &ordered_col_indices,
                row,
                row_icons
                    .get(row.row_id.as_str())
                    .copied()
                    .unwrap_or(&icons::TEXT),
                true,
                None,
                table_left,
                start_x,
                y,
                &mut prims,
                &mut hits,
                &mut authoring_hits,
                &mut popover_anchor,
                &mut active_cell_rect,
                table_geometry.as_deref_mut(),
                None,
            );
        }
    }

    // 3. Desktop "+ New Record" footer row (`table/pc/group.ts`: borderless sides, 1px bottom line).
    if !ctx.mobile_readonly {
        let add_rect = FlowRect::new(0.0, y, rule_w, 30.0);
        prims.push(DbRenderCtx::hairline(
            FlowRect::new(add_rect.x, add_rect.bottom() - 1.0, add_rect.w, 1.0),
            border_col,
        ));
        let add_align = if ctx.direction.is_rtl() {
            InlineAlign::Right
        } else {
            InlineAlign::Left
        };
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseTableNewRecord.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                ctx.palette.text_secondary,
            ),
            add_rect.x + PAD_X + 10.0,
            add_rect.y,
            (add_rect.w - 2.0 * PAD_X - 20.0).max(1.0),
            30.0,
            add_align,
        ));
        hits.push(DatabaseHitTarget {
            rect: add_rect,
            kind: DatabaseHitKind::AddRow,
            scrolls_x: true,
        });
        y += 30.0;
    }
    if show_calc && ctx.view.group_by.is_none() {
        y += render_calc_footer(
            ctx,
            &cols,
            &ordered_col_indices,
            ctx.rows,
            "",
            start_x,
            y,
            &mut prims,
            &mut authoring_hits,
            &mut popover_anchor,
        );
    }

    let max_scroll_x = (total_table_w - ctx.width).max(0.0).ceil();
    if max_scroll_x > 0.0
        && !ctx.direction.is_rtl()
        && !ctx.form_factor.is_touch_form_factor()
        && let Some(first) = cols.first()
        && (first.col_type == "title"
            || ctx
                .view
                .header
                .as_ref()
                .and_then(|h| h.title_column.as_deref())
                == Some(&first.id))
        && ctx.width - first.width > 100.0
    {
        *frozen_width = first.width;
    }
    super::table_drag::push_fill_handle(
        ctx,
        writable,
        shared.focus_rect,
        *frozen_width,
        &mut prims,
        &mut authoring_hits,
    );
    (
        y - top_y,
        max_scroll_x,
        prims,
        hits,
        authoring_hits,
        popover_anchor,
        active_cell_rect,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_table_row<'a>(
    ctx: &DbRenderCtx<'a>,
    cols: &[ResolvedTableCol<'a>],
    select_caches: &mut [Option<SelectColumnStyleCache<'a>>],
    shared: &mut TableRowShared,
    ordered_col_indices: &[usize],
    row: &DatabaseRow,
    row_icon: &'static IconDef,
    focus_slot: bool,
    group_key: Option<&str>,
    gutter_x: f32,
    start_x: f32,
    y: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseHitTarget>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    popover_anchor: &mut Option<DatabasePopoverAnchor>,
    active_cell_rect: &mut Option<DatabaseActiveCellLayout>,
    mut accessibility: Option<&mut super::accessibility::TableAccessibility>,
    accessible_group: Option<usize>,
) -> f32 {
    let row_h = prelayout_table_row_rich_cells(
        ctx,
        cols,
        ordered_col_indices,
        row,
        ROW_HEIGHT,
        &shared.rich_styles,
        &mut shared.rich_layouts,
    );
    let (align, row_w, border_col) = (shared.align, shared.row_w, shared.border);
    let rich_layouts = &shared.rich_layouts;
    push_row_select(
        ctx,
        &row.row_id,
        gutter_x,
        start_x,
        y,
        row_w,
        row_h,
        prims,
        authoring_hits,
    );
    prims.push(DbRenderCtx::hairline(
        FlowRect::new(0.0, y + row_h - 1.0, shared.rule_w, 1.0),
        border_col,
    ));
    if let Some(table) = &mut accessibility {
        table.add_row(&row.row_id, accessible_group, y, row_h, prims.len());
    }
    let mut cell_x = start_x;
    let mut deferred_narrow_row_menu = false;
    for (slot_idx, &c_idx) in ordered_col_indices.iter().enumerate() {
        let col = &cols[c_idx];
        let cell_rect = FlowRect::new(cell_x, y, col.width, row_h);
        let active_ed = ctx
            .ui_state
            .authoring
            .active_cell
            .as_ref()
            .filter(|e| e.row_id == row.row_id && e.column_id == col.id);
        let border_color = match active_ed {
            Some(ed) if ed.error.is_some() => ctx
                .theme
                .css_var("--affine-v2-status-error")
                .unwrap_or(ctx.palette.brand),
            Some(_) => ctx.palette.brand,
            None => border_col,
        };
        if active_ed.is_some() {
            prims.push(DatabasePrim::Quad {
                rect: cell_rect,
                fill: None,
                border: Some(border_color),
                radius: 0.0,
                dashed: false,
            });
        } else {
            let is_logical_last = if ctx.direction.is_rtl() {
                slot_idx == 0
            } else {
                slot_idx + 1 == ordered_col_indices.len()
            };
            if !is_logical_last || !ctx.mobile_readonly {
                let hairline_x = if ctx.direction.is_rtl() {
                    cell_rect.x
                } else {
                    cell_rect.right() - 1.0
                };
                prims.push(DbRenderCtx::hairline(
                    FlowRect::new(hairline_x, cell_rect.y, 1.0, cell_rect.h),
                    border_col,
                ));
            }
        }
        let mut inner_x = cell_rect.x + 8.0;
        let mut inner_w = (cell_rect.w - 16.0).max(1.0);
        if col.col_type == "title" {
            const ICON_SIZE: f32 = 16.0;
            const ICON_PAD: f32 = 2.0;
            const ICON_BOX: f32 = ICON_SIZE + 2.0 * ICON_PAD;
            let icon_x = if ctx.direction.is_rtl() {
                cell_rect.right() - 8.0 - ICON_BOX
            } else {
                inner_x
            };
            let icon_y = cell_rect.y + (ROW_HEIGHT - ICON_BOX) * 0.5;
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(icon_x, icon_y, ICON_BOX, ICON_BOX),
                fill: Some(ctx.palette.background_secondary),
                border: None,
                radius: 4.0,
                dashed: false,
            });
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(icon_x + ICON_PAD, icon_y + ICON_PAD, ICON_SIZE, ICON_SIZE),
                icon: IconPaint::from_def(row_icon),
                color: ctx.palette.icon,
            });
            inner_w = (inner_w - TABLE_TITLE_ICON_SPACE).max(1.0);
            if !ctx.direction.is_rtl() {
                inner_x += TABLE_TITLE_ICON_SPACE;
            }
        }
        if let Some(ed) = active_ed {
            if col.col_type == "date" {
                *popover_anchor = Some(DatabasePopoverAnchor {
                    rect: cell_rect,
                    scrolls_x: true,
                });
            }
            if matches!(col.col_type.as_str(), "select" | "multi-select") {
                *popover_anchor = Some(DatabasePopoverAnchor {
                    rect: cell_rect,
                    scrolls_x: true,
                });
            } else {
                if !ctx.mobile_readonly {
                    authoring_hits.push(DatabaseAuthoringHit {
                        rect: cell_rect,
                        kind: DatabaseAuthoringHitKind::EditCell {
                            row_id: row.row_id.clone(),
                            column_id: col.id.clone(),
                            col_type: col.col_type.clone(),
                        },
                        scrolls_x: true,
                    });
                }
                let mut rich_hit = None;
                if let Some(err) = &ed.error {
                    prims.push(ctx.single_line_clipped(
                        err.t(ctx.locale),
                        InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_sm_px, 400.0, border_color),
                        inner_x,
                        cell_rect.y,
                        inner_w,
                        ROW_HEIGHT,
                        align,
                    ));
                } else if matches!(col.col_type.as_str(), "title" | "rich-text")
                    && let Some(laid) = rich_layouts.get(slot_idx).and_then(Option::as_ref)
                {
                    let (prim, hit) = rich_cell_prim_with_hit(
                        &row.row_id,
                        &col.id,
                        laid.clone(),
                        inner_x,
                        inner_w,
                        cell_rect,
                        ROW_HEIGHT,
                    );
                    prims.push(prim);
                    rich_hit = Some(hit);
                }
                *active_cell_rect = Some(DatabaseActiveCellLayout {
                    rect: cell_rect,
                    scrolls_x: true,
                    cell: Some((row.row_id.clone(), col.id.clone())),
                    rich_hit,
                });
                if let Some(table) = &mut accessibility {
                    table.end_cell(prims.len());
                }
                cell_x += col.width;
                continue;
            }
        }
        if !ctx.mobile_readonly
            && is_editable_column_type(&col.col_type)
            && col.col_type != "checkbox"
        {
            authoring_hits.push(DatabaseAuthoringHit {
                rect: cell_rect,
                kind: DatabaseAuthoringHitKind::EditCell {
                    row_id: row.row_id.clone(),
                    column_id: col.id.clone(),
                    col_type: col.col_type.clone(),
                },
                scrolls_x: true,
            });
        }
        if render_table_cell_value(
            ctx,
            col,
            select_caches.get_mut(c_idx).and_then(Option::as_mut),
            row,
            rich_layouts.get(slot_idx).and_then(Option::as_ref),
            cell_rect,
            inner_x,
            inner_w,
            ROW_HEIGHT,
            align,
            prims,
            hits,
            authoring_hits,
            popover_anchor,
        ) {
            deferred_narrow_row_menu = true;
        }
        if ctx
            .ui_state
            .authoring
            .row_menu
            .as_ref()
            .is_some_and(|menu| {
                menu.row_id == row.row_id
                    && menu.table_group_key.as_deref() == group_key
                    && matches!(&menu.anchor, super::RowMenuAnchor::Cell(c) if *c == col.id)
            })
        {
            // A right click or `/` opens the row menu at this cell (`0.27.5` `row.ts`).
            *popover_anchor = Some(DatabasePopoverAnchor {
                rect: cell_rect,
                scrolls_x: true,
            });
        }
        if ctx.mobile_readonly && !matches!(col.col_type.as_str(), "checkbox" | "created-time") {
            hits.push(DatabaseHitTarget {
                rect: cell_rect,
                kind: DatabaseHitKind::CellReadOnly,
                scrolls_x: true,
            });
        }
        if push_focus_outline(
            ctx,
            (&row.row_id, &col.id),
            group_key,
            focus_slot,
            cell_rect,
            prims,
        ) {
            shared.focus_rect = Some(cell_rect);
        }
        if let Some(table) = &mut accessibility {
            table.end_cell(prims.len());
        }
        cell_x += col.width;
    }
    if deferred_narrow_row_menu {
        const TRAILING_SLOT_W: f32 = 34.0;
        let slot_x = if ctx.direction.is_rtl() {
            start_x - TRAILING_SLOT_W
        } else {
            cell_x
        };
        super::row_ops::push_trailing_touch_row_menu(
            ctx,
            &row.row_id,
            FlowRect::new(slot_x, y, TRAILING_SLOT_W, row_h),
            y + 5.0,
            prims,
            authoring_hits,
            popover_anchor,
        );
    }
    if ctx.mobile_readonly {
        hits.push(DatabaseHitTarget {
            rect: FlowRect::new(start_x, y, (cell_x - start_x).max(1.0), row_h),
            kind: DatabaseHitKind::OpenRecord {
                row_id: row.row_id.clone(),
            },
            scrolls_x: true,
        });
    }
    row_h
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
    fn table_resolve_visible_columns_excludes_hidden_view_columns() {
        let data = DatabaseData {
            title: RichText {
                plain: "T".into(),
                delta: vec![],
            },
            columns: vec![
                DatabaseColumn {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-visible".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-hidden".into(),
                    column_type: "date".into(),
                    name: "End".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-extra".into(),
                    column_type: "number".into(),
                    name: "Score".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells: BTreeMap::new(),
            rows: vec![],
        };
        let view = DatabaseView {
            id: "v-table".into(),
            name: "Table".into(),
            mode: DatabaseViewMode::Table,
            columns: vec![
                DatabaseViewColumn {
                    id: "title".into(),
                    width: Some(180.0),
                    hide: None,
                    stat_calc_type: None,
                },
                DatabaseViewColumn {
                    id: "col-visible".into(),
                    width: Some(120.0),
                    hide: None,
                    stat_calc_type: None,
                },
                DatabaseViewColumn {
                    id: "col-hidden".into(),
                    width: Some(120.0),
                    hide: Some(true),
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
        let ids: Vec<String> = resolve_visible_columns(&view, &data)
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec!["title", "col-visible", "col-extra"]);
        assert!(
            !ids.iter().any(|id| id == "col-hidden"),
            "hidden view column must not reappear via schema fallback"
        );
    }

    #[test]
    fn table_resolve_visible_columns_omits_fake_title_and_preserves_header_column_type() {
        let data = DatabaseData {
            title: RichText {
                plain: "Legacy".into(),
                delta: vec![],
            },
            columns: vec![
                DatabaseColumn {
                    id: "col-notes".into(),
                    column_type: "rich-text".into(),
                    name: "Notes".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-amount".into(),
                    column_type: "number".into(),
                    name: "Amount".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells: BTreeMap::new(),
            rows: vec![],
        };
        let mut view = DatabaseView {
            id: "v-legacy".into(),
            name: "Table".into(),
            mode: DatabaseViewMode::Table,
            columns: vec![],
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
        let cols = resolve_visible_columns(&view, &data);
        let ids: Vec<String> = cols.iter().map(|c| c.id.clone()).collect();
        assert_eq!(ids, vec!["col-notes", "col-amount"]);

        view.header = Some(blocksuite_playground_doc::read::DatabaseViewHeader {
            title_column: Some("col-notes".into()),
            ..Default::default()
        });
        let cols_with_header = resolve_visible_columns(&view, &data);
        assert_eq!(cols_with_header[0].id, "col-notes");
        assert_eq!(cols_with_header[0].col_type, "rich-text");
    }

    #[test]
    fn table_and_kanban_select_pills_reuse_cached_layouts_across_rows_and_cards() {
        use std::rc::Rc;

        use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseRow};
        use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

        use crate::{
            block_flow::FormFactor,
            database::{DatabaseUiState, layout_database_block},
            theme::PlaygroundTheme,
        };

        let make_row = |id: &str| DatabaseRow {
            row_id: id.into(),
            title: RichText {
                plain: id.into(),
                delta: vec![],
            },
            created_at: None,
        };
        let rows = vec![make_row("r1"), make_row("r2")];
        let mut cells = BTreeMap::new();
        for rid in ["r1", "r2"] {
            cells.insert(
                (rid.into(), "col-status".into()),
                DatabaseCellValue::Text("opt-1".into()),
            );
            cells.insert(
                (rid.into(), "col-tags".into()),
                DatabaseCellValue::MultiSelect(vec!["tag-a".into(), "orphan".into()]),
            );
        }
        let data = DatabaseData {
            title: RichText {
                plain: "DB".into(),
                delta: vec![],
            },
            columns: vec![
                DatabaseColumn {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-status".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({
                        "options": [
                            { "id": "opt-1", "value": "Open", "color": "var(--affine-tag-blue)" }
                        ]
                    }),
                },
                DatabaseColumn {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({
                        "options": [
                            { "id": "tag-a", "value": "Alpha", "color": "var(--affine-tag-green)" }
                        ]
                    }),
                },
            ],
            views: vec![
                DatabaseView {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: DatabaseViewMode::Table,
                    columns: vec![
                        DatabaseViewColumn {
                            id: "title".into(),
                            width: Some(180.0),
                            hide: None,
                            stat_calc_type: None,
                        },
                        DatabaseViewColumn {
                            id: "col-status".into(),
                            width: Some(140.0),
                            hide: None,
                            stat_calc_type: None,
                        },
                        DatabaseViewColumn {
                            id: "col-tags".into(),
                            width: Some(200.0),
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
                },
                DatabaseView {
                    id: "v-kanban".into(),
                    name: "Kanban".into(),
                    mode: DatabaseViewMode::Kanban,
                    columns: vec![DatabaseViewColumn {
                        id: "col-tags".into(),
                        width: None,
                        hide: None,
                        stat_calc_type: None,
                    }],
                    filter: None,
                    sort: None,
                    group_by: None,
                    group_properties: vec![],
                    header: None,
                    date: None,
                    card: None,
                    ui: None,
                    extra: BTreeMap::new(),
                },
            ],
            cells,
            rows,
        };
        let titles = BTreeMap::new();
        let platform = HeadlessPlatform::new(900, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                for view_id in ["v-table", "v-kanban"] {
                    let ui_state = DatabaseUiState {
                        active_view_id: Some(view_id.into()),
                        ..Default::default()
                    };
                    let out = layout_database_block(
                        &data,
                        &ui_state,
                        860.0,
                        PlaygroundTheme::Light,
                        Direction::Ltr,
                        crate::i18n::Locale::En,
                        FormFactor::Desktop,
                        false,
                        0,
                        &|_| 0,
                        &titles,
                        window,
                    );
                    let shared_text_layouts: Vec<_> = out
                        .prims
                        .iter()
                        .filter_map(|p| match p {
                            DatabasePrim::Text { layout, .. } if Rc::strong_count(layout) >= 2 => {
                                Some(Rc::clone(layout))
                            }
                            _ => None,
                        })
                        .collect();
                    assert!(
                        shared_text_layouts.len() >= 4,
                        "{view_id}: expected repeated select/orphan pills to share cached Rc<InlineLayout>, found {}",
                        shared_text_layouts.len()
                    );
                }
            })
            .expect("update window");
        });
    }

    #[test]
    fn table_rows_lay_out_rich_cells_with_shared_styles_as_per_cell_styles_do() {
        use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseRow};
        use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

        use crate::{
            block_flow::FormFactor,
            database::{
                DatabaseUiState, cell_editor::layout_rich_cell_sized, rich_cell_cache::CellSlot,
            },
            theme::PlaygroundTheme,
        };

        let plain = |text: &str| RichText {
            plain: text.into(),
            delta: (!text.is_empty())
                .then(|| y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(text.into()),
                    format: None,
                })
                .into_iter()
                .collect(),
        };
        let rows: Vec<DatabaseRow> = [
            "Short",
            "A much longer row title that wraps in its cell",
            "",
        ]
        .iter()
        .enumerate()
        .map(|(i, title)| DatabaseRow {
            row_id: format!("r{i}"),
            title: plain(title),
            created_at: None,
        })
        .collect();
        let mut cells = BTreeMap::new();
        for (rid, note) in [("r0", "Notes with several words to wrap"), ("r1", "n")] {
            cells.insert(
                (rid.into(), "col-notes".into()),
                DatabaseCellValue::RichText(plain(note)),
            );
        }
        let column = |id: &str, column_type: &str| DatabaseColumn {
            id: id.into(),
            column_type: column_type.into(),
            name: id.into(),
            data: json!({}),
        };
        let view_column = |id: &str, width: f64| DatabaseViewColumn {
            id: id.into(),
            width: Some(width),
            hide: None,
            stat_calc_type: None,
        };
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![column("title", "title"), column("col-notes", "rich-text")],
            views: vec![],
            cells,
            rows: vec![],
        };
        let view = DatabaseView {
            id: "v-table".into(),
            name: "Table".into(),
            mode: DatabaseViewMode::Table,
            columns: vec![view_column("title", 150.0), view_column("col-notes", 110.0)],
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
        let ui_state = DatabaseUiState::default();
        let titles = BTreeMap::new();
        let app = Application::with_platform(HeadlessPlatform::new(900, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).expect("register fonts"));
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
                    for direction in [Direction::Ltr, Direction::Rtl] {
                        let ctx = DbRenderCtx {
                            cell_cache: None,
                            data: &data,
                            view: &view,
                            rows: &rows,
                            selectable_rows: &[],
                            ui_state: &ui_state,
                            theme,
                            palette: theme.palette(),
                            direction,
                            locale: crate::i18n::Locale::En,
                            form_factor: FormFactor::Desktop,
                            width: 600.0,
                            mobile_readonly: false,
                            now_ms: 0,
                            offset_at_ms: &|_| 0,
                            page_titles: &titles,
                            pointer_in_view: None,
                            window,
                        };
                        let (_, _, prims, ..) = render_table_view(
                            &ctx,
                            &HashMap::new(),
                            None,
                            0.0,
                            true,
                            &mut 0.0,
                            &mut Vec::new(),
                            None,
                        );
                        let got: Vec<String> = prims
                            .iter()
                            .filter_map(|prim| match prim {
                                DatabasePrim::Rich { layout, .. } => Some(format!("{layout:?}")),
                                _ => None,
                            })
                            .collect();
                        let align = if direction.is_rtl() {
                            InlineAlign::Right
                        } else {
                            InlineAlign::Left
                        };
                        let ink = ctx.palette.text_primary;
                        let size = TYPOGRAPHY.font_sm_px;
                        let mut want = Vec::new();
                        for row in &rows {
                            let cells = [
                                layout_rich_cell_sized(
                                    &ctx,
                                    &row.title,
                                    size,
                                    20.0,
                                    500.0,
                                    ink,
                                    134.0 - crate::database::cell_editor::TABLE_TITLE_ICON_SPACE,
                                    false,
                                    align,
                                    (&row.row_id, CellSlot::Title),
                                ),
                                data.cell(&row.row_id, "col-notes")
                                    .and_then(|cell| match cell {
                                        DatabaseCellValue::RichText(rt) => layout_rich_cell_sized(
                                            &ctx,
                                            rt,
                                            size,
                                            20.0,
                                            400.0,
                                            ink,
                                            94.0,
                                            false,
                                            align,
                                            (&row.row_id, CellSlot::Column("col-notes")),
                                        ),
                                        _ => None,
                                    }),
                            ];
                            let ordered: Vec<_> = if direction.is_rtl() {
                                cells.into_iter().rev().collect()
                            } else {
                                cells.into_iter().collect()
                            };
                            want.extend(ordered.into_iter().flatten().map(|l| format!("{l:?}")));
                        }
                        assert_eq!(got.len(), 4, "{theme:?} {direction:?}");
                        assert_eq!(got, want, "{theme:?} {direction:?}");
                    }
                }
            })
            .expect("update window");
        });
    }
}

#[cfg(test)]
mod visual_tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{DatabaseData, DatabaseViewColumn, RichText};
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::{
        block_flow::FormFactor,
        database::{DatabaseUiState, layout_database_block, view_tabs::default_table_view},
        i18n::Locale,
        theme::PlaygroundTheme,
    };

    #[test]
    fn database_table_fills_viewport_and_paints_empty_title_icon() {
        let app = Application::with_platform(HeadlessPlatform::new(900, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                for (column_w, expected_w) in [(260.0, 516.0), (460.0, 516.0), (600.0, 656.0)] {
                    let mut view = default_table_view(Locale::En);
                    view.columns = vec![DatabaseViewColumn {
                        id: "title".into(),
                        width: Some(column_w),
                        hide: None,
                        stat_calc_type: None,
                    }];
                    let data = DatabaseData {
                        title: RichText::default(),
                        columns: Vec::new(),
                        views: vec![view],
                        cells: BTreeMap::new(),
                        rows: vec![DatabaseRow {
                            row_id: "empty".into(),
                            ..Default::default()
                        }],
                    };
                    let out = layout_database_block(
                        &data, &DatabaseUiState::default(), 516.0, PlaygroundTheme::Light,
                        Direction::Ltr, Locale::En, FormFactor::Desktop, false, 0, &|_| 0,
                        &BTreeMap::new(), window,
                    );
                    let add = out.hits.iter().find(|hit| matches!(hit.kind, DatabaseHitKind::AddRow)).unwrap();
                    let cell = out.authoring_hits.iter().find(|hit| matches!(
                        &hit.kind, DatabaseAuthoringHitKind::EditCell { row_id, col_type, .. }
                            if row_id == "empty" && col_type == "title"
                    )).unwrap().rect;
                    assert_eq!(add.rect.w, expected_w);
                    assert_eq!(out.code_scroll.map_or(0.0, |s| s.max_x), expected_w - 516.0);
                    for y in [cell.y - 1.0, cell.bottom() - 1.0, add.rect.bottom() - 1.0] {
                        assert!(out.prims.iter().any(|p| matches!(
                            p, DatabasePrim::Quad { rect, .. } if rect.y == y && rect.h == 1.0 && rect.w == expected_w
                        )), "missing {expected_w}-px rule at {y}");
                    }
                    assert!(out.prims.iter().any(|p| matches!(
                        p, DatabasePrim::Icon { rect, icon, .. }
                            if cell.contains(rect.x, rect.y)
                                && icon.svg_str() == ui_tokens::icons::TEXT.svg
                    )));
                    assert!(!out.prims.iter().any(|p| matches!(
                        p, DatabasePrim::Text { x, y, .. } | DatabasePrim::Rich { x, y, .. }
                            if cell.contains(*x, *y) && *y < cell.bottom()
                    )));
                }
            }).unwrap();
        });
    }

    #[test]
    fn table_resize_handles_add_column_and_fill_handle_mirror_in_rtl() {
        use blocksuite_playground_doc::read::DatabaseColumn;

        let app = Application::with_platform(HeadlessPlatform::new(900, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let mut view = default_table_view(Locale::En);
                view.columns = vec![
                    DatabaseViewColumn {
                        id: "title".into(),
                        width: Some(200.0),
                        hide: None,
                        stat_calc_type: None,
                    },
                    DatabaseViewColumn {
                        id: "status".into(),
                        width: Some(150.0),
                        hide: None,
                        stat_calc_type: None,
                    },
                ];
                let data = DatabaseData {
                    title: RichText::default(),
                    columns: vec![
                        DatabaseColumn {
                            id: "title".into(),
                            name: "Title".into(),
                            column_type: "title".into(),
                            data: serde_json::Value::Null,
                        },
                        DatabaseColumn {
                            id: "status".into(),
                            name: "Status".into(),
                            column_type: "rich-text".into(),
                            data: serde_json::Value::Null,
                        },
                    ],
                    views: vec![view],
                    cells: BTreeMap::new(),
                    rows: vec![DatabaseRow {
                        row_id: "r1".into(),
                        ..Default::default()
                    }],
                };
                let mut ui_state = DatabaseUiState::default();
                ui_state.focused_cell = Some(("r1".into(), "title".into()));

                for direction in [Direction::Ltr, Direction::Rtl] {
                    let out = layout_database_block(
                        &data,
                        &ui_state,
                        700.0,
                        PlaygroundTheme::Light,
                        direction,
                        Locale::En,
                        FormFactor::Desktop,
                        false,
                        0,
                        &|_| 0,
                        &BTreeMap::new(),
                        window,
                    );
                    let col_rect = |cid: &str| {
                        out.authoring_hits
                            .iter()
                            .find_map(|h| match &h.kind {
                                DatabaseAuthoringHitKind::OpenColumnMenu { column_id }
                                    if column_id == cid =>
                                {
                                    Some(FlowRect::new(
                                        h.rect.x - 4.0,
                                        h.rect.y,
                                        h.rect.w + 8.0,
                                        h.rect.h,
                                    ))
                                }
                                _ => None,
                            })
                            .expect("column header rect")
                    };
                    let resize_rect = |cid: &str| {
                        out.authoring_hits
                            .iter()
                            .find_map(|h| match &h.kind {
                                DatabaseAuthoringHitKind::ResizeColumnHandle {
                                    column_id, ..
                                } if column_id == cid => Some(h.rect),
                                _ => None,
                            })
                            .expect("resize handle rect")
                    };
                    let add_col = out
                        .authoring_hits
                        .iter()
                        .find(|h| h.kind == DatabaseAuthoringHitKind::AddColumn)
                        .expect("AddColumn hit")
                        .rect;
                    let title_hdr = col_rect("title");
                    let status_hdr = col_rect("status");

                    for (cid, hdr) in [("title", title_hdr), ("status", status_hdr)] {
                        let handle = resize_rect(cid);
                        let expected_center = if direction.is_rtl() {
                            hdr.x
                        } else {
                            hdr.right()
                        };
                        let handle_center = handle.x + handle.w * 0.5;
                        assert!(
                            (handle_center - expected_center).abs() <= 0.5,
                            "{direction:?} {cid}: resize handle center {handle_center} != logical end {expected_center}"
                        );
                    }

                    if direction.is_rtl() {
                        assert!(
                            (add_col.right() - status_hdr.x).abs() <= 0.5,
                            "RTL '+' button {add_col:?} must sit flush left of leftmost column {status_hdr:?}"
                        );
                    } else {
                        assert!(
                            (add_col.x - status_hdr.right()).abs() <= 0.5,
                            "LTR '+' button {add_col:?} must sit flush right of rightmost column {status_hdr:?}"
                        );
                    }

                    let title_cell = out
                        .authoring_hits
                        .iter()
                        .find_map(|h| match &h.kind {
                            DatabaseAuthoringHitKind::EditCell {
                                row_id, column_id, ..
                            } if row_id == "r1" && column_id == "title" => Some(h.rect),
                            _ => None,
                        })
                        .expect("title cell rect");
                    let fill_hit = out
                        .authoring_hits
                        .iter()
                        .find(|h| h.kind == DatabaseAuthoringHitKind::TableFillHandle)
                        .expect("TableFillHandle hit")
                        .rect;
                    let expected_fill_cx = if direction.is_rtl() {
                        title_cell.x
                    } else {
                        title_cell.right()
                    };
                    let hit_cx = fill_hit.x + fill_hit.w * 0.5;
                    let hit_cy = fill_hit.y + fill_hit.h * 0.5;
                    assert!(
                        (hit_cx - expected_fill_cx).abs() <= 0.5
                            && (hit_cy - title_cell.bottom()).abs() <= 0.5,
                        "{direction:?}: fill handle hit ({hit_cx}, {hit_cy}) != ({expected_fill_cx}, {})",
                        title_cell.bottom()
                    );
                    assert!(
                        out.prims.iter().any(|p| matches!(
                            p,
                            DatabasePrim::Quad { rect, radius, .. }
                                if (*radius - 5.0).abs() <= 0.5
                                    && ((rect.x + rect.w * 0.5) - hit_cx).abs() <= 0.5
                                    && ((rect.y + rect.h * 0.5) - hit_cy).abs() <= 0.5
                        )),
                        "{direction:?}: painted fill handle circle must share exact center ({hit_cx}, {hit_cy}) with hit target"
                    );
                }
            })
            .unwrap();
        });
    }
}

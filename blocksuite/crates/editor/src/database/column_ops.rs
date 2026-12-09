//! Column schema lifecycle UI & operations for `affine:database`:
//! column type metadata, screen-space column header action menu popover (rename, type switcher,
//! move left/right, hide, insert left/right, delete), and column resize/reorder helpers.

use blocksuite_playground_doc::{
    read::{DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseView},
    schema::DatabaseColumnSpec,
    session::PageDocSession,
};
use serde_json::json;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    authoring::{ColumnMenuState, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    column_icon_name,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
};

/// Default widths for resolved Table view columns.
pub(super) const DEFAULT_COLUMN_WIDTH: f32 = 180.0;
pub(super) const TITLE_DEFAULT_WIDTH: f32 = 220.0;
pub(super) const CHECKBOX_DEFAULT_WIDTH: f32 = 100.0;
pub(super) const MIN_COLUMN_WIDTH: f32 = 65.0;

fn default_width_for_type(col_type: &str) -> f32 {
    match col_type {
        "title" => TITLE_DEFAULT_WIDTH,
        "checkbox" => CHECKBOX_DEFAULT_WIDTH,
        _ => DEFAULT_COLUMN_WIDTH,
    }
}

/// One visible Table column resolved from `view.columns` and schema fallback.
pub(super) struct ResolvedTableCol<'a> {
    pub id: String,
    pub name: String,
    pub col_type: String,
    pub width: f32,
    pub schema: Option<&'a DatabaseColumn>,
}

/// Resolve visible Table columns in display order, respecting explicit `hide: true`.
///
/// - When `view.header.title_column` points to a real schema column, preserves that column's
///   actual `column_type` (never overwriting a non-`title` column with `"title"`).
/// - When `data.columns` is non-empty and defines neither a `title` column nor a valid
///   `view.header.title_column`, omits the synthetic `Title` column; keeps the fallback `Title`
///   column only for degenerate empty-schema databases.
pub(super) fn resolve_visible_columns<'a>(
    view: &'a DatabaseView,
    data: &'a DatabaseData,
) -> Vec<ResolvedTableCol<'a>> {
    let mut result = Vec::new();
    let header_title_col = view
        .header
        .as_ref()
        .and_then(|h| h.title_column.as_deref())
        .filter(|id| !id.is_empty());
    let explicit_title_id = header_title_col.or_else(|| {
        data.columns
            .iter()
            .find(|c| c.column_type == "title")
            .map(|c| c.id.as_str())
    });
    let title_col_id = explicit_title_id.or_else(|| data.columns.is_empty().then_some("title"));

    if let Some(title_col_id) = title_col_id {
        let title_view_col = view.columns.iter().find(|c| c.id == title_col_id);
        let title_schema = data.columns.iter().find(|c| c.id == title_col_id);
        let include = if title_view_col.is_some_and(|c| c.hide == Some(true)) {
            false
        } else {
            title_schema.is_some() || data.columns.is_empty() || title_col_id == "title"
        };
        if include {
            let col_type =
                title_schema.map_or_else(|| "title".to_string(), |c| c.column_type.clone());
            let default_w = if col_type == "title" {
                TITLE_DEFAULT_WIDTH
            } else {
                DEFAULT_COLUMN_WIDTH
            };
            let title_w = title_view_col
                .and_then(|c| c.width)
                .map_or(default_w, |w| (w as f32).max(MIN_COLUMN_WIDTH));
            result.push(ResolvedTableCol {
                id: title_col_id.to_string(),
                name: title_schema
                    .map(|c| c.name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "Title".to_string()),
                col_type,
                width: title_w.round(),
                schema: title_schema,
            });
        }
    }

    let mut seen: Vec<String> = result.iter().map(|c| c.id.clone()).collect();
    for vc in &view.columns {
        if seen.contains(&vc.id) || vc.id == "type" {
            continue;
        }
        seen.push(vc.id.clone());
        if vc.hide == Some(true) {
            continue;
        }
        let Some(schema) = data.columns.iter().find(|c| c.id == vc.id) else {
            continue;
        };
        let w = vc.width.map_or_else(
            || default_width_for_type(&schema.column_type),
            |w| (w as f32).max(MIN_COLUMN_WIDTH),
        );
        result.push(ResolvedTableCol {
            id: schema.id.clone(),
            name: schema.name.clone(),
            col_type: schema.column_type.clone(),
            width: w.round(),
            schema: Some(schema),
        });
    }
    for schema in &data.columns {
        if seen.contains(&schema.id) || schema.column_type == "title" {
            continue;
        }
        seen.push(schema.id.clone());
        result.push(ResolvedTableCol {
            id: schema.id.clone(),
            name: schema.name.clone(),
            col_type: schema.column_type.clone(),
            width: default_width_for_type(&schema.column_type),
            schema: Some(schema),
        });
    }
    result
}

/// Order of properties in view settings, including hidden columns.
pub(super) fn ordered_properties<'a>(
    data: &'a DatabaseData,
    view: &DatabaseView,
) -> Vec<&'a DatabaseColumn> {
    let mut columns: Vec<_> = data.columns.iter().filter(|col| col.id != "type").collect();
    columns.sort_by_cached_key(|col| {
        (
            col.column_type != "title",
            view.columns
                .iter()
                .position(|entry| entry.id == col.id)
                .unwrap_or(usize::MAX),
        )
    });
    columns
}

/// The index space of the document's view column reorder API.
pub(super) fn stored_column_order<'a>(
    data: &'a DatabaseData,
    view: &'a DatabaseView,
) -> Vec<&'a str> {
    let mut ordered: Vec<_> = view.columns.iter().map(|col| col.id.as_str()).collect();
    for col in &data.columns {
        if !ordered.contains(&col.id.as_str()) {
            ordered.push(&col.id);
        }
    }
    ordered
}

/// Canonical `0.27.5` column types selectable from the column type switcher.
pub const COLUMN_TYPES: [(&str, &str); 9] = [
    ("title", "Title"),
    ("rich-text", "Text"),
    ("select", "Select"),
    ("multi-select", "Multi-select"),
    ("number", "Number"),
    ("checkbox", "Checkbox"),
    ("date", "Date"),
    ("progress", "Progress"),
    ("link", "URL"),
];

/// Default tag color palette for newly created `select` / `multi-select` options.
pub const TAG_COLOR_PALETTE: [&str; 9] = [
    "var(--affine-tag-blue)",
    "var(--affine-tag-green)",
    "var(--affine-tag-purple)",
    "var(--affine-tag-orange)",
    "var(--affine-tag-teal)",
    "var(--affine-tag-pink)",
    "var(--affine-tag-yellow)",
    "var(--affine-tag-red)",
    "var(--affine-tag-gray)",
];

/// Human-readable display label for a BlockSuite column type wire id.
pub fn column_type_label(col_type: &str) -> &'static str {
    COLUMN_TYPES
        .iter()
        .find(|(id, _)| *id == col_type)
        .map_or("Text", |(_, label)| *label)
}

/// Build a fresh `DatabaseColumnSpec` with `0.27.5`-compatible default `data`.
pub fn make_new_column_spec(id: String, name: String, col_type: &str) -> DatabaseColumnSpec {
    let data = match col_type {
        "select" | "multi-select" => json!({ "options": [] }),
        "number" => json!({ "format": "number" }),
        _ => json!({}),
    };
    DatabaseColumnSpec {
        id,
        column_type: col_type.to_string(),
        name,
        data,
    }
}

/// Apply a column insertion to the left or right of `anchor_col_id` in one undo step.
#[allow(clippy::too_many_arguments)]
pub(super) fn insert_column_relative(
    page: &mut PageDocSession,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    anchor_col_id: &str,
    right: bool,
    now_ms: u64,
) -> blocksuite_playground_doc::DocResult<bool> {
    let Some(schema_index) = data.columns.iter().position(|col| col.id == anchor_col_id) else {
        return Ok(false);
    };
    let is_title = data.columns[schema_index].column_type == "title";
    if is_title && !right {
        return Ok(false);
    }
    let ordered = stored_column_order(data, view);
    let Some(anchor_index) = ordered.iter().position(|id| *id == anchor_col_id) else {
        return Ok(false);
    };
    let to_index = if is_title {
        ordered
            .iter()
            .position(|id| {
                *id != "type"
                    && data
                        .columns
                        .iter()
                        .any(|col| col.id == *id && col.column_type != "title")
            })
            .unwrap_or(anchor_index + 1)
    } else {
        anchor_index + usize::from(right)
    };
    let id = super::authoring_id::fresh_database_id(page, data, "col");
    let spec = make_new_column_spec(
        id.clone(),
        format!("Column {}", data.columns.len() + 1),
        "rich-text",
    );
    let commit = page.structural_edit(now_ms, |page| {
        page.add_database_column(
            block_id,
            Some(&view.id),
            spec,
            Some(schema_index + usize::from(right)),
            now_ms,
        )?;
        page.reorder_database_view_column(block_id, &view.id, &id, to_index, now_ms)?;
        Ok(())
    })?;
    Ok(commit.is_some())
}

fn column_menu_rows(
    data: &DatabaseData,
    menu: &ColumnMenuState,
) -> (
    bool,
    Vec<(&'static str, &'static str, DatabaseAuthoringHitKind, bool)>,
) {
    let col = data.columns.iter().find(|c| c.id == menu.column_id);
    let is_title = col.is_some_and(|c| c.column_type == "title") || menu.column_id == "title";
    let mut rows = Vec::new();
    if !is_title {
        rows.push((
            "ToggleTypeSubmenu",
            "Type",
            DatabaseAuthoringHitKind::ColumnMenuToggleTypeSubmenu,
            false,
        ));
    }
    if col.is_some_and(|col| col.column_type == "number") {
        rows.push((
            "NumberFormat",
            "Number Format",
            DatabaseAuthoringHitKind::ColumnAction(super::ColumnAction::ToggleNumberFormat),
            false,
        ));
    }
    for (tag, label, action) in [
        ("Filter", "Filter", super::ColumnAction::Filter),
        (
            "SortAsc",
            "Sort Ascending",
            super::ColumnAction::Sort { descending: false },
        ),
        (
            "SortDesc",
            "Sort Descending",
            super::ColumnAction::Sort { descending: true },
        ),
    ] {
        rows.push((
            tag,
            label,
            DatabaseAuthoringHitKind::ColumnAction(action),
            false,
        ));
    }
    if !is_title {
        rows.push((
            "InsertLeft",
            "Insert Left Column",
            DatabaseAuthoringHitKind::ColumnMenuInsertLeft {
                column_id: menu.column_id.clone(),
            },
            false,
        ));
    }
    rows.push((
        "InsertRight",
        "Insert Right Column",
        DatabaseAuthoringHitKind::ColumnMenuInsertRight {
            column_id: menu.column_id.clone(),
        },
        false,
    ));
    if !is_title {
        rows.push((
            "MoveLeft",
            "Move left",
            DatabaseAuthoringHitKind::ColumnMenuMoveLeft {
                column_id: menu.column_id.clone(),
            },
            false,
        ));
        rows.push((
            "MoveRight",
            "Move right",
            DatabaseAuthoringHitKind::ColumnMenuMoveRight {
                column_id: menu.column_id.clone(),
            },
            false,
        ));
        rows.push((
            "Hide",
            "Hide in view",
            DatabaseAuthoringHitKind::ColumnMenuHide {
                column_id: menu.column_id.clone(),
            },
            false,
        ));
        rows.push((
            "Duplicate",
            "Duplicate",
            DatabaseAuthoringHitKind::ColumnAction(super::ColumnAction::Duplicate),
            false,
        ));
        rows.push((
            "Delete",
            "Delete",
            DatabaseAuthoringHitKind::ColumnMenuDelete {
                column_id: menu.column_id.clone(),
            },
            true,
        ));
    }
    (is_title, rows)
}

const COLUMN_MENU_ROW_HEIGHT: f32 = 28.0;
const COLUMN_MENU_FIXED_HEIGHT: f32 = 48.0;

fn column_menu_visible_rows(height: f32) -> usize {
    ((height - COLUMN_MENU_FIXED_HEIGHT).max(0.0) / COLUMN_MENU_ROW_HEIGHT).floor() as usize
}

pub(super) fn measure_column_menu_size(
    data: &DatabaseData,
    menu: &ColumnMenuState,
    viewport_height: f32,
) -> (f32, f32) {
    let (_, rows) = column_menu_rows(data, menu);
    let available = (viewport_height - 16.0).max(1.0);
    let visible = rows.len().min(column_menu_visible_rows(available));
    let height = COLUMN_MENU_FIXED_HEIGHT + visible as f32 * COLUMN_MENU_ROW_HEIGHT;
    (216.0, height.min(available))
}

pub fn column_menu_scroll_limit(data: &DatabaseData, menu: &ColumnMenuState, height: f32) -> f32 {
    let (_, rows) = column_menu_rows(data, menu);
    rows.len().saturating_sub(column_menu_visible_rows(height)) as f32 * COLUMN_MENU_ROW_HEIGHT
}

/// Render the column header action menu (and optional type-picker submenu) at `menu_rect` in
/// screen space. Returns the screen-space rect of the rename text input box.
pub(super) fn render_column_menu_at(
    ctx: &DbRenderCtx<'_>,
    menu: &ColumnMenuState,
    menu_rect: FlowRect,
    viewport: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> (FlowRect, Option<(FlowRect, usize)>) {
    let col = ctx.data.columns.iter().find(|c| c.id == menu.column_id);
    let current_type = col.map_or("rich-text", |c| c.column_type.as_str());
    let (is_title, rows) = column_menu_rows(ctx.data, menu);

    let pad = 6.0_f32;
    let row_h = COLUMN_MENU_ROW_HEIGHT;
    let input_h = 28.0_f32;

    prims.push(DatabasePrim::Quad {
        rect: menu_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });

    // Rename text box at top of menu (text + caret painted live by InlineBoxPaint).
    let input_rect = FlowRect::new(
        menu_rect.x + pad,
        menu_rect.y + pad,
        (menu_rect.w - 2.0 * pad).max(1.0),
        input_h,
    );
    prims.push(DatabasePrim::Quad {
        rect: input_rect,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.brand),
        radius: 4.0,
        dashed: false,
    });
    if menu.rename_draft.is_empty() {
        prims.push(ctx.single_line_clipped(
            "Column name",
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                500.0,
                ctx.palette.placeholder,
            ),
            input_rect.x + 8.0,
            input_rect.y,
            (input_rect.w - 16.0).max(1.0),
            input_h,
            InlineAlign::Left,
        ));
    }
    hits.push(DatabaseAuthoringHit {
        rect: input_rect,
        kind: DatabaseAuthoringHitKind::ColumnMenuRenameInput,
        scrolls_x: false,
    });

    let div_y = input_rect.bottom() + 4.0;
    prims.push(DatabasePrim::Quad {
        rect: FlowRect::new(
            menu_rect.x + pad,
            div_y,
            (menu_rect.w - 2.0 * pad).max(1.0),
            1.0,
        ),
        fill: Some(ctx.palette.border),
        border: None,
        radius: 0.0,
        dashed: false,
    });

    let mut ry = div_y + 4.0;
    let mut submenu_y = None;
    let visible = column_menu_visible_rows(menu_rect.h);
    let max_skip = rows.len().saturating_sub(visible);
    let skip = (ctx.ui_state.authoring.toolbar_scroll_y / row_h).floor() as usize;
    for (tag, label, hit_kind, is_danger) in rows.into_iter().skip(skip.min(max_skip)).take(visible)
    {
        let row_rect = FlowRect::new(
            menu_rect.x + pad,
            ry,
            (menu_rect.w - 2.0 * pad).max(1.0),
            row_h,
        );
        if (tag == "ToggleTypeSubmenu" && menu.type_submenu_open)
            || (tag == "NumberFormat" && ctx.ui_state.authoring.number_format_open)
        {
            submenu_y = Some(ry);
            prims.push(DatabasePrim::Quad {
                rect: row_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let icon = match tag {
            "ToggleTypeSubmenu" => IconPaint::named(column_icon_name(current_type)),
            "InsertLeft" => IconPaint::from_def(&ui_tokens::icons::INSERT_LEFT),
            "InsertRight" => IconPaint::from_def(&ui_tokens::icons::INSERT_RIGHT),
            "MoveLeft" => IconPaint::from_def(&ui_tokens::icons::MOVE_LEFT),
            "MoveRight" => IconPaint::from_def(&ui_tokens::icons::MOVE_RIGHT),
            "Duplicate" => IconPaint::from_def(&ui_tokens::icons::DUPLICATE),
            "NumberFormat" => IconPaint::named(column_icon_name("number")),
            "Filter" => IconPaint::from_def(&ui_tokens::icons::FILTER),
            "SortAsc" => IconPaint::from_def(&ui_tokens::icons::SORT),
            "SortDesc" => IconPaint::from_def(&ui_tokens::icons::SORT),
            "Hide" => IconPaint::from_def(&ui_tokens::icons::INVISIBLE),
            "Delete" => IconPaint::from_def(&ui_tokens::icons::DELETE),
            _ => IconPaint::from_def(&ui_tokens::icons::SQUARE),
        };
        let pointer = ctx.window.mouse_position();
        let is_danger = is_danger
            && !ctx.form_factor.is_touch_form_factor()
            && row_rect.contains(pointer.x.into(), pointer.y.into());
        let ink = if is_danger {
            ctx.theme
                .css_var("--affine-v2-status-error")
                .unwrap_or(ctx.palette.text_primary)
        } else {
            ctx.palette.text_primary
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(row_rect.x + 6.0, row_rect.y + 7.0, 14.0, 14.0),
            icon,
            color: if is_danger { ink } else { ctx.palette.icon },
        });
        let label_w = if tag == "ToggleTypeSubmenu" {
            (row_rect.w - 92.0).max(1.0)
        } else {
            (row_rect.w - 30.0).max(1.0)
        };
        prims.push(ctx.single_line_clipped(
            label,
            InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink),
            row_rect.x + 26.0,
            row_rect.y,
            label_w,
            row_h,
            InlineAlign::Left,
        ));
        if matches!(tag, "NumberFormat" | "ToggleTypeSubmenu") {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(
                    row_rect.right() - 16.0,
                    row_rect.y + (row_h - 14.0) * 0.5,
                    14.0,
                    14.0,
                ),
                icon: IconPaint::from_def(&ui_tokens::icons::ARROW_RIGHT_SMALL),
                color: ctx.palette.text_secondary,
            });
        }
        if tag == "ToggleTypeSubmenu" {
            prims.push(ctx.single_line_clipped(
                column_type_label(current_type),
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    ctx.palette.text_secondary,
                ),
                row_rect.right() - 78.0,
                row_rect.y,
                58.0,
                row_h,
                InlineAlign::Right,
            ));
        }
        hits.push(DatabaseAuthoringHit {
            rect: row_rect,
            kind: hit_kind,
            scrolls_x: false,
        });
        ry += row_h;
    }

    let mut submenu_rect = None;
    let format_open = current_type == "number" && ctx.ui_state.authoring.number_format_open;
    if let Some(submenu_y) = submenu_y
        && (format_open || (menu.type_submenu_open && !is_title))
    {
        let sub_w = 164.0_f32;
        let items: Vec<_> = if format_open {
            let selected = ctx
                .data
                .columns
                .iter()
                .find(|col| col.id == menu.column_id)
                .and_then(|col| col.data.get("format"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("number");
            super::NumberFormat::ALL
                .into_iter()
                .map(|(format, label, symbol)| {
                    (
                        label,
                        symbol,
                        format.wire() == selected,
                        DatabaseAuthoringHitKind::ColumnAction(
                            super::ColumnAction::SetNumberFormat(format),
                        ),
                    )
                })
                .collect()
        } else {
            COLUMN_TYPES
                .iter()
                .copied()
                .filter(|(id, _)| *id != "title")
                .map(|(type_id, label)| {
                    (
                        label,
                        column_icon_name(type_id),
                        type_id == current_type,
                        DatabaseAuthoringHitKind::ColumnMenuSelectType {
                            column_id: menu.column_id.clone(),
                            target_type: type_id.to_string(),
                        },
                    )
                })
                .collect()
        };
        let sub_h = pad * 2.0 + items.len() as f32 * 26.0;
        let right_x = menu_rect.right() + 4.0;
        let left_x = menu_rect.x - sub_w - 4.0;
        let (sub_x, sub_top) = if right_x + sub_w <= viewport.right() - 8.0 {
            (right_x, submenu_y - 2.0)
        } else if left_x >= viewport.x + 8.0 {
            (left_x, submenu_y - 2.0)
        } else {
            (viewport.x + 8.0, menu_rect.bottom() - sub_h)
        };
        let sub_y = sub_top
            .min((viewport.bottom() - 8.0 - sub_h).max(viewport.y + 8.0))
            .max(viewport.y + 8.0);
        let sub_rect = FlowRect::new(sub_x, sub_y, sub_w, sub_h);
        submenu_rect = Some((sub_rect, hits.len()));
        prims.push(DatabasePrim::Quad {
            rect: sub_rect,
            fill: Some(ctx.palette.panel),
            border: Some(ctx.palette.border),
            radius: 8.0,
            dashed: false,
        });
        let mut sy = sub_rect.y + pad;
        for (label, icon, active, kind) in items {
            let item_rect = FlowRect::new(sub_rect.x + pad, sy, (sub_w - 2.0 * pad).max(1.0), 26.0);
            if active {
                prims.push(DatabasePrim::Quad {
                    rect: item_rect,
                    fill: Some(ctx.palette.hover),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            let ink = if active {
                ctx.palette.brand
            } else {
                ctx.palette.icon
            };
            if format_open {
                prims.push(ctx.single_line_clipped(
                    icon,
                    InlineStyle::new(FONT_SANS, 14.0, 500.0, ink),
                    item_rect.x + 6.0,
                    item_rect.y,
                    16.0,
                    26.0,
                    InlineAlign::Left,
                ));
            } else {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(item_rect.x + 6.0, item_rect.y + 6.0, 14.0, 14.0),
                    icon: IconPaint::named(icon),
                    color: ink,
                });
            }
            prims.push(ctx.single_line_clipped(
                label,
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px + 1.0,
                    if active { 500.0 } else { 400.0 },
                    if active {
                        ctx.palette.brand
                    } else {
                        ctx.palette.text_primary
                    },
                ),
                item_rect.x + 26.0,
                item_rect.y,
                (item_rect.w - 32.0).max(1.0),
                26.0,
                InlineAlign::Left,
            ));
            hits.push(DatabaseAuthoringHit {
                rect: item_rect,
                kind,
                scrolls_x: false,
            });
            sy += 26.0;
        }
    }

    (input_rect, submenu_rect)
}

/// Paint horizontal select / multi-select tag pills inside a Table view cell.
pub(super) fn render_table_select_pills(
    ctx: &DbRenderCtx<'_>,
    col: &ResolvedTableCol<'_>,
    cell_val: Option<&DatabaseCellValue>,
    cell_rect: FlowRect,
    inner_x: f32,
    inner_w: f32,
    prims: &mut Vec<DatabasePrim>,
) {
    let ids = cell_val
        .map(DatabaseCellValue::as_string_list)
        .unwrap_or_default();
    let options = col
        .schema
        .map(DatabaseColumn::select_options)
        .unwrap_or_default();
    let mut px_cursor = inner_x;
    for opt_id in ids {
        let (label, color) = options
            .iter()
            .find(|o| o.id == opt_id || o.value == opt_id)
            .map_or((opt_id.as_str(), "var(--affine-tag-gray)"), |o| {
                (o.value.as_str(), o.color.as_str())
            });
        let (bg, ink) = resolve_tag_color(color, ctx.theme);
        let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
        let max_text_w = (inner_w - 12.0).max(1.0);
        let (_, measured) = ctx.truncate_text(label, style, max_text_w, 20.0);
        let pill_w = (measured.content_width().ceil() + 12.0).min(inner_w);
        if px_cursor + pill_w > cell_rect.right() - 6.0 && px_cursor > inner_x {
            break;
        }
        let pill_rect = FlowRect::new(px_cursor, cell_rect.y + 7.0, pill_w, 20.0);
        prims.push(DatabasePrim::Quad {
            rect: pill_rect,
            fill: Some(bg),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: pill_rect.x + 6.0,
            y: pill_rect.y,
            layout: measured,
            clip: Some(FlowRect::new(
                pill_rect.x + 4.0,
                pill_rect.y,
                (pill_rect.w - 8.0).max(1.0),
                20.0,
            )),
        });
        px_cursor += pill_w + 4.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_menu_move_and_hide_icons_are_non_empty_valid_svgs() {
        let icons = [
            (
                "MoveLeft",
                IconPaint::from_def(&ui_tokens::icons::MOVE_LEFT),
            ),
            (
                "MoveRight",
                IconPaint::from_def(&ui_tokens::icons::MOVE_RIGHT),
            ),
            ("Hide", IconPaint::from_def(&ui_tokens::icons::INVISIBLE)),
        ];
        for (action, icon) in icons {
            let svg = icon.svg_str();
            assert!(!svg.is_empty(), "{action} icon svg must not be empty");
            assert!(svg.starts_with("<svg "), "{action} svg: {svg}");
            assert!(svg.ends_with("</svg>"), "{action} svg: {svg}");
            assert!(svg.contains("<path "), "{action} svg missing path: {svg}");
            assert!(!svg.contains("currentColor"), "{action} svg: {svg}");
        }
    }
}

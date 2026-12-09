//! Column schema lifecycle UI & operations for `affine:database`:
//! column type metadata, screen-space column header action menu popover (rename, type switcher,
//! move left/right, hide, insert left/right, delete), and column resize/reorder helpers.

mod menu;

pub use menu::column_menu_scroll_limit;
pub(super) use menu::{measure_column_menu_size, render_column_menu_at, render_table_select_pills};

use blocksuite_playground_doc::{
    read::{DatabaseColumn, DatabaseData, DatabaseView},
    schema::DatabaseColumnSpec,
    session::PageDocSession,
};
use serde_json::json;

use super::{
    ColumnAction, NumberFormat,
    authoring::{ColumnMenuState, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    authoring_id, column_icon_name,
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
    let id = authoring_id::fresh_database_id(page, data, "col");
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

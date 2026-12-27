//! Column schema lifecycle UI & operations for `affine:database`:
//! column type metadata, screen-space column header action menu popover (rename, type switcher,
//! move left/right, hide, insert left/right, delete), and column resize/reorder helpers.

mod menu;
mod number_format_menu;

pub(super) use super::view_tabs::active_render_view;
pub use menu::column_menu_scroll_limit;
pub(super) use menu::{measure_column_menu_size, render_column_menu_at, render_table_select_pills};

use std::{collections::HashMap, rc::Rc};

use blocksuite_playground_doc::{
    read::{DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseView},
    schema::{DatabaseColumnSpec, default_database_column_width},
    session::PageDocSession,
};
use serde_json::json;

use crate::{
    block_flow::{InlineLayout, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    ColumnAction, NumberFormat,
    authoring::{ColumnMenuState, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    authoring_id, column_icon_name,
    format::{
        MAX_NUMBER_DECIMALS, effective_number_column_decimals, format_database_number, isolate_ltr,
    },
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
};

/// One visible Table column resolved from `view.columns` and schema fallback.
pub(super) struct ResolvedTableCol<'a> {
    pub id: String,
    /// `None`: a title column without a name, shown as `Title`.
    pub name: Option<String>,
    pub col_type: String,
    pub width: f32,
    pub schema: Option<&'a DatabaseColumn>,
}

/// The title property that a view names: `header.titleColumn`, or the `card.titleColumnId` of a
/// Calendar view.
fn named_title_col_id(view: &DatabaseView) -> Option<&str> {
    view.header
        .as_ref()
        .and_then(|h| h.title_column.as_deref())
        .or_else(|| {
            view.card
                .as_ref()
                .and_then(|c| c.title_column_id.as_deref())
        })
        .filter(|id| !id.is_empty())
}

pub(super) fn has_title_column(data: &DatabaseData, view: &DatabaseView) -> bool {
    named_title_col_id(view).is_some()
        || data.columns.iter().any(|c| c.column_type == "title")
        || data.columns.is_empty()
}

/// Single-source implicit title column ID for a view (the title property that the view names ->
/// first `title` schema column -> fallback `"title"`).
pub(super) fn implicit_title_col_id<'a>(data: &'a DatabaseData, view: &'a DatabaseView) -> &'a str {
    named_title_col_id(view)
        .or_else(|| {
            data.columns
                .iter()
                .find(|c| c.column_type == "title")
                .map(|c| c.id.as_str())
        })
        .unwrap_or("title")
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
    let title_col_id = has_title_column(data, view).then(|| implicit_title_col_id(data, view));
    let title_in_view = title_col_id.is_some_and(|id| view.columns.iter().any(|c| c.id == id));

    let push_title_col = |result: &mut Vec<ResolvedTableCol<'a>>, title_col_id: &str| {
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
            let default_w = f32::from(default_database_column_width(&col_type));
            let title_w = title_view_col
                .and_then(|c| c.width)
                .filter(|w| w.is_finite() && *w > 0.0)
                .map_or(default_w, |w| w as f32);
            result.push(ResolvedTableCol {
                id: title_col_id.to_string(),
                name: title_schema
                    .map(|c| c.name.clone())
                    .filter(|n| !n.is_empty()),
                col_type,
                width: title_w.round(),
                schema: title_schema,
            });
        }
    };

    if let Some(title_col_id) = title_col_id.filter(|_| !title_in_view) {
        push_title_col(&mut result, title_col_id);
    }

    let mut seen: Vec<String> = result.iter().map(|c| c.id.clone()).collect();
    for vc in &view.columns {
        if seen.contains(&vc.id) || vc.id == "type" {
            continue;
        }
        seen.push(vc.id.clone());
        if title_col_id == Some(vc.id.as_str()) {
            push_title_col(&mut result, &vc.id);
            continue;
        }
        if vc.hide == Some(true) {
            continue;
        }
        let Some(schema) = data.columns.iter().find(|c| c.id == vc.id) else {
            continue;
        };
        let w = vc.width.filter(|w| w.is_finite() && *w > 0.0).map_or_else(
            || f32::from(default_database_column_width(&schema.column_type)),
            |w| w as f32,
        );
        result.push(ResolvedTableCol {
            id: schema.id.clone(),
            name: Some(schema.name.clone()),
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
            name: Some(schema.name.clone()),
            col_type: schema.column_type.clone(),
            width: f32::from(default_database_column_width(&schema.column_type)),
            schema: Some(schema),
        });
    }
    result
}

/// Order of properties in view settings, including hidden columns, aligned with table column order
/// (pins implicit `title` first only when absent from `view.columns`).
pub(super) fn ordered_properties<'a>(
    data: &'a DatabaseData,
    view: &DatabaseView,
) -> Vec<&'a DatabaseColumn> {
    let mut columns: Vec<_> = data.columns.iter().filter(|col| col.id != "type").collect();
    let title_col_id = implicit_title_col_id(data, view);
    let pin_implicit_title = !view.columns.iter().any(|entry| entry.id == title_col_id);
    columns.sort_by_cached_key(|col| {
        (
            pin_implicit_title && col.id != title_col_id,
            view.columns
                .iter()
                .position(|entry| entry.id == col.id)
                .unwrap_or(usize::MAX),
        )
    });
    columns
}

/// The index space of `doc::reorder_database_view_column`: `view.columns`, an omitted implicit
/// non-schema `title` column at index `0`, then any remaining `data.columns` in schema order.
pub fn stored_column_order<'a>(data: &'a DatabaseData, view: &'a DatabaseView) -> Vec<&'a str> {
    let mut ordered: Vec<_> = view.columns.iter().map(|col| col.id.as_str()).collect();
    if let Some(tid) = omitted_implicit_title_id(data, view)
        && !data.columns.iter().any(|col| col.id == tid)
    {
        ordered.insert(0, tid);
    }
    for col in &data.columns {
        if !ordered.contains(&col.id.as_str()) {
            ordered.push(&col.id);
        }
    }
    ordered
}

fn omitted_implicit_title_id<'a>(
    data: &'a DatabaseData,
    view: &'a DatabaseView,
) -> Option<&'a str> {
    has_title_column(data, view)
        .then(|| implicit_title_col_id(data, view))
        .filter(|id| !view.columns.iter().any(|vc| vc.id == *id))
}

/// Canonical `0.27.5` column types selectable from the column type switcher.
pub const COLUMN_TYPES: [(&str, Key); 10] = [
    ("title", Key::EditorDatabaseColumnTypeTitle),
    ("checkbox", Key::EditorDatabaseColumnTypeCheckbox),
    ("date", Key::EditorDatabaseColumnTypeDate),
    ("multi-select", Key::EditorDatabaseColumnTypeMultiSelect),
    ("number", Key::EditorDatabaseColumnTypeNumber),
    ("progress", Key::EditorDatabaseColumnTypeProgress),
    ("select", Key::EditorDatabaseColumnTypeSelect),
    ("link", Key::EditorDatabaseColumnTypeLink),
    ("rich-text", Key::EditorDatabaseColumnTypeText),
    ("created-time", Key::EditorDatabaseColumnTypeCreatedTime),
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
pub fn column_type_label(col_type: &str) -> Key {
    COLUMN_TYPES
        .iter()
        .find(|(id, _)| *id == col_type)
        .map_or(Key::EditorDatabaseColumnTypeText, |(_, label)| *label)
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

/// Next unique column name matching BlockSuite `newPropertyName(prefix)`:
/// `"Column"`, then `"Column 2"`, `"Column 3"`, ...
pub(super) fn next_column_name(data: &DatabaseData, prefix: &str) -> String {
    let mut i = 1usize;
    loop {
        let candidate = if i == 1 {
            prefix.to_string()
        } else {
            format!("{prefix} {i}")
        };
        if !data.columns.iter().any(|col| col.name == candidate) {
            return candidate;
        }
        i += 1;
    }
}

fn effective_stored_order<'a>(
    data: &'a DatabaseData,
    view: &'a DatabaseView,
) -> (Vec<&'a str>, Option<&'a str>) {
    let materialize_title_id = omitted_implicit_title_id(data, view);
    let mut ordered = stored_column_order(data, view);
    if let Some(tid) = materialize_title_id {
        ordered.retain(|id| *id != tid);
        ordered.insert(0, tid);
    }
    (ordered, materialize_title_id)
}

/// Apply a column insertion to the left or right of `anchor_col_id` in one undo step.
/// Returns `Ok(Some((new_col_id, new_col_name)))` when committed so the caller can open
/// the new column's rename menu.
#[allow(clippy::too_many_arguments)]
pub(super) fn insert_column_relative(
    page: &mut PageDocSession,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    anchor_col_id: &str,
    right: bool,
    now_ms: u64,
) -> blocksuite_playground_doc::DocResult<Option<(String, String)>> {
    let schema_index = data.columns.iter().position(|col| col.id == anchor_col_id);
    if schema_index.is_none() && anchor_col_id != implicit_title_col_id(data, view) {
        return Ok(None);
    }
    let (ordered, materialize_title_id) = effective_stored_order(data, view);
    let Some(anchor_index) = ordered.iter().position(|id| *id == anchor_col_id) else {
        return Ok(None);
    };
    let to_index = anchor_index + usize::from(right);
    let schema_insert_index = schema_index.map_or(Some(0), |idx| Some(idx + usize::from(right)));
    let id = authoring_id::fresh_database_id(page, data, "col");
    let name = next_column_name(data, "Column");
    let spec = make_new_column_spec(id.clone(), name.clone(), "multi-select");
    let commit = page.structural_edit(now_ms, |page| {
        if let Some(tid) = materialize_title_id {
            page.reorder_database_view_column(block_id, &view.id, tid, 0, now_ms)?;
        }
        page.add_database_column(block_id, Some(&view.id), spec, schema_insert_index, now_ms)?;
        page.reorder_database_view_column(block_id, &view.id, &id, to_index, now_ms)?;
        Ok(())
    })?;
    Ok(commit.map(|_| (id, name)))
}

/// Move `col_id` one visible column left or right in `view.columns`, skipping hidden columns.
pub(super) fn move_column_relative(
    page: &mut PageDocSession,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    col_id: &str,
    move_right: bool,
    now_ms: u64,
) -> blocksuite_playground_doc::DocResult<bool> {
    let visible = resolve_visible_columns(view, data);
    let Some(vis_idx) = visible.iter().position(|c| c.id == col_id) else {
        return Ok(false);
    };
    let adj_vis_idx = if move_right {
        vis_idx + 1
    } else if vis_idx > 0 {
        vis_idx - 1
    } else {
        return Ok(false);
    };
    let Some(adj_col) = visible.get(adj_vis_idx) else {
        return Ok(false);
    };
    let (ordered, materialize_title_id) = effective_stored_order(data, view);
    let Some(to_index) = ordered.iter().position(|id| *id == adj_col.id) else {
        return Ok(false);
    };
    let commit = page.structural_edit(now_ms, |page| {
        if let Some(tid) = materialize_title_id {
            page.reorder_database_view_column(block_id, &view.id, tid, 0, now_ms)?;
        }
        page.reorder_database_view_column(block_id, &view.id, col_id, to_index, now_ms)?;
        Ok(())
    })?;
    Ok(commit.is_some())
}

/// Visit each select or multi-select option key in `cell_val` in the exact order and semantics of
/// `DatabaseCellValue::as_string_list`, without allocating a `Vec<String>`.
///
/// Stops early when `visit` returns `false`.
pub(super) fn for_each_select_cell_id<'a>(
    cell_val: &'a DatabaseCellValue,
    mut visit: impl FnMut(&'a str) -> bool,
) {
    match cell_val {
        DatabaseCellValue::MultiSelect(items) => {
            for item in items {
                if !visit(item.as_str()) {
                    break;
                }
            }
        }
        DatabaseCellValue::Text(s) if !s.is_empty() => {
            let _ = visit(s.as_str());
        }
        DatabaseCellValue::Json(serde_json::Value::Array(items)) => {
            for item in items {
                if let Some(s) = item.as_str()
                    && !visit(s)
                {
                    break;
                }
            }
        }
        _ => {}
    }
}

struct CachedSelectOption<'a> {
    value: &'a str,
    bg: ui::Hsla,
    ink: ui::Hsla,
}

/// Per-column select/multi-select option lookup and pill layout cache scoped to one view render.
pub(super) struct SelectColumnStyleCache<'a> {
    options: Vec<CachedSelectOption<'a>>,
    index_by_key: HashMap<&'a str, usize>,
    orphan_colors: (ui::Hsla, ui::Hsla),
    layout_width_bits: Option<u32>,
    option_layouts: Vec<Option<(Rc<InlineLayout>, f32)>>,
    orphan_layouts: HashMap<&'a str, (Rc<InlineLayout>, f32)>,
}

impl<'a> SelectColumnStyleCache<'a> {
    /// Build a frame-local option table and color map for `col` under `theme`.
    pub(super) fn new(col: Option<&'a DatabaseColumn>, theme: PlaygroundTheme) -> Self {
        let orphan_colors = resolve_tag_color("var(--affine-tag-gray)", theme);
        let Some(items) = col
            .and_then(|c| c.data.get("options"))
            .and_then(serde_json::Value::as_array)
        else {
            return Self {
                options: Vec::new(),
                index_by_key: HashMap::new(),
                orphan_colors,
                layout_width_bits: None,
                option_layouts: Vec::new(),
                orphan_layouts: HashMap::new(),
            };
        };
        let mut options = Vec::with_capacity(items.len());
        let mut index_by_key = HashMap::with_capacity(items.len() * 2);
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let value = obj
                .get("value")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let color = obj
                .get("color")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("var(--affine-tag-gray)");
            let (bg, ink) = resolve_tag_color(color, theme);
            let idx = options.len();
            options.push(CachedSelectOption { value, bg, ink });
            index_by_key.entry(id).or_insert(idx);
            index_by_key.entry(value).or_insert(idx);
        }
        Self {
            options,
            index_by_key,
            orphan_colors,
            layout_width_bits: None,
            option_layouts: Vec::new(),
            orphan_layouts: HashMap::new(),
        }
    }

    /// Resolve `(bg, layout, pill_w)` for `opt_id` inside `inner_w`, reusing the cached layout
    /// while `max_text_w = (inner_w - 12.0).max(1.0)` stays unchanged.
    pub(super) fn measure_pill(
        &mut self,
        ctx: &DbRenderCtx<'_>,
        opt_id: &'a str,
        inner_w: f32,
    ) -> (ui::Hsla, Rc<InlineLayout>, f32) {
        let max_text_w = (inner_w - 12.0).max(1.0);
        let width_bits = max_text_w.to_bits();
        if self.layout_width_bits != Some(width_bits) {
            self.option_layouts.fill(None);
            self.orphan_layouts.clear();
            self.layout_width_bits = Some(width_bits);
        }
        if let Some(&idx) = self.index_by_key.get(opt_id)
            && let Some(opt) = self.options.get(idx)
        {
            if self.option_layouts.len() < self.options.len() {
                self.option_layouts.resize_with(self.options.len(), || None);
            }
            if let Some(slot) = self.option_layouts.get_mut(idx) {
                if let Some((layout, raw_pill_w)) = slot {
                    return (opt.bg, Rc::clone(layout), raw_pill_w.min(inner_w));
                }
                let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, opt.ink);
                let (_, layout) = ctx.truncate_text(opt.value, style, max_text_w, 20.0);
                let raw_pill_w = layout.content_width().ceil() + 12.0;
                *slot = Some((Rc::clone(&layout), raw_pill_w));
                return (opt.bg, layout, raw_pill_w.min(inner_w));
            }
        }
        let (bg, ink) = self.orphan_colors;
        if let Some((layout, raw_pill_w)) = self.orphan_layouts.get(opt_id) {
            return (bg, Rc::clone(layout), raw_pill_w.min(inner_w));
        }
        let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
        let (_, layout) = ctx.truncate_text(opt_id, style, max_text_w, 20.0);
        let raw_pill_w = layout.content_width().ceil() + 12.0;
        self.orphan_layouts
            .insert(opt_id, (Rc::clone(&layout), raw_pill_w));
        (bg, layout, raw_pill_w.min(inner_w))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{DatabaseViewMode, RichText};
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::{block_flow::FormFactor, database::DatabaseUiState};

    #[test]
    fn for_each_select_cell_id_matches_as_string_list_across_cell_variants() {
        let cases = [
            DatabaseCellValue::Null,
            DatabaseCellValue::Bool(true),
            DatabaseCellValue::Integer(42),
            DatabaseCellValue::Number(3.5),
            DatabaseCellValue::Text(String::new()),
            DatabaseCellValue::Text("opt-1".into()),
            DatabaseCellValue::RichText(RichText {
                plain: "opt-1".into(),
                delta: vec![],
            }),
            DatabaseCellValue::MultiSelect(vec![]),
            DatabaseCellValue::MultiSelect(vec!["a".into(), String::new(), "a".into(), "b".into()]),
            DatabaseCellValue::Json(json!("opt-1")),
            DatabaseCellValue::Json(json!(null)),
            DatabaseCellValue::Json(json!([])),
            DatabaseCellValue::Json(json!(["a", null, 42, "", "a", true, "b"])),
        ];
        for val in &cases {
            let mut visited = Vec::new();
            for_each_select_cell_id(val, |id| {
                visited.push(id.to_owned());
                true
            });
            assert_eq!(visited, val.as_string_list(), "mismatch for {val:?}");

            let mut first_only = Vec::new();
            for_each_select_cell_id(val, |id| {
                first_only.push(id.to_owned());
                false
            });
            assert_eq!(
                first_only.len(),
                usize::from(!visited.is_empty()),
                "early stop failed for {val:?}"
            );
        }
    }

    #[test]
    fn select_column_style_cache_preserves_first_match_handles_orphans_and_invalidates_width() {
        let col = DatabaseColumn {
            id: "col-tags".into(),
            column_type: "multi-select".into(),
            name: "Tags".into(),
            data: json!({
                "options": [
                    { "id": "id-0", "value": "Shared", "color": "var(--affine-tag-blue)" },
                    { "id": "Shared", "value": "Second", "color": "var(--affine-tag-red)" },
                    { "id": "dup", "value": "FirstDup", "color": "var(--affine-tag-green)" },
                    { "id": "dup", "value": "SecondDup", "color": "var(--affine-tag-yellow)" },
                    { "id": "long", "value": "Very Long Option Label For Truncation Check", "color": "var(--affine-tag-purple)" }
                ]
            }),
        };
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![col.clone()],
            views: vec![],
            cells: BTreeMap::new(),
            rows: vec![],
        };
        let view = DatabaseView {
            id: "v-table".into(),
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
        let ui_state = DatabaseUiState::default();
        let titles = BTreeMap::new();
        let theme = PlaygroundTheme::Light;
        let platform = HeadlessPlatform::new(800, 600, 1.0);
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
                let ctx = DbRenderCtx {
                    cell_cache: None,
                    data: &data,
                    view: &view,
                    rows: &[],
                    selectable_rows: &[],
                    ui_state: &ui_state,
                    theme,
                    palette: theme.palette(),
                    direction: Direction::Ltr,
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
                let mut cache = SelectColumnStyleCache::new(Some(&col), theme);
                let (blue_bg, _) = resolve_tag_color("var(--affine-tag-blue)", theme);
                let (green_bg, _) = resolve_tag_color("var(--affine-tag-green)", theme);
                let (gray_bg, _) = resolve_tag_color("var(--affine-tag-gray)", theme);

                // Value/ID collision resolves to the smallest option index (idx 0, blue).
                let (shared_bg, shared_l1, shared_w1) = cache.measure_pill(&ctx, "Shared", 220.0);
                let (shared_by_id_bg, shared_l2, shared_w2) =
                    cache.measure_pill(&ctx, "id-0", 220.0);
                assert_eq!(shared_bg, blue_bg);
                assert_eq!(shared_by_id_bg, blue_bg);
                assert!(Rc::ptr_eq(&shared_l1, &shared_l2));
                assert_eq!(shared_w1, shared_w2);

                // Duplicate ID resolves to the first option (idx 2, green).
                let (dup_bg, _, _) = cache.measure_pill(&ctx, "dup", 220.0);
                assert_eq!(dup_bg, green_bg);

                // Orphan tag uses gray palette and reuses its cached layout at the same width.
                let (orphan_bg, orphan_l1, orphan_w1) =
                    cache.measure_pill(&ctx, "Orphan Label Long Enough To Truncate", 220.0);
                let (_, orphan_l2, orphan_w2) =
                    cache.measure_pill(&ctx, "Orphan Label Long Enough To Truncate", 220.0);
                assert_eq!(orphan_bg, gray_bg);
                assert!(Rc::ptr_eq(&orphan_l1, &orphan_l2));
                assert_eq!(orphan_w1, orphan_w2);

                // Changing `max_text_w` invalidates cached layouts for both known and orphan pills.
                let (_, long_wide, long_wide_w) = cache.measure_pill(&ctx, "long", 280.0);
                let (_, long_narrow, long_narrow_w) = cache.measure_pill(&ctx, "long", 60.0);
                assert!(!Rc::ptr_eq(&long_wide, &long_narrow));
                assert!(long_narrow_w <= 60.0);
                assert!(long_narrow_w < long_wide_w);

                let (_, orphan_narrow, orphan_narrow_w) =
                    cache.measure_pill(&ctx, "Orphan Label Long Enough To Truncate", 60.0);
                assert!(!Rc::ptr_eq(&orphan_l1, &orphan_narrow));
                assert!(orphan_narrow_w <= 60.0);
                assert!(orphan_narrow_w < orphan_w1);
            })
            .expect("update window");
        });
    }

    #[test]
    fn column_types_and_next_column_name_match_js_order_and_naming() {
        let ids: Vec<&str> = COLUMN_TYPES.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids,
            vec![
                "title",
                "checkbox",
                "date",
                "multi-select",
                "number",
                "progress",
                "select",
                "link",
                "rich-text",
                "created-time",
            ]
        );
        assert_eq!(column_type_label("link"), Key::EditorDatabaseColumnTypeLink);
        assert_eq!(
            column_type_label("created-time"),
            Key::EditorDatabaseColumnTypeCreatedTime
        );

        let make_col = |id: &str, name: &str| DatabaseColumn {
            id: id.into(),
            column_type: "multi-select".into(),
            name: name.into(),
            data: json!({}),
        };
        let cases = [
            (vec![make_col("t", "Title")], "Column"),
            (
                vec![make_col("t", "Title"), make_col("c1", "Column")],
                "Column 2",
            ),
            (
                vec![
                    make_col("t", "Title"),
                    make_col("c1", "Column"),
                    make_col("c2", "Column 2"),
                ],
                "Column 3",
            ),
            (
                vec![make_col("t", "Title"), make_col("c2", "Column 2")],
                "Column",
            ),
        ];
        for (cols, expected) in cases {
            let data = DatabaseData {
                title: RichText::default(),
                columns: cols,
                views: vec![],
                cells: BTreeMap::new(),
                rows: vec![],
            };
            assert_eq!(next_column_name(&data, "Column"), expected);
        }
    }

    #[test]
    fn resolve_visible_columns_follows_stored_order_when_title_is_present() {
        use blocksuite_playground_doc::read::DatabaseViewColumn;
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![
                DatabaseColumn {
                    id: "col-title".into(),
                    column_type: "title".into(),
                    name: String::new(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-left".into(),
                    column_type: "multi-select".into(),
                    name: "Column".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells: BTreeMap::new(),
            rows: vec![],
        };
        let make_view = |cols: Vec<DatabaseViewColumn>| DatabaseView {
            id: "v-table".into(),
            name: "Table".into(),
            mode: DatabaseViewMode::Table,
            columns: cols,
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
        let vc = |id: &str| DatabaseViewColumn {
            id: id.into(),
            width: None,
            hide: None,
            stat_calc_type: None,
        };
        // Explicit title position in view.columns is respected (not forced to index 0).
        let stored_view = make_view(vec![vc("col-left"), vc("col-title"), vc("col-tags")]);
        let stored_left = resolve_visible_columns(&stored_view, &data);
        assert_eq!(
            stored_left
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["col-left", "col-title", "col-tags"]
        );
        // Legacy view.columns omitting title keeps title first.
        let omitted_view = make_view(vec![vc("col-tags"), vc("col-left")]);
        let omitted_title = resolve_visible_columns(&omitted_view, &data);
        assert_eq!(
            omitted_title
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["col-title", "col-tags", "col-left"]
        );
        // ordered_properties matches table header order in both stored and legacy omitted cases.
        assert_eq!(
            ordered_properties(&data, &stored_view)
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["col-left", "col-title", "col-tags"]
        );
        assert_eq!(
            ordered_properties(&data, &omitted_view)
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["col-title", "col-tags", "col-left"]
        );
    }

    #[test]
    fn resolve_visible_columns_preserves_legacy_stored_widths_and_falls_back_on_invalid() {
        use blocksuite_playground_doc::read::DatabaseViewColumn;
        let cases = [
            ("checkbox", Some(20.0), 20.0),
            ("checkbox", Some(34.0), 34.0),
            ("checkbox", Some(65.0), 65.0),
            ("checkbox", None, 180.0),
            ("checkbox", Some(0.0), 180.0),
            ("checkbox", Some(f64::NAN), 180.0),
            ("title", Some(65.0), 65.0),
            ("title", Some(140.0), 140.0),
            ("title", None, 260.0),
            ("title", Some(-10.0), 260.0),
            ("rich-text", Some(65.0), 65.0),
            ("select", Some(65.0), 65.0),
            ("multi-select", Some(80.0), 80.0),
            ("number", Some(65.0), 65.0),
            ("date", Some(65.0), 65.0),
            ("progress", Some(65.0), 65.0),
            ("link", Some(65.0), 65.0),
            ("created-time", Some(65.0), 65.0),
            ("rich-text", Some(125.0), 125.0),
            ("rich-text", Some(f64::INFINITY), 180.0),
        ];
        for (col_type, stored_w, expected_w) in cases {
            let col_id = format!("col-{col_type}");
            let data = DatabaseData {
                title: RichText::default(),
                columns: vec![DatabaseColumn {
                    id: col_id.clone(),
                    column_type: col_type.into(),
                    name: col_type.into(),
                    data: json!({}),
                }],
                views: vec![],
                cells: BTreeMap::new(),
                rows: vec![],
            };
            let view = DatabaseView {
                id: "v-table".into(),
                name: "Table".into(),
                mode: DatabaseViewMode::Table,
                columns: vec![DatabaseViewColumn {
                    id: col_id.clone(),
                    width: stored_w,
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
            };
            let resolved = resolve_visible_columns(&view, &data);
            let col = resolved
                .iter()
                .find(|c| c.id == col_id)
                .expect("resolved column");
            assert_eq!(
                col.width, expected_w,
                "col_type={col_type} stored_w={stored_w:?}"
            );
        }

        // Round-trip: legacy 65px normal column and 34px checkbox column read back as-is,
        // then clamp to 100px / 34px once persisted via set_database_view_column_width.
        use blocksuite_playground_doc::schema::{BlockSpec, DatabaseSpec, DatabaseViewSpec};
        let mut page = PageDocSession::new("db-legacy-min-width", 1).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Legacy Widths".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "db1",
            BlockSpec::Database(DatabaseSpec {
                title: "Legacy".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "c-note".into(),
                        column_type: "rich-text".into(),
                        name: "Note".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-check".into(),
                        column_type: "checkbox".into(),
                        name: "Flag".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "columns": [
                            { "id": "c-note", "width": 65 },
                            { "id": "c-check", "width": 34 }
                        ]
                    }),
                }],
                cells: BTreeMap::new(),
            }),
            Some("root"),
            None,
            2,
        )
        .unwrap();
        let read_widths = |p: &PageDocSession| {
            let snap = p.read_page_snapshot().unwrap();
            let blocksuite_playground_doc::read::BlockContent::Database(db) =
                &snap.block("db1").unwrap().content
            else {
                panic!("expected database block");
            };
            let resolved = resolve_visible_columns(&db.views[0], db);
            (
                resolved.iter().find(|c| c.id == "c-note").unwrap().width,
                resolved.iter().find(|c| c.id == "c-check").unwrap().width,
            )
        };
        assert_eq!(read_widths(&page), (65.0, 34.0));
        page.set_database_view_column_width("db1", "v-table", "c-note", 50.0, 3)
            .unwrap()
            .unwrap();
        page.set_database_view_column_width("db1", "v-table", "c-check", 20.0, 4)
            .unwrap();
        assert_eq!(read_widths(&page), (100.0, 34.0));
    }
}

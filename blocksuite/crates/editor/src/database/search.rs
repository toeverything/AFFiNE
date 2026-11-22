//! Toolbar `Search` (`0.27.5` `data-view` quick search): case-insensitive substring matching of
//! a row's displayed values, and the search field popover. The query is view state only.

use std::collections::{BTreeMap, HashMap, HashSet};

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseData, DatabaseRow};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseViewAction, format_database_progress,
    format_number_cell,
    render::{DatabasePrim, DbRenderCtx},
    resolve_rich_text_plain,
};

const FIELD_H: f32 = 28.0;
const PAD: f32 = 8.0;

/// Whether `row` shows `query` (case-insensitive) in its title or in the displayed value of a
/// text, number, progress, select, or link cell. Numbers match as the column formats them. An
/// empty query matches every row. To test many rows, build one [`RowSearch`].
pub fn row_matches_search(
    data: &DatabaseData,
    row: &DatabaseRow,
    query: &str,
    page_titles: &BTreeMap<String, String>,
) -> bool {
    RowSearch::new(data, query, page_titles).is_none_or(|mut search| search.matches(row))
}

/// How a column shows the query, prepared once per search.
enum ColumnMatch<'a> {
    /// `select` / `multi-select`: the ids of the options whose label shows the query. The first
    /// option of an id gives its label.
    Options(HashSet<&'a str>),
    /// `number`, formatted with the column data.
    Number(&'a serde_json::Value),
    Progress,
    /// `checkbox`, `date`, and `created-time` never match.
    Never,
    Text,
}

/// The lowercase query and a scratch buffer to lower ASCII values into.
struct Needle {
    lower: String,
    scratch: String,
}

impl Needle {
    /// Whether lowercase `text` contains the query.
    fn shows(&mut self, text: &str) -> bool {
        if !text.is_ascii() {
            return text.to_lowercase().contains(&self.lower);
        }
        self.scratch.clear();
        self.scratch.push_str(text);
        self.scratch.make_ascii_lowercase();
        self.scratch.contains(&self.lower)
    }
}

/// The toolbar search of [`row_matches_search`] for many rows. It lowers the query once, decodes
/// the options of each select column once, and reads the cells of a row with one map range.
pub(super) struct RowSearch<'a> {
    data: &'a DatabaseData,
    page_titles: &'a BTreeMap<String, String>,
    needle: Needle,
    columns: HashMap<&'a str, Vec<ColumnMatch<'a>>>,
}

impl<'a> RowSearch<'a> {
    /// `None` when the trimmed `query` is empty: every row matches.
    pub(super) fn new(
        data: &'a DatabaseData,
        query: &str,
        page_titles: &'a BTreeMap<String, String>,
    ) -> Option<Self> {
        let lower = query.trim().to_lowercase();
        if lower.is_empty() {
            return None;
        }
        let mut needle = Needle {
            lower,
            scratch: String::new(),
        };
        let mut columns: HashMap<&str, Vec<ColumnMatch>> = HashMap::new();
        for col in &data.columns {
            let plan = match col.column_type.as_str() {
                "select" | "multi-select" => {
                    let mut labels: HashMap<&str, &str> = HashMap::new();
                    let options = col.data.get("options").and_then(|o| o.as_array());
                    for option in options.into_iter().flatten() {
                        let Some(id) = option.get("id").and_then(|id| id.as_str()) else {
                            continue;
                        };
                        let label = option.get("value").and_then(|v| v.as_str());
                        labels.entry(id).or_insert(label.unwrap_or_default());
                    }
                    ColumnMatch::Options(
                        labels
                            .into_iter()
                            .filter(|&(_, label)| needle.shows(label))
                            .map(|(id, _)| id)
                            .collect(),
                    )
                }
                "number" => ColumnMatch::Number(&col.data),
                "progress" => ColumnMatch::Progress,
                "checkbox" | "date" | "created-time" => ColumnMatch::Never,
                _ => ColumnMatch::Text,
            };
            columns.entry(col.id.as_str()).or_default().push(plan);
        }
        Some(Self {
            data,
            page_titles,
            needle,
            columns,
        })
    }

    /// Whether `row` shows the query in its title or in a cell of a known column.
    pub(super) fn matches(&mut self, row: &DatabaseRow) -> bool {
        if self
            .needle
            .shows(&resolve_rich_text_plain(&row.title, self.page_titles))
        {
            return true;
        }
        let cells = self
            .data
            .cells
            .range((row.row_id.clone(), String::new())..)
            .take_while(|((row_id, _), _)| *row_id == row.row_id);
        for ((_, column_id), value) in cells {
            let Some(plans) = self.columns.get(column_id.as_str()) else {
                continue;
            };
            for plan in plans {
                if cell_shows(&mut self.needle, self.page_titles, plan, value) {
                    return true;
                }
            }
        }
        false
    }
}

fn cell_shows(
    needle: &mut Needle,
    page_titles: &BTreeMap<String, String>,
    plan: &ColumnMatch<'_>,
    value: &DatabaseCellValue,
) -> bool {
    match (plan, value) {
        (ColumnMatch::Options(shown), DatabaseCellValue::MultiSelect(ids)) => {
            ids.iter().any(|id| shown.contains(id.as_str()))
        }
        (ColumnMatch::Options(shown), DatabaseCellValue::Text(id)) => shown.contains(id.as_str()),
        (ColumnMatch::Number(format), v) => v
            .as_f64()
            .is_some_and(|n| needle.shows(&format_number_cell(n, format))),
        (ColumnMatch::Progress, v) => v
            .as_i64()
            .is_some_and(|n| needle.shows(&format_database_progress(n).1)),
        (ColumnMatch::Never, _) => false,
        (_, DatabaseCellValue::RichText(rt)) => {
            needle.shows(&resolve_rich_text_plain(rt, page_titles))
        }
        (_, DatabaseCellValue::Text(s)) => needle.shows(s),
        _ => false,
    }
}

pub(super) fn measure_search_panel() -> (f32, f32) {
    (260.0, FIELD_H + 2.0 * PAD)
}

/// Paint the open search field popover at `rect` (screen space). Returns the rect of its text
/// field.
pub(super) fn render_search_panel_at(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> FlowRect {
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let clear_w = 24.0;
    let field = FlowRect::new(
        rect.x + PAD,
        rect.y + PAD,
        rect.w - 2.0 * PAD - clear_w - 4.0,
        FIELD_H,
    );
    prims.push(DatabasePrim::Quad {
        rect: field,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.brand),
        radius: 4.0,
        dashed: false,
    });
    if ctx.ui_state.search_query.is_empty() {
        prims.push(ctx.single_line_clipped(
            "Search…",
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                ctx.palette.placeholder,
            ),
            field.x + 8.0,
            field.y,
            field.w - 16.0,
            FIELD_H,
            InlineAlign::Left,
        ));
    }
    let clear = FlowRect::new(
        field.right() + 4.0,
        field.y + (FIELD_H - clear_w) * 0.5,
        clear_w,
        clear_w,
    );
    prims.push(ctx.single_line_clipped(
        "×",
        InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_base_px, 400.0, ctx.palette.icon),
        clear.x,
        clear.y,
        clear.w,
        clear.h,
        InlineAlign::Center,
    ));
    hits.push(DatabaseAuthoringHit {
        rect: clear,
        kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::ClearSearch),
        scrolls_x: false,
    });
    field
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{DatabaseColumn, RichText};

    use super::*;

    #[test]
    fn row_matches_search_reads_titles_text_formatted_numbers_progress_and_option_labels_case_insensitively()
     {
        let column = |id: &str, ty: &str, data: serde_json::Value| DatabaseColumn {
            id: id.to_string(),
            name: id.to_string(),
            column_type: ty.to_string(),
            data,
        };
        let mut data = DatabaseData {
            columns: vec![
                column("t", "rich-text", serde_json::json!({})),
                column(
                    "n",
                    "number",
                    serde_json::json!({ "format": "numberWithCommas" }),
                ),
                column(
                    "s",
                    "select",
                    serde_json::json!({ "options": [{ "id": "o1", "value": "Done", "color": "x" }] }),
                ),
                column("c", "checkbox", serde_json::json!({})),
                column("d", "number", serde_json::json!({ "decimal": 2 })),
                column("p", "progress", serde_json::json!({})),
            ],
            ..Default::default()
        };
        let row = DatabaseRow {
            row_id: "r1".into(),
            title: RichText {
                plain: "Quarterly Plan".into(),
                delta: Vec::new(),
            },
            created_at: None,
        };
        data.cells.insert(
            ("r1".into(), "t".into()),
            DatabaseCellValue::Text("Budget review".into()),
        );
        data.cells.insert(
            ("r1".into(), "n".into()),
            DatabaseCellValue::Number(12345.0),
        );
        data.cells.insert(
            ("r1".into(), "s".into()),
            DatabaseCellValue::Text("o1".into()),
        );
        data.cells
            .insert(("r1".into(), "c".into()), DatabaseCellValue::Bool(true));
        data.cells
            .insert(("r1".into(), "d".into()), DatabaseCellValue::Number(1.5));
        data.cells
            .insert(("r1".into(), "p".into()), DatabaseCellValue::Integer(40));
        let titles = BTreeMap::new();
        for (query, expected) in [
            ("", true),
            ("  ", true),
            ("quarterly", true),
            ("PLAN", true),
            ("budget", true),
            ("12,345", true),
            ("done", true),
            ("1.50", true),
            ("40%", true),
            ("o1", false),
            ("true", false),
            ("missing", false),
        ] {
            assert_eq!(
                row_matches_search(&data, &row, query, &titles),
                expected,
                "{query:?}"
            );
        }
    }

    /// The search before [`RowSearch`]: each cell looks its column up and decodes its options.
    fn reference_matches(
        data: &DatabaseData,
        row: &DatabaseRow,
        query: &str,
        page_titles: &BTreeMap<String, String>,
    ) -> bool {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        let hit = |text: &str| text.to_lowercase().contains(&needle);
        if hit(&resolve_rich_text_plain(&row.title, page_titles)) {
            return true;
        }
        data.columns.iter().any(|col| {
            let Some(value) = data.cells.get(&(row.row_id.clone(), col.id.clone())) else {
                return false;
            };
            let options = col.select_options();
            let option_label = |id: &str| {
                options
                    .iter()
                    .find(|o| o.id == id)
                    .is_some_and(|o| hit(&o.value))
            };
            match (col.column_type.as_str(), value) {
                ("select" | "multi-select", DatabaseCellValue::MultiSelect(ids)) => {
                    ids.iter().any(|id| option_label(id))
                }
                ("select" | "multi-select", DatabaseCellValue::Text(id)) => option_label(id),
                ("number", v) => v
                    .as_f64()
                    .is_some_and(|n| hit(&format_number_cell(n, &col.data))),
                ("progress", v) => v
                    .as_i64()
                    .is_some_and(|n| hit(&format_database_progress(n).1)),
                ("checkbox" | "date" | "created-time", _) => false,
                (_, DatabaseCellValue::RichText(rt)) => {
                    hit(&resolve_rich_text_plain(rt, page_titles))
                }
                (_, DatabaseCellValue::Text(s)) => hit(s),
                _ => false,
            }
        })
    }

    #[test]
    fn row_search_matches_the_reference_search_for_every_row_and_query() {
        let column = |id: &str, ty: &str, data: serde_json::Value| DatabaseColumn {
            id: id.to_string(),
            name: id.to_string(),
            column_type: ty.to_string(),
            data,
        };
        let options = serde_json::json!({ "options": [
            { "id": "o1", "value": "Done", "color": "x" },
            { "id": "o1", "value": "Shadowed", "color": "x" },
            { "id": "o2", "value": "Straße ÄÖ", "color": "x" },
            { "id": "o3" },
            "not an option"
        ] });
        let data_columns = vec![
            column("t", "rich-text", serde_json::json!({})),
            column("s", "select", options.clone()),
            column("m", "multi-select", options),
            column(
                "n",
                "number",
                serde_json::json!({ "format": "numberWithCommas" }),
            ),
            column("p", "progress", serde_json::json!({})),
            column("c", "checkbox", serde_json::json!({})),
            column("dup", "number", serde_json::json!({})),
            column("dup", "rich-text", serde_json::json!({})),
        ];
        let rich = |plain: &str| RichText {
            plain: plain.into(),
            delta: Vec::new(),
        };
        let mut data = DatabaseData {
            columns: data_columns,
            ..Default::default()
        };
        let cells: [(&str, &str, DatabaseCellValue); 13] = [
            ("r0", "t", DatabaseCellValue::Text("Budget Review".into())),
            ("r0", "s", DatabaseCellValue::Text("o1".into())),
            (
                "r1",
                "m",
                DatabaseCellValue::MultiSelect(vec!["o9".into(), "o2".into()]),
            ),
            ("r1", "n", DatabaseCellValue::Number(12345.0)),
            ("r2", "s", DatabaseCellValue::RichText(rich("Ünïcode ΣΑΣ"))),
            ("r2", "p", DatabaseCellValue::Integer(40)),
            ("r2", "c", DatabaseCellValue::Text("checked".into())),
            ("r3", "dup", DatabaseCellValue::Text("dupe text".into())),
            ("r3", "orphan", DatabaseCellValue::Text("orphan".into())),
            ("r4", "s", DatabaseCellValue::Text("o3".into())),
            ("r4", "n", DatabaseCellValue::Text("7".into())),
            ("r5", "m", DatabaseCellValue::Number(3.0)),
            ("r6", "t", DatabaseCellValue::RichText(rich("İstanbul"))),
        ];
        for (row, col, value) in cells {
            data.cells.insert((row.into(), col.into()), value);
        }
        data.rows = (0..8)
            .map(|i| DatabaseRow {
                row_id: format!("r{i}"),
                title: rich(if i == 7 { "ÉCOLE Plan" } else { "Row" }),
                created_at: None,
            })
            .collect();
        let titles = BTreeMap::new();
        let queries = [
            "",
            " ",
            "row",
            "review",
            "done",
            "shadowed",
            "o1",
            "strasse",
            "straße",
            "äö",
            "12,345",
            "40%",
            "checked",
            "dupe",
            "orphan",
            "7",
            "3",
            "σας",
            "ünï",
            "i̇stanbul",
            "istanbul",
            "école",
            "plan",
            "missing",
        ];
        let mut hits = 0;
        for query in queries {
            let mut search = RowSearch::new(&data, query, &titles);
            for row in &data.rows {
                let expected = reference_matches(&data, row, query, &titles);
                let fast = search.as_mut().is_none_or(|s| s.matches(row));
                assert_eq!(fast, expected, "{query:?} on {}", row.row_id);
                assert_eq!(row_matches_search(&data, row, query, &titles), expected);
                hits += usize::from(expected);
            }
        }
        assert!(hits > 16, "the queries hit many rows: {hits}");
    }
}

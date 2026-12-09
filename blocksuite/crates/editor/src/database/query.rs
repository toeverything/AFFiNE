//! Pure Filter and Sort evaluation for `affine:database` views, aligned with
//! `0.27.5` `core/filter/filter-fn/*.ts` and `core/sort/eval.ts`.

use std::collections::BTreeMap;

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseData, DatabaseRow};
use serde_json::Value as JsonValue;

use super::{
    resolve_rich_text_query,
    sort_key::{parse_active_sort_rules, sort_row_refs_with_rules},
};

#[cfg(test)]
pub(crate) fn eval_database_filter(
    filter: &JsonValue,
    data: &DatabaseData,
    row: &DatabaseRow,
) -> bool {
    eval_database_filter_with_titles(filter, data, row, &BTreeMap::new())
}

/// Evaluate a BlockSuite `FilterGroup` / `Filter` tree against one database row, expanding
/// `@reference` (`LinkedPage`) chips via `page_titles`.
pub fn eval_database_filter_with_titles(
    filter: &JsonValue,
    data: &DatabaseData,
    row: &DatabaseRow,
    page_titles: &BTreeMap<String, String>,
) -> bool {
    let Some(obj) = filter.as_object() else {
        return true;
    };
    match obj.get("type").and_then(JsonValue::as_str) {
        Some("group") => {
            let Some(conditions) = obj.get("conditions").and_then(JsonValue::as_array) else {
                return true;
            };
            match obj.get("op").and_then(JsonValue::as_str) {
                Some("or") => conditions
                    .iter()
                    .any(|c| eval_database_filter_with_titles(c, data, row, page_titles)),
                _ => conditions
                    .iter()
                    .all(|c| eval_database_filter_with_titles(c, data, row, page_titles)),
            }
        }
        Some("filter") => eval_single_filter(obj, data, row, page_titles),
        _ => true,
    }
}

fn cell_list_is_empty(cell: Option<&DatabaseCellValue>) -> bool {
    match cell {
        Some(DatabaseCellValue::MultiSelect(items)) => items.is_empty(),
        Some(DatabaseCellValue::Text(s)) => s.is_empty(),
        Some(DatabaseCellValue::Json(JsonValue::Array(items))) => {
            !items.iter().any(JsonValue::is_string)
        }
        _ => true,
    }
}

fn cell_list_any(cell: Option<&DatabaseCellValue>, mut pred: impl FnMut(&str) -> bool) -> bool {
    match cell {
        Some(DatabaseCellValue::MultiSelect(items)) => items.iter().any(|s| pred(s)),
        Some(DatabaseCellValue::Text(s)) if !s.is_empty() => pred(s),
        Some(DatabaseCellValue::Json(JsonValue::Array(items))) => {
            items.iter().filter_map(JsonValue::as_str).any(pred)
        }
        _ => false,
    }
}

fn cell_value_query_text(
    cell: Option<&DatabaseCellValue>,
    page_titles: &BTreeMap<String, String>,
) -> String {
    match cell {
        Some(DatabaseCellValue::Text(s)) => s.clone(),
        Some(DatabaseCellValue::RichText(rt)) => resolve_rich_text_query(rt, page_titles),
        Some(DatabaseCellValue::Bool(b)) => b.to_string(),
        Some(DatabaseCellValue::Integer(n)) => n.to_string(),
        Some(DatabaseCellValue::Number(n)) => n.to_string(),
        Some(DatabaseCellValue::MultiSelect(items)) => items.join(", "),
        _ => String::new(),
    }
}

fn eval_single_filter(
    obj: &serde_json::Map<String, JsonValue>,
    data: &DatabaseData,
    row: &DatabaseRow,
    page_titles: &BTreeMap<String, String>,
) -> bool {
    let Some(col_id) = obj
        .get("left")
        .and_then(|l| l.get("name"))
        .and_then(JsonValue::as_str)
    else {
        return true;
    };
    let Some(func) = obj.get("function").and_then(JsonValue::as_str) else {
        return true;
    };
    let arg0 = obj
        .get("args")
        .and_then(JsonValue::as_array)
        .and_then(|a| a.first())
        .and_then(|v| v.get("value"));
    let col = data.columns.iter().find(|c| c.id == col_id);
    let is_title_col = col_id == "title" || col.is_some_and(|c| c.column_type == "title");
    let cell = data.cell(&row.row_id, col_id);
    let cell_text = || {
        if is_title_col {
            resolve_rich_text_query(&row.title, page_titles)
        } else {
            cell_value_query_text(cell, page_titles)
        }
    };
    let cell_num = cell.and_then(DatabaseCellValue::as_f64);
    let cell_bool = cell.and_then(DatabaseCellValue::as_bool).unwrap_or(false);

    let select_options = || {
        col.filter(|c| matches!(c.column_type.as_str(), "select" | "multi-select"))
            .map(|c| c.select_options())
            .unwrap_or_default()
    };
    let matches_select_token =
        |col_opts: &[blocksuite_playground_doc::read::DatabaseSelectOption],
         text: &str,
         token: &str|
         -> bool {
            let opt = col_opts
                .iter()
                .find(|o| o.id == token || o.value.eq_ignore_ascii_case(token));
            let target_id = opt.map_or(token, |o| o.id.as_str());
            let target_label = opt.map(|o| o.value.as_str());
            let eq_one = |candidate: &str| {
                candidate == token
                    || candidate == target_id
                    || target_label.is_some_and(|lbl| candidate.eq_ignore_ascii_case(lbl))
            };
            eq_one(text) || cell_list_any(cell, eq_one)
        };

    fn arg_str_list(arg: Option<&JsonValue>) -> Vec<&str> {
        arg.and_then(JsonValue::as_array)
            .map(|arr| arr.iter().filter_map(JsonValue::as_str).collect())
            .unwrap_or_default()
    }

    fn arg_as_f64_or_date(arg: Option<&JsonValue>) -> Option<f64> {
        let v = arg?;
        if let Some(n) = v.as_f64() {
            return Some(n);
        }
        let s = v.as_str()?.trim();
        if let Ok(n) = s.parse::<f64>()
            && n.is_finite()
        {
            return Some(n);
        }
        super::cell_editor::parse_date_input_ms(s, &|_| 0).map(|ms| ms as f64)
    }

    match func {
        "isEmpty" => cell_num.is_none() && cell_list_is_empty(cell) && cell_text().is_empty(),
        "isNotEmpty" => cell_num.is_some() || !cell_list_is_empty(cell) || !cell_text().is_empty(),
        "is" | "equal" => {
            let Some(arg) = arg0 else { return true };
            if let Some(s) = arg.as_str() {
                let text = cell_text();
                let col_opts = select_options();
                if !col_opts.is_empty() {
                    matches_select_token(&col_opts, &text, s)
                } else {
                    text.to_lowercase() == s.to_lowercase() || cell_list_any(cell, |item| item == s)
                }
            } else if let Some(n) = arg.as_f64() {
                cell_num.is_some_and(|v| v == n)
            } else if let Some(b) = arg.as_bool() {
                cell_bool == b
            } else {
                true
            }
        }
        "isNot" | "notEqual" => {
            let Some(arg) = arg0 else { return true };
            if let Some(s) = arg.as_str() {
                let text = cell_text();
                let col_opts = select_options();
                if !col_opts.is_empty() {
                    !matches_select_token(&col_opts, &text, s)
                } else {
                    text.to_lowercase() != s.to_lowercase()
                        && !cell_list_any(cell, |item| item == s)
                }
            } else if let Some(n) = arg.as_f64() {
                cell_num.is_some_and(|v| v != n)
            } else if let Some(b) = arg.as_bool() {
                cell_bool != b
            } else {
                true
            }
        }
        "contains" => arg0
            .and_then(JsonValue::as_str)
            .is_none_or(|needle| cell_text().to_lowercase().contains(&needle.to_lowercase())),
        "doesNoContains" | "doesNotContain" => arg0
            .and_then(JsonValue::as_str)
            .is_none_or(|needle| !cell_text().to_lowercase().contains(&needle.to_lowercase())),
        "startsWith" => arg0.and_then(JsonValue::as_str).is_none_or(|prefix| {
            cell_text()
                .to_lowercase()
                .starts_with(&prefix.to_lowercase())
        }),
        "endsWith" => arg0
            .and_then(JsonValue::as_str)
            .is_none_or(|suffix| cell_text().to_lowercase().ends_with(&suffix.to_lowercase())),
        "greatThan" | "greaterThan" | "after" => {
            arg_as_f64_or_date(arg0).is_none_or(|rhs| cell_num.is_some_and(|lhs| lhs > rhs))
        }
        "lessThan" | "before" => {
            arg_as_f64_or_date(arg0).is_none_or(|rhs| cell_num.is_some_and(|lhs| lhs < rhs))
        }
        "greatThanOrEqual" | "greaterThanOrEqual" => {
            arg_as_f64_or_date(arg0).is_none_or(|rhs| cell_num.is_some_and(|lhs| lhs >= rhs))
        }
        "lessThanOrEqual" => {
            arg_as_f64_or_date(arg0).is_none_or(|rhs| cell_num.is_some_and(|lhs| lhs <= rhs))
        }
        "isOneOf" => {
            let targets = arg_str_list(arg0);
            if targets.is_empty() {
                true
            } else {
                let text = cell_text();
                if text.is_empty() && cell_list_is_empty(cell) {
                    false
                } else {
                    let col_opts = select_options();
                    targets
                        .iter()
                        .any(|t| matches_select_token(&col_opts, &text, t))
                }
            }
        }
        "isNotOneOf" => {
            let targets = arg_str_list(arg0);
            if targets.is_empty() {
                true
            } else {
                let text = cell_text();
                if text.is_empty() && cell_list_is_empty(cell) {
                    true
                } else {
                    let col_opts = select_options();
                    !targets
                        .iter()
                        .any(|t| matches_select_token(&col_opts, &text, t))
                }
            }
        }
        "containsOneOf" => {
            let targets = arg_str_list(arg0);
            if targets.is_empty() {
                true
            } else {
                let text = cell_text();
                let col_opts = select_options();
                targets
                    .iter()
                    .any(|t| matches_select_token(&col_opts, &text, t))
            }
        }
        "doesNotContainOneOf" => {
            let targets = arg_str_list(arg0);
            if targets.is_empty() {
                true
            } else {
                let text = cell_text();
                let col_opts = select_options();
                !targets
                    .iter()
                    .any(|t| matches_select_token(&col_opts, &text, t))
            }
        }
        "containsAll" => {
            let targets = arg_str_list(arg0);
            if targets.is_empty() {
                true
            } else {
                let text = cell_text();
                let col_opts = select_options();
                targets
                    .iter()
                    .all(|t| matches_select_token(&col_opts, &text, t))
            }
        }
        "doesNotContainAll" => {
            let targets = arg_str_list(arg0);
            if targets.is_empty() {
                true
            } else {
                let text = cell_text();
                let col_opts = select_options();
                !targets
                    .iter()
                    .all(|t| matches_select_token(&col_opts, &text, t))
            }
        }
        "isChecked" | "true" => cell_bool,
        "isNotChecked" | "isUnchecked" | "false" => !cell_bool,
        _ => true,
    }
}

#[cfg(test)]
pub(crate) fn sort_database_rows(
    rows: &[DatabaseRow],
    sort: Option<&JsonValue>,
    data: &DatabaseData,
) -> Vec<DatabaseRow> {
    sort_database_rows_with_titles(rows, sort, data, &BTreeMap::new())
}

/// Sort filtered database rows expanding `@reference` (`LinkedPage`) chips via `page_titles`.
pub fn sort_database_rows_with_titles(
    rows: &[DatabaseRow],
    sort: Option<&JsonValue>,
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
) -> Vec<DatabaseRow> {
    let rules = parse_active_sort_rules(sort);
    if rows.len() < 2 || rules.is_empty() {
        return rows.to_vec();
    }
    let refs: Vec<&DatabaseRow> = rows.iter().collect();
    sort_row_refs_with_rules(&refs, &rules, data, page_titles)
}

pub(super) fn row_cell_text_with_titles(
    data: &DatabaseData,
    row: &DatabaseRow,
    col_id: &str,
    page_titles: &BTreeMap<String, String>,
) -> String {
    if col_id == "title"
        || data
            .columns
            .iter()
            .find(|c| c.id == col_id)
            .is_some_and(|c| c.column_type == "title")
    {
        return resolve_rich_text_query(&row.title, page_titles);
    }
    cell_value_query_text(data.cell(&row.row_id, col_id), page_titles)
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::*;
    use crate::database::sort_key::compare_sort_string;
    use blocksuite_playground_doc::read::{DatabaseColumn, RichText};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn database_filter_0275_wire_functions_table_driven() {
        let mut cells = BTreeMap::new();
        cells.insert(
            ("r1".into(), "col-num".into()),
            DatabaseCellValue::Number(100.0),
        );
        cells.insert(
            ("r1".into(), "col-str".into()),
            DatabaseCellValue::Text("Native Database".into()),
        );
        cells.insert(
            ("r1".into(), "col-tag".into()),
            DatabaseCellValue::Text("opt-doing".into()),
        );
        cells.insert(
            ("r1".into(), "col-tags".into()),
            DatabaseCellValue::MultiSelect(vec!["t-mobile".into(), "t-ui".into()]),
        );
        cells.insert(
            ("r1".into(), "col-done".into()),
            DatabaseCellValue::Bool(true),
        );
        cells.insert(
            ("r1".into(), "col-date".into()),
            DatabaseCellValue::Number(1_773_000_000_000.0),
        );
        cells.insert(
            ("r1".into(), "col-unicode".into()),
            DatabaseCellValue::Text("École".into()),
        );
        cells.insert(
            ("r1".into(), "col-tiny".into()),
            DatabaseCellValue::Number(0.0000000005),
        );

        let rt = |s: &str| RichText {
            plain: s.into(),
            delta: vec![],
        };
        let r1 = DatabaseRow {
            row_id: "r1".into(),
            title: rt("Row 1"),
            created_at: None,
        };
        let r_empty = DatabaseRow {
            row_id: "r-empty".into(),
            title: rt("Empty"),
            created_at: None,
        };
        let data = DatabaseData {
            title: rt("Tasks"),
            columns: vec![
                DatabaseColumn {
                    id: "col-num".into(),
                    column_type: "number".into(),
                    name: "Budget".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-str".into(),
                    column_type: "rich-text".into(),
                    name: "Note".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-tag".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-tags".into(),
                    column_type: "multi-select".into(),
                    name: "Tags".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-done".into(),
                    column_type: "checkbox".into(),
                    name: "Done".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-date".into(),
                    column_type: "date".into(),
                    name: "Due".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells,
            rows: vec![r1.clone(), r_empty.clone()],
        };

        let rule = |col: &str, func: &str, arg: Option<JsonValue>| {
            let args = arg
                .map(|v| vec![json!({"type": "constant", "value": v})])
                .unwrap_or_default();
            json!({
                "type": "filter",
                "function": func,
                "left": {"type": "ref", "name": col},
                "args": args
            })
        };

        let cases: Vec<(&str, JsonValue, bool, bool)> = vec![
            (
                "greatThan true",
                rule("col-num", "greatThan", Some(json!(50))),
                true,
                false,
            ),
            (
                "greatThan false",
                rule("col-num", "greatThan", Some(json!(100))),
                false,
                false,
            ),
            (
                "greatThanOrEqual",
                rule("col-num", "greatThanOrEqual", Some(json!(100))),
                true,
                false,
            ),
            (
                "lessThanOrEqual",
                rule("col-num", "lessThanOrEqual", Some(json!(100))),
                true,
                false,
            ),
            (
                "equal num",
                rule("col-num", "equal", Some(json!(100))),
                true,
                false,
            ),
            (
                "notEqual num",
                rule("col-num", "notEqual", Some(json!(99))),
                true,
                false,
            ),
            (
                "doesNoContains",
                rule("col-str", "doesNoContains", Some(json!("kanban"))),
                true,
                true,
            ),
            (
                "doesNoContains miss",
                rule("col-str", "doesNoContains", Some(json!("DATA"))),
                false,
                true,
            ),
            (
                "startsWith",
                rule("col-str", "startsWith", Some(json!("native"))),
                true,
                false,
            ),
            (
                "endsWith",
                rule("col-str", "endsWith", Some(json!("BASE"))),
                true,
                false,
            ),
            (
                "isOneOf match",
                rule("col-tag", "isOneOf", Some(json!(["opt-todo", "opt-doing"]))),
                true,
                false,
            ),
            (
                "isOneOf empty arg",
                rule("col-tag", "isOneOf", Some(json!([]))),
                true,
                true,
            ),
            (
                "isNotOneOf",
                rule("col-tag", "isNotOneOf", Some(json!(["opt-todo"]))),
                true,
                true,
            ),
            (
                "isNotOneOf excluded",
                rule("col-tag", "isNotOneOf", Some(json!(["opt-doing"]))),
                false,
                true,
            ),
            (
                "containsOneOf",
                rule("col-tags", "containsOneOf", Some(json!(["t-ui", "t-core"]))),
                true,
                false,
            ),
            (
                "doesNotContainOneOf",
                rule("col-tags", "doesNotContainOneOf", Some(json!(["t-core"]))),
                true,
                true,
            ),
            (
                "containsAll hit",
                rule("col-tags", "containsAll", Some(json!(["t-mobile", "t-ui"]))),
                true,
                false,
            ),
            (
                "containsAll miss",
                rule(
                    "col-tags",
                    "containsAll",
                    Some(json!(["t-mobile", "t-core"])),
                ),
                false,
                false,
            ),
            (
                "doesNotContainAll",
                rule(
                    "col-tags",
                    "doesNotContainAll",
                    Some(json!(["t-mobile", "t-core"])),
                ),
                true,
                true,
            ),
            (
                "isChecked",
                rule("col-done", "isChecked", None),
                true,
                false,
            ),
            (
                "isUnchecked",
                rule("col-done", "isUnchecked", None),
                false,
                true,
            ),
            (
                "isNot bool",
                rule("col-done", "isNot", Some(json!(false))),
                true,
                false,
            ),
            (
                "before date",
                rule("col-date", "before", Some(json!(1_774_000_000_000_i64))),
                true,
                false,
            ),
            (
                "after date",
                rule("col-date", "after", Some(json!(1_772_000_000_000_i64))),
                true,
                false,
            ),
            (
                "unicode is case-insensitive",
                rule("col-unicode", "is", Some(json!("école"))),
                true,
                false,
            ),
            (
                "unicode isNot case-insensitive",
                rule("col-unicode", "isNot", Some(json!("école"))),
                false,
                true,
            ),
            (
                "exact f64 equal rejects 5e-10 vs 0.0",
                rule("col-tiny", "equal", Some(json!(0.0))),
                false,
                false,
            ),
            (
                "exact f64 notEqual accepts 5e-10 vs 0.0 and rejects empty",
                rule("col-tiny", "notEqual", Some(json!(0.0))),
                true,
                false,
            ),
        ];

        for (label, filter, exp_r1, exp_empty) in cases {
            assert_eq!(
                eval_database_filter(&filter, &data, &r1),
                exp_r1,
                "r1 failed for {label}"
            );
            assert_eq!(
                eval_database_filter(&filter, &data, &r_empty),
                exp_empty,
                "r_empty failed for {label}"
            );
        }

        // Empty `or` group returns `false`, empty `and` group returns `true`.
        let empty_or = json!({"type": "group", "op": "or", "conditions": []});
        let empty_and = json!({"type": "group", "op": "and", "conditions": []});
        let nested_empty_or = json!({
            "type": "group",
            "op": "and",
            "conditions": [
                rule("col-num", "equal", Some(json!(100))),
                empty_or
            ]
        });
        assert!(!eval_database_filter(&empty_or, &data, &r1));
        assert!(eval_database_filter(&empty_and, &data, &r1));
        assert!(!eval_database_filter(&nested_empty_or, &data, &r1));
    }

    #[test]
    fn database_sort_0275_sort_by_and_eval_comparators() {
        let rt = |s: &str| RichText {
            plain: s.into(),
            delta: vec![],
        };
        let rows: Vec<DatabaseRow> = [
            ("r-alpha", "Alpha"),
            ("r-bravo", "Bravo"),
            ("r-charlie", "Charlie"),
            ("r-delta", "Delta"),
            ("r-echo", "Echo"),
            ("r-foxtrot", "Foxtrot"),
        ]
        .into_iter()
        .map(|(id, title)| DatabaseRow {
            row_id: id.into(),
            title: rt(title),
            created_at: None,
        })
        .collect();

        let mut cells = BTreeMap::new();
        // Number: Alpha=10, Bravo=empty, Charlie=50, Delta=20, Echo=empty, Foxtrot=5
        cells.insert(
            ("r-alpha".into(), "col-num".into()),
            DatabaseCellValue::Number(10.0),
        );
        cells.insert(
            ("r-charlie".into(), "col-num".into()),
            DatabaseCellValue::Number(50.0),
        );
        cells.insert(
            ("r-delta".into(), "col-num".into()),
            DatabaseCellValue::Number(20.0),
        );
        cells.insert(
            ("r-foxtrot".into(), "col-num".into()),
            DatabaseCellValue::Number(5.0),
        );

        // Rich-text: ["banana", "Apple", "", "cherry", "10.b", "2.a"]
        for (id, text) in [
            ("r-alpha", "banana"),
            ("r-bravo", "Apple"),
            ("r-charlie", ""),
            ("r-delta", "cherry"),
            ("r-echo", "10.b"),
            ("r-foxtrot", "2.a"),
        ] {
            cells.insert(
                (id.into(), "col-str".into()),
                DatabaseCellValue::Text(text.into()),
            );
        }

        // Select options order: [opt-todo (Todo), opt-doing (In Progress), opt-done (Done)]
        for (id, opt) in [
            ("r-alpha", "opt-done"),
            ("r-bravo", "opt-todo"),
            ("r-delta", "opt-doing"),
            ("r-foxtrot", "opt-todo"),
        ] {
            cells.insert(
                (id.into(), "col-status".into()),
                DatabaseCellValue::Text(opt.into()),
            );
        }

        let data = DatabaseData {
            title: rt("Sort Test"),
            columns: vec![
                DatabaseColumn {
                    id: "col-num".into(),
                    column_type: "number".into(),
                    name: "Score".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-str".into(),
                    column_type: "rich-text".into(),
                    name: "Note".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-status".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({
                        "options": [
                            {"id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-gray)"},
                            {"id": "opt-doing", "value": "In Progress", "color": "var(--affine-tag-blue)"},
                            {"id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)"}
                        ]
                    }),
                },
            ],
            views: vec![],
            cells,
            rows: rows.clone(),
        };

        let ids_of = |sorted: Vec<DatabaseRow>| -> Vec<String> {
            sorted.into_iter().map(|r| r.title.plain).collect()
        };

        // (a) Number desc: 50, 20, 10, 5, empty (Bravo, Echo) ALWAYS last.
        let sort_num_desc = json!({
            "sortBy": [{"ref": {"type": "ref", "name": "col-num"}, "desc": true}]
        });
        assert_eq!(
            ids_of(sort_database_rows(&rows, Some(&sort_num_desc), &data)),
            vec!["Charlie", "Delta", "Alpha", "Foxtrot", "Bravo", "Echo"]
        );

        // (b) Rich-text asc: ["2.a", "10.b", "Apple", "banana", "cherry", ""]
        let sort_str_asc = json!({
            "sortBy": [{"ref": {"type": "ref", "name": "col-str"}, "desc": false}]
        });
        let sorted_str: Vec<String> = sort_database_rows(&rows, Some(&sort_str_asc), &data)
            .iter()
            .map(|r| {
                row_cell_text_with_titles(&data, r, "col-str", &std::collections::BTreeMap::new())
            })
            .collect();
        assert_eq!(
            sorted_str,
            vec!["2.a", "10.b", "Apple", "banana", "cherry", ""]
        );

        // (c) Select asc & desc by options order [Todo, In Progress, Done], empty always last.
        let sort_sel_asc = json!({
            "sortBy": [{"ref": {"type": "ref", "name": "col-status"}, "desc": false}]
        });
        assert_eq!(
            ids_of(sort_database_rows(&rows, Some(&sort_sel_asc), &data)),
            vec!["Bravo", "Foxtrot", "Delta", "Alpha", "Charlie", "Echo"]
        );
        let sort_sel_desc = json!({
            "sortBy": [{"ref": {"type": "ref", "name": "col-status"}, "desc": true}]
        });
        assert_eq!(
            ids_of(sort_database_rows(&rows, Some(&sort_sel_desc), &data)),
            vec!["Alpha", "Delta", "Bravo", "Foxtrot", "Charlie", "Echo"]
        );

        // (d) `0.27.5` `eval.ts` `compareList` prefix equality (`["1.2", "1"]` stays in order),
        // `Number.parseInt` hex prefix (`["10", "0x20"]` -> 10 < 32), NFD canonical diacritic
        // collation (`"École"` == `"E\u{0301}cole"` and `"École"` < `"Zulu"`), and 80-row
        // stability without Rust `slice::sort_by` non-total-order panic.
        assert_eq!(compare_sort_string("1.2", "1"), Ordering::Equal);
        assert_eq!(compare_sort_string("10", "0x20"), Ordering::Less);
        assert_eq!(
            compare_sort_string("École", "E\u{0301}cole"),
            Ordering::Equal
        );
        assert_eq!(compare_sort_string("École", "Zulu"), Ordering::Less);
        assert_eq!(compare_sort_string("ecole", "école"), Ordering::Less);

        let seed_titles = [
            "1.2",
            "1",
            "1.3",
            "1.1",
            "1.10",
            "2",
            "2.1",
            "École",
            "E\u{0301}cole",
            "Zulu",
        ];
        let many_rows: Vec<DatabaseRow> = (0..80)
            .map(|i| DatabaseRow {
                row_id: format!("m-{i}"),
                title: rt(seed_titles[i % seed_titles.len()]),
                created_at: None,
            })
            .collect();
        let many_data = DatabaseData {
            title: rt("Many"),
            columns: vec![DatabaseColumn {
                id: "title".into(),
                column_type: "title".into(),
                name: "Title".into(),
                data: json!({}),
            }],
            views: vec![],
            cells: BTreeMap::new(),
            rows: many_rows.clone(),
        };
        for desc in [false, true] {
            let rule = json!({
                "sortBy": [{"ref": {"type": "ref", "name": "title"}, "desc": desc}]
            });
            let sorted = sort_database_rows(&many_rows, Some(&rule), &many_data);
            assert_eq!(sorted.len(), 80);
        }

        // Reference resolution in filter/sort matches BlockSuite `0.27.5` `title-doc.ts`
        // (`getTextWithResolvedReferences`: no `@` prefix, `"Deleted doc"` for missing pages,
        // and inline `reference.title` alias support).
        let ref_op = |pid: &str, alias: Option<&str>| {
            let mut m = y_octo::AHashMap::default();
            m.insert("type".to_string(), y_octo::Any::String("LinkedPage".into()));
            m.insert("pageId".to_string(), y_octo::Any::String(pid.into()));
            if let Some(a) = alias {
                m.insert("title".to_string(), y_octo::Any::String(a.into()));
            }
            let mut fmt = BTreeMap::new();
            fmt.insert("reference".to_string(), y_octo::Any::Object(Box::new(m)));
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(" ".into()),
                format: Some(fmt),
            }
        };
        let row_live = DatabaseRow {
            row_id: "rl".into(),
            title: RichText {
                plain: " ".into(),
                delta: vec![ref_op("doc-road", None)],
            },
            created_at: None,
        };
        let row_del = DatabaseRow {
            row_id: "rd".into(),
            title: RichText {
                plain: " ".into(),
                delta: vec![ref_op("doc-gone", None)],
            },
            created_at: None,
        };
        let row_alias = DatabaseRow {
            row_id: "ra".into(),
            title: RichText {
                plain: " ".into(),
                delta: vec![ref_op("doc-road", Some("Custom Alias"))],
            },
            created_at: None,
        };
        let titles = BTreeMap::from([("doc-road".to_string(), "Roadmap".to_string())]);
        let is_roadmap = json!({
            "type": "filter",
            "left": { "type": "ref", "name": "title" },
            "function": "is",
            "args": [{ "type": "literal", "value": "Roadmap" }]
        });
        let is_deleted = json!({
            "type": "filter",
            "left": { "type": "ref", "name": "title" },
            "function": "is",
            "args": [{ "type": "literal", "value": "Deleted doc" }]
        });
        let is_alias = json!({
            "type": "filter",
            "left": { "type": "ref", "name": "title" },
            "function": "is",
            "args": [{ "type": "literal", "value": "Custom Alias" }]
        });
        assert!(eval_database_filter_with_titles(
            &is_roadmap,
            &many_data,
            &row_live,
            &titles
        ));
        assert!(eval_database_filter_with_titles(
            &is_deleted,
            &many_data,
            &row_del,
            &titles
        ));
        assert!(eval_database_filter_with_titles(
            &is_alias, &many_data, &row_alias, &titles
        ));
    }
}

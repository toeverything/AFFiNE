//! Safe cell value coercion helpers for `PageDocSession::change_database_column_type`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::{
    read::{DatabaseCellValue, DatabaseColumn, DatabaseData},
    schema::DatabaseCellSpec,
};

const DEFAULT_TAG_COLORS: [&str; 9] = [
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

fn parse_numeric_str(raw: &str) -> Option<f64> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ',' | '$' | '€' | '£' | '¥' | '₹' | ' '))
        .collect();
    let numeric = cleaned
        .strip_suffix('%')
        .map_or(cleaned.as_str(), str::trim);
    numeric.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_civil_date_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if let Ok(ms) = trimmed.parse::<i64>()
        && ms.abs() >= 31_536_000_000
    {
        return Some(ms);
    }
    let sep = if trimmed.contains('-') {
        '-'
    } else if trimmed.contains('/') {
        '/'
    } else {
        return None;
    };
    let mut parts = trimmed.split(sep);
    let y: i32 = parts.next()?.trim().parse().ok()?;
    let m: u32 = parts.next()?.trim().parse().ok()?;
    let d: u32 = parts.next()?.trim().parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y_adj = i64::from(y) - i64::from(m <= 2);
    let era = y_adj.div_euclid(400);
    let yoe = (y_adj - era * 400) as u64;
    let m64 = u64::from(m);
    let d64 = u64::from(d);
    let doy = (153 * (if m64 > 2 { m64 - 3 } else { m64 + 9 }) + 2) / 5 + d64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    Some(days * 86_400_000)
}

fn cell_to_plain_text(val: &DatabaseCellValue, old_col: &DatabaseColumn) -> String {
    match val {
        DatabaseCellValue::Null => String::new(),
        DatabaseCellValue::RichText(rt) => rt.plain.clone(),
        DatabaseCellValue::Text(s) => {
            if matches!(old_col.column_type.as_str(), "select" | "multi-select") {
                old_col
                    .select_options()
                    .into_iter()
                    .find(|o| o.id == *s || o.value == *s)
                    .map_or_else(|| s.clone(), |o| o.value)
            } else {
                s.clone()
            }
        }
        DatabaseCellValue::MultiSelect(ids) => {
            let opts = old_col.select_options();
            ids.iter()
                .map(|id| {
                    opts.iter()
                        .find(|o| o.id == *id || o.value == *id)
                        .map_or_else(|| id.clone(), |o| o.value.clone())
                })
                .collect::<Vec<_>>()
                .join(",")
        }
        DatabaseCellValue::Integer(n) => n.to_string(),
        DatabaseCellValue::Number(n) => {
            if n.fract().abs() < 1e-9 {
                format!("{n:.0}")
            } else {
                n.to_string()
            }
        }
        DatabaseCellValue::Bool(b) => if *b { "Yes" } else { "No" }.to_string(),
        DatabaseCellValue::Json(v) if !v.is_null() => v.to_string(),
        DatabaseCellValue::Json(_) => String::new(),
    }
}

fn default_data_for_type(col_type: &str) -> JsonValue {
    match col_type {
        "select" | "multi-select" => json!({ "options": [] }),
        "number" => json!({ "format": "number" }),
        _ => json!({}),
    }
}

/// Coerce all existing cell values in `column_id` from `old_col.column_type` to `target_type`,
/// returning `(new_column_data, coerced_row_cells)`.
pub(super) fn coerce_column_cells(
    db: &DatabaseData,
    old_col: &DatabaseColumn,
    column_id: &str,
    target_type: &str,
    client_id: u64,
) -> (JsonValue, Vec<(String, DatabaseCellSpec)>) {
    let mut next_options: Vec<JsonValue> = old_col
        .data
        .get("options")
        .and_then(JsonValue::as_array)
        .cloned()
        .unwrap_or_default();
    let mut option_id_by_label: BTreeMap<String, String> = BTreeMap::new();
    let mut used_option_ids: BTreeSet<String> = BTreeSet::new();
    for opt in &next_options {
        if let Some(id) = opt.get("id").and_then(JsonValue::as_str) {
            used_option_ids.insert(id.to_string());
            if let Some(val) = opt.get("value").and_then(JsonValue::as_str) {
                option_id_by_label.insert(val.to_string(), id.to_string());
            }
        }
    }
    let mut next_option_seq: usize = next_options.len();
    let mut ensure_option = |label: &str| -> String {
        let trimmed = label.trim();
        if let Some(existing_id) = option_id_by_label.get(trimmed) {
            return existing_id.clone();
        }
        let color_idx = next_options.len();
        let id = loop {
            let candidate = format!("opt-{client_id:x}-{next_option_seq:x}");
            next_option_seq = next_option_seq.wrapping_add(1);
            if used_option_ids.insert(candidate.clone()) {
                break candidate;
            }
        };
        let color = DEFAULT_TAG_COLORS[color_idx % DEFAULT_TAG_COLORS.len()];
        next_options.push(json!({
            "id": id,
            "value": trimmed,
            "color": color,
        }));
        option_id_by_label.insert(trimmed.to_string(), id.clone());
        id
    };

    let mut coerced_cells: Vec<(String, DatabaseCellSpec)> = Vec::new();
    for row in &db.rows {
        let Some(val) = db.cell(&row.row_id, column_id) else {
            continue;
        };
        if matches!(val, DatabaseCellValue::Null) {
            continue;
        }
        // `created-time` reads `row.created_at` with no value converter in JS `0.27.5` (`converts.ts`).
        if target_type == "created-time" || old_col.column_type == "created-time" {
            coerced_cells.push((row.row_id.clone(), DatabaseCellSpec::Null));
            continue;
        }
        let plain = cell_to_plain_text(val, old_col);
        let is_blank_text = !matches!(
            val,
            DatabaseCellValue::Bool(_)
                | DatabaseCellValue::Integer(_)
                | DatabaseCellValue::Number(_)
        ) && plain.trim().is_empty();
        if is_blank_text {
            coerced_cells.push((row.row_id.clone(), DatabaseCellSpec::Null));
            continue;
        }

        let coerced = match target_type {
            "rich-text" => DatabaseCellSpec::RichText(plain),
            "link" => DatabaseCellSpec::Text(plain),
            "number" => {
                let num = val.as_f64().or_else(|| parse_numeric_str(&plain));
                num.map_or(DatabaseCellSpec::Null, DatabaseCellSpec::Number)
            }
            "progress" => {
                let raw = val
                    .as_i64()
                    .or_else(|| parse_numeric_str(&plain).map(|n| n.round() as i64));
                raw.map_or(DatabaseCellSpec::Null, |v| {
                    DatabaseCellSpec::Integer(v.clamp(0, 100))
                })
            }
            "checkbox" => match val {
                DatabaseCellValue::Bool(b) => DatabaseCellSpec::Bool(*b),
                DatabaseCellValue::Integer(n) => {
                    if *n != 0 {
                        DatabaseCellSpec::Bool(true)
                    } else {
                        DatabaseCellSpec::Null
                    }
                }
                DatabaseCellValue::Number(n) => {
                    if n.is_finite() && *n != 0.0 {
                        DatabaseCellSpec::Bool(true)
                    } else {
                        DatabaseCellSpec::Null
                    }
                }
                _ => {
                    let s = plain.trim().to_ascii_lowercase();
                    if matches!(s.as_str(), "yes" | "true") {
                        DatabaseCellSpec::Bool(true)
                    } else {
                        DatabaseCellSpec::Null
                    }
                }
            },
            "date" => {
                let ts = if old_col.column_type == "date" {
                    val.as_i64()
                } else {
                    match val {
                        DatabaseCellValue::Integer(ms) if ms.abs() >= 31_536_000_000 => Some(*ms),
                        DatabaseCellValue::Number(ms)
                            if ms.is_finite()
                                && ms.fract().abs() < 1e-9
                                && ms.abs() >= 31_536_000_000.0 =>
                        {
                            Some(ms.round() as i64)
                        }
                        _ => parse_civil_date_ms(&plain),
                    }
                };
                ts.map_or(DatabaseCellSpec::Null, DatabaseCellSpec::Integer)
            }
            "select" => {
                let label = match val {
                    DatabaseCellValue::MultiSelect(items) => items
                        .first()
                        .map(|id| {
                            old_col
                                .select_options()
                                .into_iter()
                                .find(|o| o.id == *id || o.value == *id)
                                .map_or_else(|| id.clone(), |o| o.value)
                        })
                        .unwrap_or_default(),
                    _ => plain,
                };
                let trimmed = label.trim();
                if trimmed.is_empty() {
                    DatabaseCellSpec::Null
                } else {
                    DatabaseCellSpec::Text(ensure_option(trimmed))
                }
            }
            "multi-select" => {
                let raw_labels: Vec<String> = match val {
                    DatabaseCellValue::MultiSelect(items) => items
                        .iter()
                        .map(|id| {
                            old_col
                                .select_options()
                                .into_iter()
                                .find(|o| o.id == *id || o.value == *id)
                                .map_or_else(|| id.clone(), |o| o.value)
                        })
                        .filter(|s| !s.trim().is_empty())
                        .collect(),
                    _ => plain
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                };
                if raw_labels.is_empty() {
                    DatabaseCellSpec::Null
                } else {
                    let ids: Vec<String> = raw_labels.iter().map(|l| ensure_option(l)).collect();
                    DatabaseCellSpec::MultiSelect(ids)
                }
            }
            _ => DatabaseCellSpec::Text(plain),
        };
        coerced_cells.push((row.row_id.clone(), coerced));
    }

    let new_data = match target_type {
        "select" | "multi-select" => {
            let mut map = JsonMap::new();
            map.insert("options".to_string(), JsonValue::Array(next_options));
            JsonValue::Object(map)
        }
        other => default_data_for_type(other),
    };
    (new_data, coerced_cells)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{
        read::BlockContent,
        schema::{
            BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
            ParagraphType,
        },
        session::PageDocSession,
    };

    #[test]
    fn converting_to_and_from_created_time_clears_stale_cells_and_undoes() {
        let mut page = PageDocSession::new("coerce-ct", 1).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Page".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "db1",
            BlockSpec::Database(DatabaseSpec {
                title: "DB".into(),
                columns: vec![DatabaseColumnSpec {
                    id: "c-note".into(),
                    column_type: "rich-text".into(),
                    name: "Note".into(),
                    data: json!({}),
                }],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({ "columns": [{ "id": "title" }, { "id": "c-note" }] }),
                }],
                cells: std::collections::BTreeMap::new(),
            }),
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "r1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Row".into(),
            },
            Some("db1"),
            None,
            3,
        )
        .unwrap();
        page.set_database_cell_value(
            "db1",
            "r1",
            "c-note",
            DatabaseCellSpec::RichText("Keep me".into()),
            4,
        )
        .unwrap();
        page.stop_capturing().unwrap();

        page.change_database_column_type("db1", "c-note", "created-time", 10)
            .unwrap()
            .unwrap();
        page.stop_capturing().unwrap();
        let snap_ct = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Database(db_ct)) = snap_ct.block("db1").map(|b| &b.content) else {
            panic!("missing db1");
        };
        assert!(
            db_ct
                .cell("r1", "c-note")
                .is_none_or(|v| matches!(v, crate::read::DatabaseCellValue::Null)),
            "converting text -> created-time must clear existing cell values, got {:?}",
            db_ct.cell("r1", "c-note")
        );

        page.change_database_column_type("db1", "c-note", "rich-text", 20)
            .unwrap()
            .unwrap();
        page.stop_capturing().unwrap();
        let snap_back = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Database(db_back)) = snap_back.block("db1").map(|b| &b.content)
        else {
            panic!("missing db1");
        };
        assert!(
            db_back
                .cell("r1", "c-note")
                .is_none_or(|v| matches!(v, crate::read::DatabaseCellValue::Null)),
            "converting created-time -> rich-text must stay cleared, got {:?}",
            db_back.cell("r1", "c-note")
        );

        // Undoing back twice restores original RichText cell value cleanly.
        assert!(page.undo().unwrap().is_some());
        assert!(page.undo().unwrap().is_some());
        let snap_undo = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Database(db_undo)) = snap_undo.block("db1").map(|b| &b.content)
        else {
            panic!("missing db1");
        };
        assert_eq!(
            db_undo.cell("r1", "c-note").and_then(|v| v.as_str()),
            Some("Keep me")
        );
    }

    #[test]
    fn checkbox_multi_select_and_percent_coercions_match_js_converts() {
        use crate::read::DatabaseCellValue;

        let mut page = PageDocSession::new("coerce-js", 2).unwrap();
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Page".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "db1",
            BlockSpec::Database(DatabaseSpec {
                title: "DB".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "c-flag".into(),
                        column_type: "rich-text".into(),
                        name: "Flag".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-tags".into(),
                        column_type: "multi-select".into(),
                        name: "Tags".into(),
                        data: json!({
                            "options": [
                                { "id": "t1", "value": "Alpha", "color": "var(--affine-tag-blue)" },
                                { "id": "t2", "value": "Beta", "color": "var(--affine-tag-green)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "c-pct".into(),
                        column_type: "rich-text".into(),
                        name: "Pct".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-table".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({ "columns": [{ "id": "title" }, { "id": "c-flag" }, { "id": "c-tags" }, { "id": "c-pct" }] }),
                }],
                cells: std::collections::BTreeMap::new(),
            }),
            Some("p-root"),
            None,
            2,
        )
        .unwrap();
        for (idx, (rid, flag_txt)) in [
            ("r-yes", "  Yes "),
            ("r-true", "TRUE"),
            ("r-one", "1"),
            ("r-done", "done"),
            ("r-checked", "checked"),
            ("r-no", "no"),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_block(
                rid,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: rid.into(),
                },
                Some("db1"),
                None,
                3 + idx as u64,
            )
            .unwrap();
            page.set_database_cell_value(
                "db1",
                rid,
                "c-flag",
                DatabaseCellSpec::RichText(flag_txt.into()),
                20 + idx as u64,
            )
            .unwrap();
        }
        page.set_database_cell_value(
            "db1",
            "r-yes",
            "c-tags",
            DatabaseCellSpec::MultiSelect(vec!["t1".into(), "t2".into()]),
            40,
        )
        .unwrap();
        page.set_database_cell_value(
            "db1",
            "r-yes",
            "c-pct",
            DatabaseCellSpec::RichText("50%".into()),
            41,
        )
        .unwrap();

        // rich-text -> checkbox: only yes/true -> Bool(true), others -> Null.
        page.change_database_column_type("db1", "c-flag", "checkbox", 50)
            .unwrap()
            .unwrap();
        let snap = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Database(db)) = snap.block("db1").map(|b| &b.content) else {
            panic!("missing db1");
        };
        assert_eq!(
            db.cell("r-yes", "c-flag"),
            Some(&DatabaseCellValue::Bool(true))
        );
        assert_eq!(
            db.cell("r-true", "c-flag"),
            Some(&DatabaseCellValue::Bool(true))
        );
        for rid in ["r-one", "r-done", "r-checked", "r-no"] {
            assert!(
                db.cell(rid, "c-flag")
                    .is_none_or(|v| matches!(v, DatabaseCellValue::Null)),
                "{rid} must coerce to Null, got {:?}",
                db.cell(rid, "c-flag")
            );
        }

        // checkbox -> rich-text: Bool(true) -> "Yes", Bool(false) -> "No".
        page.set_database_cell_value("db1", "r-no", "c-flag", DatabaseCellSpec::Bool(false), 55)
            .unwrap();
        page.change_database_column_type("db1", "c-flag", "rich-text", 60)
            .unwrap()
            .unwrap();
        // multi-select -> rich-text: joined with "," (no space).
        page.change_database_column_type("db1", "c-tags", "rich-text", 61)
            .unwrap()
            .unwrap();
        // "50%" -> number (50.0, not 0.5) and -> progress (50, not 1).
        page.change_database_column_type("db1", "c-pct", "number", 62)
            .unwrap()
            .unwrap();

        let snap2 = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Database(db2)) = snap2.block("db1").map(|b| &b.content) else {
            panic!("missing db1");
        };
        assert_eq!(
            db2.cell("r-yes", "c-flag").and_then(|v| v.as_str()),
            Some("Yes")
        );
        assert_eq!(
            db2.cell("r-no", "c-flag").and_then(|v| v.as_str()),
            Some("No")
        );
        assert_eq!(
            db2.cell("r-yes", "c-tags").and_then(|v| v.as_str()),
            Some("Alpha,Beta")
        );
        assert_eq!(
            db2.cell("r-yes", "c-pct").and_then(|v| v.as_f64()),
            Some(50.0)
        );

        page.change_database_column_type("db1", "c-pct", "progress", 63)
            .unwrap()
            .unwrap();
        let snap3 = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Database(db3)) = snap3.block("db1").map(|b| &b.content) else {
            panic!("missing db1");
        };
        assert_eq!(
            db3.cell("r-yes", "c-pct").and_then(|v| v.as_i64()),
            Some(50)
        );
    }

    #[test]
    fn coerce_column_cells_allocates_collision_free_option_ids_after_deletions() {
        use std::collections::{BTreeMap, BTreeSet};

        use super::{DatabaseCellValue, DatabaseColumn, DatabaseData, coerce_column_cells};

        let client_id = 0x42_u64;
        // Simulate an existing select column where `opt-42-0` was deleted and `opt-42-1` remains,
        // so `next_options.len() == 1` would collide with `opt-42-1` under a naive `.len()` index.
        let old_col = DatabaseColumn {
            id: "c-tags".into(),
            name: "Tags".into(),
            column_type: "select".into(),
            data: json!({
                "options": [
                    { "id": "opt-42-1", "value": "Existing", "color": "var(--affine-tag-blue)" }
                ]
            }),
        };
        let db = DatabaseData {
            title: Default::default(),
            columns: vec![old_col.clone()],
            views: Vec::new(),
            rows: vec![crate::read::DatabaseRow {
                row_id: "r1".into(),
                title: Default::default(),
                created_at: None,
            }],
            cells: BTreeMap::from([(
                ("r1".into(), "c-tags".into()),
                DatabaseCellValue::Text("NewLabel".into()),
            )]),
        };
        let (new_data, _) = coerce_column_cells(&db, &old_col, "c-tags", "select", client_id);
        let opts = new_data["options"].as_array().expect("options array");
        assert_eq!(opts.len(), 2);
        let ids: BTreeSet<&str> = opts.iter().filter_map(|o| o["id"].as_str()).collect();
        assert_eq!(ids.len(), 2, "option IDs must be unique: {opts:?}");
        assert!(ids.contains("opt-42-1"));
    }
}

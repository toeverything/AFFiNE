//! Field formatting, view-column partitioning, and title-link classification for the record sheet.

use blocksuite_editor::i18n::{Key, Locale};
use blocksuite_playground_doc::read::{
    DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow, DatabaseView, RichText,
};

use crate::database::{
    format_database_created_time, format_database_date, format_database_progress,
    format_number_cell, resolve_rich_text_plain, resolve_tag_color,
};

pub(super) struct FieldEntry {
    pub(super) editable: bool,
    pub(super) col_id: String,
    pub(super) label: String,
    pub(super) value: String,
    pub(super) is_empty: bool,
    pub(super) pills: Vec<(String, ui::Hsla, ui::Hsla)>,
    pub(super) url: Option<String>,
    pub(super) checkbox: Option<bool>,
    pub(super) progress: Option<(f32, bool, String)>,
}

/// Mirrors BlockSuite `0.27.5` `utils/title-doc.ts` `isPureText`: returns `true` when `title`
/// contains no `LinkedPage` inline reference.
pub(super) fn is_pure_text_title(title: &RichText) -> bool {
    !title.delta.iter().any(|op| {
        let y_octo::TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = op
        else {
            return false;
        };
        matches!(
            attrs.get("reference"),
            Some(y_octo::Any::Object(obj))
                if matches!(obj.get("type"), Some(y_octo::Any::String(kind)) if kind == "LinkedPage")
        )
    })
}

/// Mirrors BlockSuite `0.27.5` `utils/title-doc.ts` `getSingleDocIdFromText`: returns the
/// `pageId` when `title` consists exclusively of a single `LinkedPage` inline reference.
pub(crate) fn single_linked_doc_id(title: &RichText) -> Option<String> {
    let mut linked_doc_id: Option<String> = None;
    for op in &title.delta {
        let y_octo::TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let ref_page_id = format.as_ref().and_then(|attrs| {
            let y_octo::Any::Object(obj) = attrs.get("reference")? else {
                return None;
            };
            if !matches!(obj.get("type"), Some(y_octo::Any::String(kind)) if kind == "LinkedPage") {
                return None;
            }
            match obj.get("pageId") {
                Some(y_octo::Any::String(page_id)) => Some(page_id.clone()),
                _ => None,
            }
        });
        if let Some(page_id) = ref_page_id {
            if linked_doc_id.is_some() {
                return None;
            }
            linked_doc_id = Some(page_id);
        } else if !matches!(insert, y_octo::TextInsert::Text(text) if text.is_empty()) {
            return None;
        }
    }
    linked_doc_id
}

fn validate_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub(super) fn format_field_entry(
    col: &DatabaseColumn,
    row: &DatabaseRow,
    data: &DatabaseData,
    theme: crate::PlaygroundTheme,
    offset_at: &dyn Fn(i64) -> i32,
    page_titles: &std::collections::BTreeMap<String, String>,
    locale: Locale,
) -> FieldEntry {
    let val = data.cells.get(&(row.row_id.clone(), col.id.clone()));
    let mut pills = Vec::new();
    let mut url = None;
    let mut checkbox = None;
    let mut progress = None;
    let mut is_empty = false;
    let value = match (col.column_type.as_str(), val) {
        ("select" | "multi-select", Some(v)) => {
            let opts = col.select_options();
            for id in v.as_string_list() {
                let (lbl, clr) = opts
                    .iter()
                    .find(|o| o.id == id || o.value == id)
                    .map_or((id.clone(), "var(--affine-tag-gray)".to_string()), |o| {
                        (o.value.clone(), o.color.clone())
                    });
                let (bg, ink) = resolve_tag_color(&clr, theme);
                pills.push((lbl, bg, ink));
            }
            if pills.is_empty() {
                is_empty = true;
                "-".to_string()
            } else {
                String::new()
            }
        }
        ("checkbox", val_opt) => {
            let checked = val_opt
                .and_then(DatabaseCellValue::as_bool)
                .unwrap_or(false);
            checkbox = Some(checked);
            String::new()
        }
        ("progress", value) => {
            let raw = value.and_then(DatabaseCellValue::as_f64).unwrap_or(0.0);
            let (ratio, is_complete, lbl) = format_database_progress(raw);
            progress = Some((ratio, is_complete, lbl));
            String::new()
        }
        ("number", Some(v)) => v
            .as_f64()
            .map(|n| format_number_cell(n, &col.data))
            .unwrap_or_else(|| {
                is_empty = true;
                "-".to_string()
            }),
        ("date", value) => value
            .and_then(DatabaseCellValue::as_i64)
            .map(|ts| format_database_date(ts, offset_at(ts)))
            .unwrap_or_else(|| {
                is_empty = true;
                Key::EditorDatabaseCellEmpty.t(locale).to_string()
            }),
        ("created-time", value) => row
            .created_at
            .or_else(|| value.and_then(DatabaseCellValue::as_i64))
            .filter(|&ts| ts != 0)
            .map(|ts| format_database_created_time(ts, offset_at(ts)))
            .unwrap_or_else(|| {
                is_empty = true;
                "-".to_string()
            }),
        ("last-edited-time", Some(v)) => v
            .as_i64()
            .map(|ts| format_database_created_time(ts, offset_at(ts)))
            .unwrap_or_else(|| {
                is_empty = true;
                "-".to_string()
            }),
        ("link", Some(v)) => {
            let s = v.as_str().unwrap_or("").trim().to_string();
            url = validate_http_url(&s);
            if s.is_empty() {
                is_empty = true;
                "-".to_string()
            } else {
                s
            }
        }
        (_, Some(v)) => match v {
            DatabaseCellValue::Null => {
                is_empty = true;
                "-".to_string()
            }
            DatabaseCellValue::Bool(b) => if *b {
                Key::EditorCommonYes
            } else {
                Key::EditorCommonNo
            }
            .t(locale)
            .to_string(),
            DatabaseCellValue::Integer(n) => n.to_string(),
            DatabaseCellValue::Number(n) => format!("{n}"),
            DatabaseCellValue::RichText(rt) => {
                let resolved = resolve_rich_text_plain(rt, page_titles);
                if resolved.trim().is_empty() {
                    is_empty = true;
                    "-".to_string()
                } else {
                    url = validate_http_url(&resolved);
                    resolved
                }
            }
            DatabaseCellValue::Text(s) => {
                if s.trim().is_empty() {
                    is_empty = true;
                    "-".to_string()
                } else {
                    url = validate_http_url(s);
                    s.clone()
                }
            }
            DatabaseCellValue::MultiSelect(list) => {
                if list.is_empty() {
                    is_empty = true;
                    "-".to_string()
                } else {
                    list.join(", ")
                }
            }
            DatabaseCellValue::Json(j) => j.to_string(),
        },
        (_, None) => {
            is_empty = true;
            "-".to_string()
        }
    };
    FieldEntry {
        editable: !matches!(
            col.column_type.as_str(),
            "created-time" | "last-edited-time" | "image"
        ),
        col_id: col.id.clone(),
        label: if col.name.is_empty() {
            col.column_type.clone()
        } else {
            col.name.clone()
        },
        value,
        is_empty,
        pills,
        url,
        checkbox,
        progress,
    }
}

pub(super) fn partition_view_columns<'a>(
    view: Option<&DatabaseView>,
    data: &'a DatabaseData,
) -> (Vec<&'a DatabaseColumn>, Vec<&'a DatabaseColumn>) {
    let mut visible = Vec::new();
    let mut hidden = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    if let Some(view) = view {
        for vc in &view.columns {
            if vc.id == "title" {
                continue;
            }
            if let Some(col) = data.columns.iter().find(|c| c.id == vc.id) {
                seen.insert(col.id.as_str());
                if vc.hide.unwrap_or(false) {
                    hidden.push(col);
                } else {
                    visible.push(col);
                }
            }
        }
    }
    for col in &data.columns {
        if col.id == "title" || col.column_type == "title" || seen.contains(col.id.as_str()) {
            continue;
        }
        visible.push(col);
    }
    (visible, hidden)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_editor::block_flow::FlowRect;
    use blocksuite_editor::database::{
        ColumnAction, ColumnMenuState, DatabaseAuthoringHit, DatabaseAuthoringHitKind,
        DatabaseFlowState, NumberFormat, handle_authoring_hit,
    };
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{
            BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
            ParagraphType,
        },
        session::PageDocSession,
    };
    use serde_json::json;

    use super::*;
    use crate::PlaygroundTheme;

    fn sample_entry(col_data: serde_json::Value, cell: Option<DatabaseCellValue>) -> FieldEntry {
        let col = DatabaseColumn {
            id: "col-num".into(),
            column_type: "number".into(),
            name: "Budget".into(),
            data: col_data,
        };
        let row = DatabaseRow {
            row_id: "r1".into(),
            title: RichText::default(),
            created_at: None,
        };
        let mut cells = BTreeMap::new();
        if let Some(value) = cell {
            cells.insert(("r1".into(), "col-num".into()), value);
        }
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![col.clone()],
            rows: vec![row.clone()],
            cells,
            views: Vec::new(),
        };
        format_field_entry(
            &col,
            &row,
            &data,
            PlaygroundTheme::Light,
            &|_| 0,
            &BTreeMap::new(),
            Locale::En,
        )
    }

    #[test]
    fn number_fields_match_format_number_cell_for_default_explicit_and_undo_decimals() {
        // Missing `decimal` must match `format_number_cell` across all 9 formats (default 0).
        for (fmt, _, _) in NumberFormat::ALL {
            for value in [1200.0_f64, 1200.25_f64] {
                let col_data = json!({ "format": fmt.wire() });
                let entry = sample_entry(col_data.clone(), Some(DatabaseCellValue::Number(value)));
                assert!(!entry.is_empty);
                assert_eq!(
                    entry.value,
                    format_number_cell(value, &col_data),
                    "missing decimal mismatch for {} ({value})",
                    fmt.wire()
                );
            }
        }
        assert_eq!(
            sample_entry(
                json!({ "format": "currencyUSD" }),
                Some(DatabaseCellValue::Number(1200.0))
            )
            .value,
            "\u{2066}$1,200\u{2069}"
        );
        assert_eq!(
            sample_entry(
                json!({ "format": "number" }),
                Some(DatabaseCellValue::Number(1200.25))
            )
            .value,
            "\u{2066}1200\u{2069}"
        );

        // Explicit decimal 0, 1, 2 must match `format_number_cell`.
        for dec in [0_u64, 1, 2] {
            for fmt in ["currencyUSD", "number", "percent"] {
                let col_data = json!({ "format": fmt, "decimal": dec });
                for value in [1200.0_f64, 1200.25_f64] {
                    let entry =
                        sample_entry(col_data.clone(), Some(DatabaseCellValue::Number(value)));
                    assert_eq!(entry.value, format_number_cell(value, &col_data));
                }
            }
        }

        // Empty / Null cell keeps the `-` empty placeholder.
        let empty = sample_entry(
            json!({ "format": "currencyUSD" }),
            Some(DatabaseCellValue::Null),
        );
        assert!(empty.is_empty);
        assert_eq!(empty.value, "-");

        // End-to-end CRDT Undo returning `decimal` to absent keeps record sheet == table cell.
        let mut session = PageDocSession::new("doc-record-num-undo", 71).expect("session");
        session
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Record Sheet Number Undo".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        session
            .add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
        session
            .add_block(
                "db",
                BlockSpec::Database(DatabaseSpec {
                    title: "DB".into(),
                    columns: vec![
                        DatabaseColumnSpec {
                            id: "title".into(),
                            column_type: "title".into(),
                            name: "Task".into(),
                            data: json!({}),
                        },
                        DatabaseColumnSpec {
                            id: "col-budget".into(),
                            column_type: "number".into(),
                            name: "Budget".into(),
                            data: json!({ "format": "currencyUSD" }),
                        },
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "v1".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({}),
                    }],
                    cells: BTreeMap::from([(
                        "r1".into(),
                        BTreeMap::from([(
                            "col-budget".into(),
                            DatabaseCellSpec::Json(json!(1200.25)),
                        )]),
                    )]),
                }),
                Some("note"),
                None,
                3,
            )
            .unwrap();
        session
            .add_block(
                "r1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Row 1".into(),
                },
                Some("db"),
                None,
                4,
            )
            .unwrap();

        let read_entry = |session: &PageDocSession| {
            let snap = session
                .read_verified_page_snapshot()
                .expect("snapshot")
                .into_snapshot();
            let root = snap.root.expect("root");
            let db_node = root.walk().find(|n| n.id == "db").expect("db block");
            let BlockContent::Database(db) = &db_node.content else {
                panic!("expected database");
            };
            let col = db
                .columns
                .iter()
                .find(|c| c.id == "col-budget")
                .expect("budget column");
            let row = db.rows.iter().find(|r| r.row_id == "r1").expect("row 1");
            let entry = format_field_entry(
                col,
                row,
                db,
                PlaygroundTheme::Light,
                &|_| 0,
                &BTreeMap::new(),
                Locale::En,
            );
            (
                entry.value,
                format_number_cell(1200.25, &col.data),
                col.data.clone(),
            )
        };

        let (before_sheet, before_cell, before_data) = read_entry(&session);
        assert!(before_data.get("decimal").is_none());
        assert_eq!(before_sheet, before_cell);
        assert_eq!(before_sheet, "\u{2066}$1,200\u{2069}");

        let mut flow = DatabaseFlowState::default();
        flow.authoring_mut("db").column_menu = Some(ColumnMenuState {
            column_id: "col-budget".into(),
            rename_draft: String::new(),
            type_submenu_open: false,
        });
        let hit = DatabaseAuthoringHit {
            rect: FlowRect::default(),
            kind: DatabaseAuthoringHitKind::ColumnAction(ColumnAction::AdjustNumberDecimals {
                delta: 1,
            }),
            scrolls_x: false,
        };
        let snap = session
            .read_verified_page_snapshot()
            .expect("snapshot")
            .into_snapshot();
        let BlockContent::Database(db_before) = &snap
            .root
            .as_ref()
            .expect("root")
            .walk()
            .find(|n| n.id == "db")
            .expect("db block")
            .content
        else {
            panic!("expected database");
        };
        let res = handle_authoring_hit(
            &mut session,
            &mut flow,
            "db",
            db_before,
            &hit,
            &|_| 0,
            &std::collections::BTreeMap::new(),
            10,
        )
        .unwrap();
        assert!(res.doc_mutated);
        let (edited_sheet, edited_cell, _) = read_entry(&session);
        assert_eq!(edited_sheet, edited_cell);
        assert_eq!(edited_sheet, "\u{2066}$1,200.3\u{2069}");

        session.undo().unwrap().expect("undo decimal change");
        let (undone_sheet, undone_cell, undone_data) = read_entry(&session);
        assert!(undone_data.get("decimal").is_none());
        assert_eq!(undone_sheet, undone_cell);
        assert_eq!(undone_sheet, "\u{2066}$1,200\u{2069}");
    }

    #[test]
    fn record_sheet_progress_and_created_time_match_v0275_edge_cases() {
        let mut data = DatabaseData {
            columns: vec![
                DatabaseColumn {
                    id: "prog".into(),
                    name: "Progress".into(),
                    column_type: "progress".into(),
                    data: serde_json::json!({}),
                },
                DatabaseColumn {
                    id: "ctime".into(),
                    name: "Created".into(),
                    column_type: "created-time".into(),
                    data: serde_json::json!({}),
                },
                DatabaseColumn {
                    id: "due".into(),
                    name: "Due".into(),
                    column_type: "date".into(),
                    data: serde_json::json!({}),
                },
            ],
            ..Default::default()
        };
        let row_zero = DatabaseRow {
            row_id: "r0".into(),
            title: RichText::default(),
            created_at: Some(0),
        };
        let row_ts = DatabaseRow {
            row_id: "r1".into(),
            title: RichText::default(),
            created_at: Some(1_772_980_542_000),
        };
        let row_over = DatabaseRow {
            row_id: "r2".into(),
            title: RichText::default(),
            created_at: None,
        };
        data.cells.insert(
            ("r0".into(), "prog".into()),
            DatabaseCellValue::Number(99.5),
        );
        data.cells
            .insert(("r0".into(), "due".into()), DatabaseCellValue::Integer(0));
        data.cells.insert(
            ("r1".into(), "prog".into()),
            DatabaseCellValue::Integer(100),
        );
        data.cells.insert(
            ("r2".into(), "prog".into()),
            DatabaseCellValue::Number(120.0),
        );

        let entry = |col_idx: usize, row: &DatabaseRow| {
            format_field_entry(
                &data.columns[col_idx],
                row,
                &data,
                PlaygroundTheme::Light,
                &|_| 0,
                &BTreeMap::new(),
                Locale::En,
            )
        };

        // Floating/out-of-range progress keeps raw label and strict == 100 completion.
        assert_eq!(
            entry(0, &row_zero).progress,
            Some((0.995, false, "\u{2066}99.5\u{2069}".into()))
        );
        assert_eq!(
            entry(0, &row_ts).progress,
            Some((1.0, true, "\u{2066}100\u{2069}".into()))
        );
        assert_eq!(
            entry(0, &row_over).progress,
            Some((1.0, false, "\u{2066}120\u{2069}".into()))
        );

        // created-time Some(0) renders blank/empty; non-zero renders normally; date Some(0) unaffected.
        let ctime_zero = entry(1, &row_zero);
        assert!(ctime_zero.is_empty);
        assert_eq!(ctime_zero.value, "-");

        let ctime_real = entry(1, &row_ts);
        assert!(!ctime_real.is_empty);
        assert_eq!(ctime_real.value, "\u{2066}2026-03-08 14:35:42\u{2069}");

        let date_zero = entry(2, &row_zero);
        assert!(!date_zero.is_empty);
        assert_eq!(date_zero.value, "\u{2066}1970/01/01\u{2069}");
    }
}

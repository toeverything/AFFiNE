//! Field formatting, view-column partitioning, and title-link classification for the record sheet.

use blocksuite_editor::i18n::{Key, Locale};
use blocksuite_playground_doc::read::{
    DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow, DatabaseView, RichText,
};

use crate::database::{
    format_database_created_time, format_database_date, format_database_number,
    format_database_progress, resolve_rich_text_plain, resolve_tag_color,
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
    pub(super) progress: Option<(f32, String)>,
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
            let pct = value.and_then(|v| v.as_i64()).unwrap_or(0).clamp(0, 100);
            let (ratio, lbl) = format_database_progress(pct);
            progress = Some((ratio, lbl));
            String::new()
        }
        ("number", Some(v)) => v
            .as_f64()
            .map(|n| {
                let fmt = col
                    .data
                    .get("format")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("number");
                let dec = col
                    .data
                    .get("decimal")
                    .and_then(serde_json::Value::as_u64)
                    .map(|d| d as usize);
                format_database_number(n, fmt, dec)
            })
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

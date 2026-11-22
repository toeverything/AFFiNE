//! Single-pass typed sort-key extraction and stable index merge sort for `affine:database`
//! views, aligned with `0.27.5` `core/sort/eval.ts`.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
};

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseData, DatabaseRow};
use serde_json::Value as JsonValue;

use super::query::row_cell_text_with_titles;

/// One parsed `sortBy` rule referencing a column id and direction.
#[derive(Clone, Copy, Debug)]
pub(super) struct ParsedSortRule<'a> {
    pub col_id: &'a str,
    pub desc: bool,
}

/// Extract active `(col_id, desc)` sort rules from a BlockSuite `view.sort` JSON object.
pub(super) fn parse_active_sort_rules(sort: Option<&JsonValue>) -> Vec<ParsedSortRule<'_>> {
    let Some(rules) = sort
        .and_then(|s| s.get("sortBy"))
        .and_then(JsonValue::as_array)
        .filter(|list| !list.is_empty())
    else {
        return Vec::new();
    };
    rules
        .iter()
        .filter_map(|rule| {
            let col_id = rule
                .get("ref")
                .and_then(|r| r.get("name"))
                .and_then(JsonValue::as_str)?;
            let desc = rule
                .get("desc")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            Some(ParsedSortRule { col_id, desc })
        })
        .collect()
}

#[derive(Debug)]
struct TextSegmentKey {
    num_prefix: Option<f64>,
    nfd_primary: String,
    nfd_full: Option<String>,
}

/// Pre-extracted column sort keys for one active sort rule across all candidate rows.
enum SortColumnKeys {
    Number(Vec<Option<f64>>),
    Bool(Vec<bool>),
    Select(Vec<Option<isize>>),
    MultiSelect(Vec<Option<Vec<isize>>>),
    Text(Vec<Option<Vec<TextSegmentKey>>>),
}

impl SortColumnKeys {
    fn extract(
        rows: &[&DatabaseRow],
        col_id: &str,
        data: &DatabaseData,
        page_titles: &BTreeMap<String, String>,
    ) -> Self {
        let col = data.columns.iter().find(|c| c.id == col_id);
        let col_type = if col_id == "title" {
            "title"
        } else {
            col.map_or("rich-text", |c| c.column_type.as_str())
        };
        let mut cell_key = (String::new(), col_id.to_string());
        match col_type {
            "number" | "progress" | "date" => {
                let mut keys = Vec::with_capacity(rows.len());
                for row in rows {
                    cell_key.0.clear();
                    cell_key.0.push_str(&row.row_id);
                    keys.push(
                        data.cells
                            .get(&cell_key)
                            .and_then(DatabaseCellValue::as_f64),
                    );
                }
                Self::Number(keys)
            }
            "created-time" => {
                let mut keys = Vec::with_capacity(rows.len());
                for row in rows {
                    cell_key.0.clear();
                    cell_key.0.push_str(&row.row_id);
                    let val = data
                        .cells
                        .get(&cell_key)
                        .and_then(DatabaseCellValue::as_f64)
                        .or(row.created_at.map(|ms| ms as f64));
                    keys.push(val);
                }
                Self::Number(keys)
            }
            "checkbox" => {
                let mut keys = Vec::with_capacity(rows.len());
                for row in rows {
                    cell_key.0.clear();
                    cell_key.0.push_str(&row.row_id);
                    keys.push(
                        data.cells
                            .get(&cell_key)
                            .and_then(DatabaseCellValue::as_bool)
                            .unwrap_or(false),
                    );
                }
                Self::Bool(keys)
            }
            "select" => {
                let options = col.map(|c| c.select_options()).unwrap_or_default();
                let mut opt_idx: HashMap<&str, isize> = HashMap::with_capacity(options.len());
                for (i, opt) in options.iter().enumerate() {
                    opt_idx.entry(opt.id.as_str()).or_insert(i as isize);
                }
                let mut keys = Vec::with_capacity(rows.len());
                for row in rows {
                    cell_key.0.clear();
                    cell_key.0.push_str(&row.row_id);
                    let val = data.cells.get(&cell_key).and_then(|v| match v {
                        DatabaseCellValue::Text(s) if !s.is_empty() => {
                            Some(opt_idx.get(s.as_str()).copied().unwrap_or(-1))
                        }
                        _ => None,
                    });
                    keys.push(val);
                }
                Self::Select(keys)
            }
            "multi-select" => {
                let options = col.map(|c| c.select_options()).unwrap_or_default();
                let mut opt_idx: HashMap<&str, isize> = HashMap::with_capacity(options.len());
                for (i, opt) in options.iter().enumerate() {
                    opt_idx.entry(opt.id.as_str()).or_insert(i as isize);
                }
                let mut keys = Vec::with_capacity(rows.len());
                for row in rows {
                    cell_key.0.clear();
                    cell_key.0.push_str(&row.row_id);
                    let val = data
                        .cells
                        .get(&cell_key)
                        .map(DatabaseCellValue::as_string_list)
                        .filter(|list| !list.is_empty())
                        .map(|list| {
                            list.iter()
                                .map(|id| opt_idx.get(id.as_str()).copied().unwrap_or(-1))
                                .collect()
                        });
                    keys.push(val);
                }
                Self::MultiSelect(keys)
            }
            _ => {
                let mut keys = Vec::with_capacity(rows.len());
                for row in rows {
                    let text = row_cell_text_with_titles(data, row, col_id, page_titles);
                    let val = (!text.is_empty()).then(|| extract_text_segments(&text));
                    keys.push(val);
                }
                Self::Text(keys)
            }
        }
    }

    #[inline]
    fn compare(&self, i: usize, j: usize, desc: bool) -> Ordering {
        match self {
            Self::Number(vals) => {
                compare_option_values(vals[i], vals[j], |x, y| x.total_cmp(&y), desc)
            }
            Self::Bool(vals) => {
                let ord = (vals[i] as u8).cmp(&(vals[j] as u8));
                if desc { ord.reverse() } else { ord }
            }
            Self::Select(vals) => compare_option_values(vals[i], vals[j], |x, y| x.cmp(&y), desc),
            Self::MultiSelect(vals) => {
                compare_option_values(vals[i].as_deref(), vals[j].as_deref(), Ord::cmp, desc)
            }
            Self::Text(vals) => compare_option_values(
                vals[i].as_deref(),
                vals[j].as_deref(),
                compare_text_segments,
                desc,
            ),
        }
    }
}

/// Sort `rows` by `rules` using single-pass typed key extraction and deterministic
/// stable index merge sort, materializing each surviving `DatabaseRow` once.
pub(super) fn sort_row_refs_with_rules(
    rows: &[&DatabaseRow],
    rules: &[ParsedSortRule<'_>],
    data: &DatabaseData,
    page_titles: &BTreeMap<String, String>,
) -> Vec<DatabaseRow> {
    if rows.len() < 2 || rules.is_empty() {
        return rows.iter().map(|&r| r.clone()).collect();
    }
    let columns: Vec<(SortColumnKeys, bool)> = rules
        .iter()
        .map(|rule| {
            (
                SortColumnKeys::extract(rows, rule.col_id, data, page_titles),
                rule.desc,
            )
        })
        .collect();
    let indices = stable_merge_sort_indices(rows.len(), |a, b| {
        for (keys, desc) in &columns {
            let ord = keys.compare(a, b, *desc);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    });
    indices.into_iter().map(|idx| rows[idx].clone()).collect()
}

/// Deterministic stable merge sort over row indices `0..n` mirroring ECMAScript
/// `Array.prototype.sort` (never panicking under Rust `slice::sort_by` strict-weak-order
/// checks when `0.27.5` `compareList` returns `0` on matching shorter dot-separated prefixes).
fn stable_merge_sort_indices(
    n: usize,
    mut cmp: impl FnMut(usize, usize) -> Ordering,
) -> Vec<usize> {
    let mut items: Vec<usize> = (0..n).collect();
    if n < 2 {
        return items;
    }
    let mut buf = vec![0_usize; n];
    let mut width = 1_usize;
    while width < n {
        let mut left = 0_usize;
        while left < n {
            let mid = (left + width).min(n);
            let right = (left + 2 * width).min(n);
            let (mut i, mut j, mut k) = (left, mid, left);
            while i < mid && j < right {
                if cmp(items[i], items[j]) != Ordering::Greater {
                    buf[k] = items[i];
                    i += 1;
                } else {
                    buf[k] = items[j];
                    j += 1;
                }
                k += 1;
            }
            if i < mid {
                let rem = mid - i;
                buf[k..k + rem].copy_from_slice(&items[i..mid]);
                k += rem;
            }
            if j < right {
                let rem = right - j;
                buf[k..k + rem].copy_from_slice(&items[j..right]);
            }
            left += 2 * width;
        }
        std::mem::swap(&mut items, &mut buf);
        width *= 2;
    }
    items
}

#[inline]
fn compare_option_values<T>(
    a: Option<T>,
    b: Option<T>,
    cmp: impl FnOnce(T, T) -> Ordering,
    desc: bool,
) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(va), Some(vb)) => {
            let ord = cmp(va, vb);
            if desc { ord.reverse() } else { ord }
        }
    }
}

/// Aligns with `0.27.5` `core/sort/eval.ts` `compareString` & `compareList`:
/// dot-separated segments, lowercase, JS `Number.parseInt(low)` prefix integers
/// (including `0x`/`0X` hex prefixes) sort before non-numeric segments, NFD canonical
/// base-before-diacritic collation aligns `"École"` == `"E\u{0301}cole"` and `"École"` < `"Zulu"`,
/// and matching shorter prefixes return `Ordering::Equal` (`compareList` line 48).
fn extract_text_segments(text: &str) -> Vec<TextSegmentKey> {
    use unicode_normalization::UnicodeNormalization as _;
    text.split('.')
        .map(|seg| {
            let low = seg.to_lowercase();
            let num_prefix = js_parse_int_prefix(&low);
            if low.is_ascii() {
                TextSegmentKey {
                    num_prefix,
                    nfd_primary: low,
                    nfd_full: None,
                }
            } else {
                let full: String = low.nfd().collect();
                let primary: String = full
                    .chars()
                    .filter(|&c| !is_combining_diacritic(c))
                    .collect();
                let nfd_full = (full != primary).then_some(full);
                TextSegmentKey {
                    num_prefix,
                    nfd_primary: primary,
                    nfd_full,
                }
            }
        })
        .collect()
}

#[inline]
fn compare_text_segments(a: &[TextSegmentKey], b: &[TextSegmentKey]) -> Ordering {
    for (sa, sb) in a.iter().zip(b.iter()) {
        let ord = match (sa.num_prefix, sb.num_prefix) {
            (Some(na), Some(nb)) => na.total_cmp(&nb).then_with(|| compare_nfd_segment(sa, sb)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => compare_nfd_segment(sa, sb),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

#[inline]
fn compare_nfd_segment(a: &TextSegmentKey, b: &TextSegmentKey) -> Ordering {
    a.nfd_primary.cmp(&b.nfd_primary).then_with(|| {
        a.nfd_full
            .as_deref()
            .unwrap_or(&a.nfd_primary)
            .cmp(b.nfd_full.as_deref().unwrap_or(&b.nfd_primary))
    })
}

fn is_combining_diacritic(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

fn js_parse_int_prefix(s: &str) -> Option<f64> {
    let trimmed = s.trim_start();
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let (sign, mut i) = match bytes[0] {
        b'-' => (-1.0_f64, 1_usize),
        b'+' => (1.0_f64, 1_usize),
        _ => (1.0_f64, 0_usize),
    };
    let (radix, digit_pred): (f64, fn(u8) -> Option<u8>) =
        if i + 2 <= bytes.len() && bytes[i] == b'0' && matches!(bytes[i + 1], b'x' | b'X') {
            i += 2;
            (16.0, |b| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            })
        } else {
            (10.0, |b| b.is_ascii_digit().then(|| b - b'0'))
        };
    let start = i;
    let mut acc = 0.0_f64;
    while i < bytes.len() {
        let Some(d) = digit_pred(bytes[i]) else {
            break;
        };
        acc = acc * radix + f64::from(d);
        i += 1;
    }
    if i == start {
        return None;
    }
    Some(if acc == 0.0 { 0.0 } else { sign * acc })
}

#[cfg(test)]
pub(super) fn compare_sort_string(a: &str, b: &str) -> Ordering {
    let ka = extract_text_segments(a);
    let kb = extract_text_segments(b);
    compare_text_segments(&ka, &kb)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{
        DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseGroupBy, DatabaseGroupProperty,
        DatabaseRow, DatabaseView, DatabaseViewMode, RichText,
    };
    use serde_json::json;

    use crate::database::{filter_and_sort_view_rows, group_view_rows_with_titles};

    fn rt(plain: &str) -> RichText {
        RichText {
            plain: plain.into(),
            delta: vec![],
        }
    }

    fn linked_rt(page_id: &str) -> RichText {
        let mut m = y_octo::AHashMap::default();
        m.insert("type".to_string(), y_octo::Any::String("LinkedPage".into()));
        m.insert("pageId".to_string(), y_octo::Any::String(page_id.into()));
        let mut fmt = BTreeMap::new();
        fmt.insert("reference".to_string(), y_octo::Any::Object(Box::new(m)));
        RichText {
            plain: " ".into(),
            delta: vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(" ".into()),
                format: Some(fmt),
            }],
        }
    }

    #[test]
    fn sort_key_table_driven_semantics_multi_col_empty_tail_nfd_stability_and_linked_titles() {
        let mut cells = BTreeMap::new();
        // Multi-column: priority (select: p0 < p1) then score (number), plus empty values.
        cells.insert(
            ("r1".into(), "col-pri".into()),
            DatabaseCellValue::Text("p1".into()),
        );
        cells.insert(
            ("r1".into(), "col-num".into()),
            DatabaseCellValue::Number(10.0),
        );
        cells.insert(
            ("r1".into(), "col-txt".into()),
            DatabaseCellValue::Text("Zulu".into()),
        );

        cells.insert(
            ("r2".into(), "col-pri".into()),
            DatabaseCellValue::Text("p0".into()),
        );
        cells.insert(
            ("r2".into(), "col-num".into()),
            DatabaseCellValue::Number(20.0),
        );
        cells.insert(
            ("r2".into(), "col-txt".into()),
            DatabaseCellValue::Text("École".into()),
        );

        cells.insert(
            ("r3".into(), "col-pri".into()),
            DatabaseCellValue::Text("p0".into()),
        );
        cells.insert(
            ("r3".into(), "col-num".into()),
            DatabaseCellValue::Number(20.0),
        );
        cells.insert(
            ("r3".into(), "col-txt".into()),
            DatabaseCellValue::Text("E\u{0301}cole".into()),
        );

        // r4 has p0 but empty number & text (must stay at tail in BOTH asc and desc).
        cells.insert(
            ("r4".into(), "col-pri".into()),
            DatabaseCellValue::Text("p0".into()),
        );

        // r5 has empty priority & score 5.
        cells.insert(
            ("r5".into(), "col-num".into()),
            DatabaseCellValue::Number(5.0),
        );
        cells.insert(
            ("r5".into(), "col-txt".into()),
            DatabaseCellValue::Text("1.2".into()),
        );

        // r6 has dot-prefix "1" to exercise non-strict-weak-order compareList without panic.
        cells.insert(
            ("r6".into(), "col-txt".into()),
            DatabaseCellValue::Text("1".into()),
        );

        let rows = vec![
            DatabaseRow {
                row_id: "r1".into(),
                title: linked_rt("p-b"),
                created_at: Some(100),
            },
            DatabaseRow {
                row_id: "r2".into(),
                title: linked_rt("p-a"),
                created_at: Some(200),
            },
            DatabaseRow {
                row_id: "r3".into(),
                title: rt("Beta"),
                created_at: Some(300),
            },
            DatabaseRow {
                row_id: "r4".into(),
                title: rt(""),
                created_at: None,
            },
            DatabaseRow {
                row_id: "r5".into(),
                title: rt("Alpha"),
                created_at: Some(50),
            },
            DatabaseRow {
                row_id: "r6".into(),
                title: rt("1.1"),
                created_at: Some(75),
            },
        ];

        let data = DatabaseData {
            title: rt("Sort Spec"),
            columns: vec![
                DatabaseColumn {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-pri".into(),
                    column_type: "select".into(),
                    name: "Priority".into(),
                    data: json!({ "options": [
                        { "id": "p0", "value": "High", "color": "" },
                        { "id": "p1", "value": "Low", "color": "" }
                    ]}),
                },
                DatabaseColumn {
                    id: "col-num".into(),
                    column_type: "number".into(),
                    name: "Score".into(),
                    data: json!({}),
                },
                DatabaseColumn {
                    id: "col-txt".into(),
                    column_type: "rich-text".into(),
                    name: "Note".into(),
                    data: json!({}),
                },
            ],
            views: vec![],
            cells,
            rows,
        };

        let make_view = |sort: Option<serde_json::Value>| DatabaseView {
            id: "v1".into(),
            name: "Table".into(),
            mode: DatabaseViewMode::Table,
            columns: vec![],
            filter: None,
            sort,
            group_by: None,
            group_properties: vec![],
            header: None,
            date: None,
            card: None,
            ui: None,
            extra: BTreeMap::new(),
        };

        let titles_v1 = BTreeMap::from([
            ("p-a".to_string(), "Gamma".to_string()),
            ("p-b".to_string(), "Delta".to_string()),
        ]);
        let titles_v2 = BTreeMap::from([
            ("p-a".to_string(), "Zebra".to_string()),
            ("p-b".to_string(), "Aardvark".to_string()),
        ]);

        let cases: Vec<(
            &str,
            Option<serde_json::Value>,
            &BTreeMap<String, String>,
            Vec<&str>,
        )> = vec![
            (
                "no filter no sort preserves source order",
                None,
                &titles_v1,
                vec!["r1", "r2", "r3", "r4", "r5", "r6"],
            ),
            (
                "multi-col priority asc + num desc keeps empty tail and equal stability",
                Some(json!({ "sortBy": [
                    { "ref": { "name": "col-pri" }, "desc": false },
                    { "ref": { "name": "col-num" }, "desc": true }
                ]})),
                &titles_v1,
                vec!["r2", "r3", "r4", "r1", "r5", "r6"],
            ),
            (
                "number desc still puts empty rows at tail",
                Some(json!({ "sortBy": [{ "ref": { "name": "col-num" }, "desc": true }] })),
                &titles_v1,
                vec!["r2", "r3", "r1", "r5", "r4", "r6"],
            ),
            (
                "nfd diacritic folding and dot-prefix non-strict-weak-order asc",
                Some(json!({ "sortBy": [{ "ref": { "name": "col-txt" }, "desc": false }] })),
                &titles_v1,
                vec!["r5", "r6", "r2", "r3", "r1", "r4"],
            ),
            (
                "linked page title sort v1",
                Some(json!({ "sortBy": [{ "ref": { "name": "title" }, "desc": false }] })),
                &titles_v1,
                vec!["r6", "r5", "r3", "r1", "r2", "r4"],
            ),
            (
                "linked page title sort reflects title update v2",
                Some(json!({ "sortBy": [{ "ref": { "name": "title" }, "desc": false }] })),
                &titles_v2,
                vec!["r6", "r1", "r5", "r3", "r2", "r4"],
            ),
        ];

        for (name, sort, titles, expected) in cases {
            let view = make_view(sort);
            let ordered = filter_and_sort_view_rows(&view, &data, titles);
            let actual: Vec<&str> = ordered.iter().map(|r| r.row_id.as_str()).collect();
            assert_eq!(actual, expected, "case: {name}");
        }
    }

    #[test]
    fn kanban_unsorted_lane_preserves_table_row_order() {
        let mut cells = BTreeMap::new();
        cells.insert(
            ("r1".into(), "col-pri".into()),
            DatabaseCellValue::Text("p1".into()),
        );
        cells.insert(
            ("r2".into(), "col-pri".into()),
            DatabaseCellValue::Text("p0".into()),
        );
        cells.insert(
            ("r3".into(), "col-pri".into()),
            DatabaseCellValue::Text("p0".into()),
        );
        cells.insert(
            ("r4".into(), "col-pri".into()),
            DatabaseCellValue::Text("p0".into()),
        );
        let data = DatabaseData {
            title: rt("Board Order"),
            columns: vec![DatabaseColumn {
                id: "col-pri".into(),
                column_type: "select".into(),
                name: "Priority".into(),
                data: json!({ "options": [
                    { "id": "p0", "value": "High", "color": "" },
                    { "id": "p1", "value": "Low", "color": "" }
                ]}),
            }],
            views: vec![],
            cells,
            rows: vec![
                DatabaseRow {
                    row_id: "r1".into(),
                    title: rt("One"),
                    created_at: None,
                },
                DatabaseRow {
                    row_id: "r2".into(),
                    title: rt("Two"),
                    created_at: None,
                },
                DatabaseRow {
                    row_id: "r3".into(),
                    title: rt("Three"),
                    created_at: None,
                },
                DatabaseRow {
                    row_id: "r4".into(),
                    title: rt("Four"),
                    created_at: None,
                },
            ],
        };
        let kanban_view = DatabaseView {
            id: "v-kanban".into(),
            name: "Board".into(),
            mode: DatabaseViewMode::Kanban,
            columns: vec![],
            filter: None,
            sort: None,
            group_by: None,
            group_properties: vec![DatabaseGroupProperty {
                key: "p0".into(),
                hide: false,
                manually_card_sort: vec![],
            }],
            header: None,
            date: None,
            card: None,
            ui: None,
            extra: BTreeMap::new(),
        };
        let group_by = DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "col-pri".into(),
            name: "select".into(),
            sort: None,
            hide_empty: Some(false),
        };
        let titles = BTreeMap::new();
        let ordered = filter_and_sort_view_rows(&kanban_view, &data, &titles);
        let buckets = group_view_rows_with_titles(
            &ordered,
            &kanban_view,
            &group_by,
            &data,
            0,
            &|_| 0,
            &titles,
        );
        let p0_bucket = buckets.iter().find(|b| b.key == "p0").expect("p0 bucket");
        let p0_ids: Vec<&str> = p0_bucket.rows.iter().map(|r| r.row_id.as_str()).collect();
        assert_eq!(p0_ids, vec!["r2", "r3", "r4"]);
    }
}

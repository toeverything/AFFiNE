use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as JsonValue;
use y_octo::{Any, SessionReadValue, TypeIdentity, TypeTarget};

use crate::{DocResult, session::PageDocSession};

use super::database_views::parse_views;
use super::{
    BlockContent, BlockNode, DatabaseView, MAX_BLOCK_DEPTH, RawBlock, RichText, SnapshotReadMode,
    SnapshotReader, any_as_f64,
};

pub(super) fn read_child_ids(page: &PageDocSession, target: &TypeTarget) -> DocResult<Vec<String>> {
    let Some(SessionReadValue::Array(arr)) = page.inner().get_map_value(target, "sys:children")?
    else {
        return Ok(Vec::new());
    };
    Ok(page
        .inner()
        .read_array(&TypeTarget::Identity(arr))?
        .into_iter()
        .filter_map(|v| match v {
            SessionReadValue::Any(Any::String(s)) => Some(s),
            _ => None,
        })
        .collect())
}

/// One option entry inside a `select` or `multi-select` database column's `data.options`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseSelectOption {
    pub id: String,
    pub value: String,
    pub color: String,
}

/// One column schema entry from `prop:columns` of an `affine:database` block.
#[derive(Debug, Clone, PartialEq)]
pub struct DatabaseColumn {
    pub id: String,
    pub column_type: String,
    pub name: String,
    pub data: JsonValue,
}

impl DatabaseColumn {
    /// Parse `data.options` for `select` / `multi-select` columns.
    pub fn select_options(&self) -> Vec<DatabaseSelectOption> {
        let Some(items) = self.data.get("options").and_then(JsonValue::as_array) else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| {
                let obj = item.as_object()?;
                let id = obj.get("id")?.as_str()?.to_string();
                let value = obj
                    .get("value")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string();
                let color = obj
                    .get("color")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("var(--affine-tag-gray)")
                    .to_string();
                Some(DatabaseSelectOption { id, value, color })
            })
            .collect()
    }
}

/// One typed cell value inside `prop:cells[rowId][columnId].value`.
#[derive(Debug, Clone, PartialEq)]
pub enum DatabaseCellValue {
    RichText(RichText),
    Text(String),
    MultiSelect(Vec<String>),
    Number(f64),
    Integer(i64),
    Bool(bool),
    Null,
    Json(JsonValue),
}

fn parse_finite_number_str(s: &str) -> Option<f64> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<f64>().ok().filter(|n| n.is_finite())
}

impl DatabaseCellValue {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) if n.is_finite() => Some(*n),
            Self::Integer(n) => Some(*n as f64),
            Self::Text(s) => parse_finite_number_str(s),
            Self::RichText(rt) => parse_finite_number_str(&rt.plain),
            Self::Json(v) => v
                .as_f64()
                .filter(|n| n.is_finite())
                .or_else(|| v.as_str().and_then(parse_finite_number_str)),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(n) => Some(*n),
            Self::Number(n) if n.is_finite() => Some(*n as i64),
            Self::Text(s) => {
                let trimmed = s.trim();
                trimmed
                    .parse::<i64>()
                    .ok()
                    .or_else(|| parse_finite_number_str(trimmed).map(|n| n as i64))
            }
            Self::RichText(rt) => {
                let trimmed = rt.plain.trim();
                trimmed
                    .parse::<i64>()
                    .ok()
                    .or_else(|| parse_finite_number_str(trimmed).map(|n| n as i64))
            }
            Self::Json(v) => v
                .as_i64()
                .or_else(|| v.as_f64().filter(|n| n.is_finite()).map(|n| n as i64))
                .or_else(|| {
                    v.as_str()
                        .and_then(parse_finite_number_str)
                        .map(|n| n as i64)
                }),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Json(v) => v.as_bool(),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            Self::RichText(rt) => Some(rt.plain.as_str()),
            Self::Json(v) => v.as_str(),
            _ => None,
        }
    }

    pub fn as_string_list(&self) -> Vec<String> {
        match self {
            Self::MultiSelect(items) => items.clone(),
            Self::Text(s) if !s.is_empty() => vec![s.clone()],
            Self::Json(JsonValue::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::Null => true,
            Self::Text(s) => s.is_empty(),
            Self::RichText(rt) => rt.is_empty(),
            Self::MultiSelect(items) => items.is_empty(),
            Self::Json(JsonValue::Null) => true,
            Self::Json(JsonValue::String(s)) => s.is_empty(),
            Self::Json(JsonValue::Array(items)) => items.is_empty(),
            _ => false,
        }
    }
}

/// One row entry of an `affine:database` block, derived from its child block (`affine:paragraph` / `affine:list`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DatabaseRow {
    pub row_id: String,
    pub title: RichText,
    pub created_at: Option<i64>,
}

/// Borrowed composite-key lookup trait for `BTreeMap<(String, String), _>` without
/// allocating temporary `String`s or changing public `cells` field types.
pub(super) trait CellKeyLookup {
    fn key_pair(&self) -> (&str, &str);
}

impl CellKeyLookup for (String, String) {
    #[inline]
    fn key_pair(&self) -> (&str, &str) {
        (self.0.as_str(), self.1.as_str())
    }
}

impl CellKeyLookup for (&str, &str) {
    #[inline]
    fn key_pair(&self) -> (&str, &str) {
        *self
    }
}

impl PartialEq for dyn CellKeyLookup + '_ {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.key_pair() == other.key_pair()
    }
}

impl Eq for dyn CellKeyLookup + '_ {}

impl PartialOrd for dyn CellKeyLookup + '_ {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for dyn CellKeyLookup + '_ {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key_pair().cmp(&other.key_pair())
    }
}

impl<'a> std::borrow::Borrow<dyn CellKeyLookup + 'a> for (String, String) {
    #[inline]
    fn borrow(&self) -> &(dyn CellKeyLookup + 'a) {
        self
    }
}

/// Typed `affine:database` content read from `prop:title`, `prop:columns`, `prop:cells`, `prop:views`,
/// and child row blocks (`sys:children`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DatabaseData {
    pub title: RichText,
    pub columns: Vec<DatabaseColumn>,
    pub rows: Vec<DatabaseRow>,
    pub cells: BTreeMap<(String, String), DatabaseCellValue>,
    pub views: Vec<DatabaseView>,
}

impl DatabaseData {
    /// Look up one cell by `(row_id, column_id)` without allocating key strings.
    #[inline]
    pub fn cell(&self, row_id: &str, column_id: &str) -> Option<&DatabaseCellValue> {
        let key = (row_id, column_id);
        self.cells.get(&key as &dyn CellKeyLookup)
    }

    /// Iterate `(column_id, value)` pairs for `row_id` in column-id order without allocating.
    #[inline]
    pub fn row_cells(&self, row_id: &str) -> impl Iterator<Item = (&str, &DatabaseCellValue)> {
        let start = (row_id, "");
        self.cells
            .range::<dyn CellKeyLookup, _>((
                std::ops::Bound::Included(&start as &dyn CellKeyLookup),
                std::ops::Bound::Unbounded,
            ))
            .take_while(move |((r, _), _)| r == row_id)
            .map(|((_, col_id), value)| (col_id.as_str(), value))
    }
}

impl SnapshotReader<'_> {
    pub(super) fn read_database(
        &self,
        block: &RawBlock,
        props: &BTreeMap<String, JsonValue>,
        children: &[BlockNode],
    ) -> DocResult<DatabaseData> {
        let entries = &block.entries;
        let title = self.rich_text(entries.get("prop:title"))?;
        let columns = parse_columns(props.get("prop:columns"));
        let views = parse_views(props.get("prop:views"));
        let cells = self.read_database_cells(
            entries.get("prop:cells"),
            props.get("prop:cells"),
            SnapshotReadMode::Full,
        )?;
        let rows = children
            .iter()
            .map(|child| {
                let title = match &child.content {
                    BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                        text.clone()
                    }
                    _ => RichText::default(),
                };
                let created_at = child
                    .props
                    .get("prop:meta:createdAt")
                    .and_then(json_as_i64)
                    .or_else(|| {
                        self.raw
                            .get(&child.id)
                            .and_then(|raw| raw.entries.get("sys:createdAt"))
                            .and_then(|v| match v {
                                SessionReadValue::Any(any) => any_as_f64(any).map(|n| n as i64),
                                _ => None,
                            })
                    });
                DatabaseRow {
                    row_id: child.id.clone(),
                    title,
                    created_at,
                }
            })
            .collect();
        Ok(DatabaseData {
            title,
            columns,
            rows,
            cells,
            views,
        })
    }

    pub(super) fn read_database_searchable(
        &mut self,
        blocks: &[(String, TypeIdentity)],
        target: &TypeTarget,
        depth: usize,
    ) -> DocResult<DatabaseData> {
        let (s, m) = (self.page.inner(), SnapshotReadMode::Searchable);
        let mut rows = Vec::new();
        if depth < MAX_BLOCK_DEPTH {
            for cid in read_child_ids(self.page, target)? {
                let Ok(idx) = blocks.binary_search_by(|(k, _)| k.as_str().cmp(&cid)) else {
                    continue;
                };
                if !self.visited.insert(cid.clone()) {
                    continue;
                }
                let ct = TypeTarget::Identity(blocks[idx].1.clone());
                if depth + 1 < MAX_BLOCK_DEPTH {
                    for gid in read_child_ids(self.page, &ct)? {
                        self.visit_searchable(blocks, &gid, depth + 2, false)?;
                    }
                }
                let f = super::string(s.get_map_value(&ct, "sys:flavour")?.as_ref());
                let title = match f.as_deref() {
                    Some("affine:paragraph" | "affine:list") => {
                        self.rich_text_with_mode(s.get_map_value(&ct, "prop:text")?.as_ref(), m)?
                    }
                    _ => RichText::default(),
                };
                rows.push(DatabaseRow {
                    row_id: cid,
                    title,
                    created_at: None,
                });
            }
        }
        let title = self.rich_text_with_mode(s.get_map_value(target, "prop:title")?.as_ref(), m)?;
        let cols = s
            .get_map_value(target, "prop:columns")?
            .map(|v| self.page.export_y_value(&v))
            .transpose()?;
        let cells =
            self.read_database_cells(s.get_map_value(target, "prop:cells")?.as_ref(), None, m)?;
        Ok(DatabaseData {
            title,
            columns: parse_columns(cols.as_ref()),
            rows,
            cells,
            views: Vec::new(),
        })
    }

    fn read_database_cells(
        &self,
        raw_value: Option<&SessionReadValue>,
        normalized: Option<&JsonValue>,
        mode: SnapshotReadMode,
    ) -> DocResult<BTreeMap<(String, String), DatabaseCellValue>> {
        let mut cells = BTreeMap::new();
        let session = self.page.inner();
        if let Some(SessionReadValue::Map(id)) = raw_value {
            for (row_id, row_val) in session.read_map(&TypeTarget::Identity(id.clone()))? {
                match row_val {
                    SessionReadValue::Map(rm) => {
                        for (k, v) in session.read_map(&TypeTarget::Identity(rm))? {
                            let val = self.decode_database_cell_entry(v, mode)?;
                            cells.insert((row_id.clone(), k), val);
                        }
                    }
                    SessionReadValue::Any(Any::Object(obj)) => {
                        for (k, v) in *obj {
                            let val =
                                self.decode_database_cell_entry(SessionReadValue::Any(v), mode)?;
                            cells.insert((row_id.clone(), k), val);
                        }
                    }
                    _ => {}
                }
            }
            return Ok(cells);
        }
        let exp = normalized
            .is_none()
            .then_some(raw_value)
            .flatten()
            .map(|r| self.page.export_y_value(r))
            .transpose()?;
        if let Some(JsonValue::Object(rows)) = normalized.or(exp.as_ref()) {
            for (row_id, row_val) in rows {
                for (k, v) in row_val.as_object().into_iter().flatten() {
                    let val = v.get("value").map(|v| decode_json_cell_value(v, mode));
                    cells.insert(
                        (row_id.clone(), k.clone()),
                        val.unwrap_or(DatabaseCellValue::Null),
                    );
                }
            }
        }
        Ok(cells)
    }

    fn decode_database_cell_entry(
        &self,
        cell_val: SessionReadValue,
        mode: SnapshotReadMode,
    ) -> DocResult<DatabaseCellValue> {
        match cell_val {
            SessionReadValue::Map(id) => {
                let v = self
                    .page
                    .inner()
                    .get_map_value(&TypeTarget::Identity(id), "value")?;
                v.map_or(Ok(DatabaseCellValue::Null), |v| {
                    self.decode_cell_value(&v, mode)
                })
            }
            SessionReadValue::Any(Any::Object(obj)) => Ok(obj
                .get("value")
                .map(|v| decode_any_cell_value(v, mode))
                .unwrap_or(DatabaseCellValue::Null)),
            other => self.decode_cell_value(&other, mode),
        }
    }

    pub(super) fn decode_cell_value(
        &self,
        value: &SessionReadValue,
        mode: SnapshotReadMode,
    ) -> DocResult<DatabaseCellValue> {
        match value {
            SessionReadValue::Text(_) => Ok(DatabaseCellValue::RichText(
                self.rich_text_with_mode(Some(value), mode)?,
            )),
            SessionReadValue::Any(any) => Ok(decode_any_cell_value(any, mode)),
            SessionReadValue::Array(arr_id) => {
                let items = self
                    .page
                    .inner()
                    .read_array(&TypeTarget::Identity(arr_id.clone()))?;
                let strings: Option<Vec<_>> = items
                    .iter()
                    .map(|i| match i {
                        SessionReadValue::Any(Any::String(s)) => Some(s.clone()),
                        _ => None,
                    })
                    .collect();
                match strings {
                    Some(s) => Ok(DatabaseCellValue::MultiSelect(dedup_strings(s))),
                    None => Ok(decode_json_cell_value(
                        &self.page.export_y_value(value)?,
                        mode,
                    )),
                }
            }
            _ => Ok(decode_json_cell_value(
                &self.page.export_y_value(value)?,
                mode,
            )),
        }
    }
}

fn dedup_strings(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for s in items {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn decode_any_cell_value(any: &Any, mode: SnapshotReadMode) -> DatabaseCellValue {
    if let Some(ops) = crate::session::parse_legacy_delta_any(any) {
        let mut rich = super::coalesce_delta(ops);
        if mode == SnapshotReadMode::Searchable {
            rich.delta.clear();
        }
        return DatabaseCellValue::RichText(rich);
    }
    match any {
        Any::Null | Any::Undefined => DatabaseCellValue::Null,
        Any::True => DatabaseCellValue::Bool(true),
        Any::False => DatabaseCellValue::Bool(false),
        Any::Integer(v) => DatabaseCellValue::Integer(i64::from(*v)),
        Any::BigInt64(v) => DatabaseCellValue::Integer(*v),
        Any::Float32(v) => DatabaseCellValue::Number(f64::from(v.0)),
        Any::Float64(v) => DatabaseCellValue::Number(v.0),
        Any::String(s) => DatabaseCellValue::Text(s.clone()),
        Any::Array(items) if items.iter().all(|v| matches!(v, Any::String(_))) => {
            DatabaseCellValue::MultiSelect(dedup_strings(items.iter().filter_map(|v| match v {
                Any::String(s) => Some(s.clone()),
                _ => None,
            })))
        }
        other => DatabaseCellValue::Json(serde_json::to_value(other).unwrap_or(JsonValue::Null)),
    }
}

fn decode_json_cell_value(value: &JsonValue, mode: SnapshotReadMode) -> DatabaseCellValue {
    match value {
        JsonValue::Null => DatabaseCellValue::Null,
        JsonValue::Bool(b) => DatabaseCellValue::Bool(*b),
        JsonValue::Number(n) => n
            .as_i64()
            .map(DatabaseCellValue::Integer)
            .unwrap_or_else(|| DatabaseCellValue::Number(n.as_f64().unwrap_or(0.0))),
        JsonValue::String(s) => DatabaseCellValue::Text(s.clone()),
        JsonValue::Array(_) | JsonValue::Object(_) => serde_json::from_value::<Any>(value.clone())
            .ok()
            .map(|any| decode_any_cell_value(&any, mode))
            .unwrap_or_else(|| DatabaseCellValue::Json(value.clone())),
    }
}

fn parse_columns(value: Option<&JsonValue>) -> Vec<DatabaseColumn> {
    let Some(items) = value.and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let id = obj.get("id")?.as_str()?.to_string();
            let column_type = obj
                .get("type")
                .and_then(JsonValue::as_str)
                .unwrap_or("rich-text")
                .into();
            let name = obj
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .into();
            let data = obj
                .get("data")
                .cloned()
                .unwrap_or_else(|| JsonValue::Object(Default::default()));
            Some(DatabaseColumn {
                id,
                column_type,
                name,
                data,
            })
        })
        .collect()
}

fn json_as_i64(value: &JsonValue) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().filter(|n| n.is_finite()).map(|n| n as i64))
}

impl PageDocSession {
    /// Decode a single database cell `SessionReadValue` (`Text`, `Array`, `Map`, or `Any`) via the
    /// single authoritative [`SnapshotReader::decode_cell_value`] path.
    pub(crate) fn decode_database_cell_read_value(
        &self,
        value: &SessionReadValue,
    ) -> DocResult<DatabaseCellValue> {
        let reader = SnapshotReader {
            page: self,
            raw: BTreeMap::new(),
            visited: BTreeSet::new(),
        };
        reader.decode_cell_value(value, SnapshotReadMode::Full)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{CellKeyLookup, DatabaseCellValue, DatabaseData};
    use crate::read::{RichText, TableCell, TableData};

    #[test]
    fn database_and_table_cell_lookup_matches_btree_keys_and_boundaries() {
        let pairs: [(&str, &str, i64); 10] = [
            ("", "", 0),
            ("", "a", 1),
            ("a", "", 2),
            ("a", "bc", 3),
            ("ab", "c", 4),
            ("row-1", "col-0", 5),
            ("row-1", "col-10", 6),
            ("row-10", "col-0", 7),
            ("行-1", "列-é", 8),
            ("行-1", "列-e\u{0301}", 9),
        ];
        let mut db = DatabaseData::default();
        let mut tbl = TableData::default();
        for &(r, c, n) in &pairs {
            db.cells.insert(
                (r.to_string(), c.to_string()),
                DatabaseCellValue::Integer(n),
            );
            tbl.cells.insert(
                (r.to_string(), c.to_string()),
                TableCell {
                    text: RichText {
                        plain: format!("cell-{n}"),
                        delta: Vec::new(),
                    },
                },
            );
        }

        // Trait object reference is a 2-word stack fat pointer.
        assert_eq!(
            std::mem::size_of::<&dyn CellKeyLookup>(),
            2 * std::mem::size_of::<usize>()
        );

        // Hits match owned-tuple lookups by both value and reference identity.
        for &(r, c, n) in &pairs {
            let owned = (r.to_string(), c.to_string());
            let db_got = db.cell(r, c).expect("db cell hit");
            let db_ref = db.cells.get(&owned).expect("owned db hit");
            assert_eq!(db_got, &DatabaseCellValue::Integer(n));
            assert!(std::ptr::eq(db_got, db_ref));

            let tbl_got = tbl.cell(r, c).expect("table cell hit");
            let tbl_ref = tbl.cells.get(&owned).expect("owned table hit");
            assert_eq!(tbl_got.text.plain, format!("cell-{n}"));
            assert!(std::ptr::eq(tbl_got, tbl_ref));
        }

        // Boundary misses (including prefix/concatenation collisions).
        for &(r, c) in &[
            ("a", "b"),
            ("ab", ""),
            ("abc", ""),
            ("row-1", "col-1"),
            ("row-1", ""),
            ("row-2", "col-0"),
            ("行-1", "列-e"),
            ("missing", "col-0"),
        ] {
            assert_eq!(db.cell(r, c), None, "db miss ({r:?}, {c:?})");
            assert_eq!(tbl.cell(r, c), None, "table miss ({r:?}, {c:?})");
        }

        // Borrowed key ordering matches owned `(String, String)` ordering across all pairs.
        for &(r1, c1, _) in &pairs {
            for &(r2, c2, _) in &pairs {
                let k1 = (r1, c1);
                let k2 = (r2, c2);
                let d1: &dyn CellKeyLookup = &k1;
                let d2: &dyn CellKeyLookup = &k2;
                let o1 = (r1.to_string(), c1.to_string());
                let o2 = (r2.to_string(), c2.to_string());
                assert_eq!(d1.cmp(d2), o1.cmp(&o2));
                assert_eq!(d1 == d2, o1 == o2);
            }
        }

        // `row_cells` matches scanning `cells` for every present and missing row id.
        for row_id in ["", "a", "ab", "row-1", "row-10", "row-2", "行-1", "missing"] {
            let actual: Vec<(&str, &DatabaseCellValue)> = db.row_cells(row_id).collect();
            let expected: Vec<(&str, &DatabaseCellValue)> = db
                .cells
                .iter()
                .filter(|((r, _), _)| r == row_id)
                .map(|((_, c), v)| (c.as_str(), v))
                .collect();
            assert_eq!(actual, expected, "row_cells({row_id:?})");
        }

        // Empty map lookup and row scan.
        let empty_db = DatabaseData::default();
        assert_eq!(empty_db.cell("", ""), None);
        assert_eq!(empty_db.row_cells("").count(), 0);
        let empty_tbl = TableData::default();
        assert_eq!(empty_tbl.cell("", ""), None);
        let _ = BTreeMap::<(String, String), DatabaseCellValue>::new();
    }
}

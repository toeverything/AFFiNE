use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as JsonValue;
use y_octo::{Any, SessionReadValue, TypeIdentity, TypeTarget};

use crate::{DocResult, session::PageDocSession};

use super::database_views::parse_views;
use super::decode_leaf::{any_as_i64, finite_f64_to_i64};
use super::{
    BlockContent, BlockNode, DatabaseView, MAX_BLOCK_DEPTH, RawBlock, RichText, SnapshotReadMode,
    SnapshotReader,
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
            Self::Number(n) => finite_f64_to_i64(*n),
            Self::Text(s) => parse_i64_str(s),
            Self::RichText(rt) => parse_i64_str(&rt.plain),
            Self::Json(v) => v
                .as_i64()
                .or_else(|| v.as_f64().and_then(finite_f64_to_i64))
                .or_else(|| v.as_str().and_then(parse_i64_str)),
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
        let cells = self.read_database_cells(
            entries.get("prop:cells"),
            props.get("prop:cells"),
            SnapshotReadMode::Full,
        )?;
        self.finish_read_database(title, cells, props, children)
    }

    pub(super) fn read_database_with_props(
        &self,
        block: &RawBlock,
        props: &mut BTreeMap<String, JsonValue>,
        children: &[BlockNode],
    ) -> DocResult<DatabaseData> {
        let entries = &block.entries;
        let title = if let Some(SessionReadValue::Text(id)) = entries.get("prop:title") {
            let (rich, json) = self.read_y_text_with_json(id)?;
            props.insert("prop:title".to_owned(), json);
            rich
        } else {
            self.rich_text(entries.get("prop:title"))?
        };
        let cells = if let Some(SessionReadValue::Map(id)) = entries.get("prop:cells") {
            let (cells, json) = self.read_database_cells_with_json(id, SnapshotReadMode::Full)?;
            props.insert("prop:cells".to_owned(), json);
            cells
        } else {
            self.read_database_cells(
                entries.get("prop:cells"),
                props.get("prop:cells"),
                SnapshotReadMode::Full,
            )?
        };
        self.finish_read_database(title, cells, props, children)
    }

    fn finish_read_database(
        &self,
        title: RichText,
        cells: BTreeMap<(String, String), DatabaseCellValue>,
        props: &BTreeMap<String, JsonValue>,
        children: &[BlockNode],
    ) -> DocResult<DatabaseData> {
        let columns = parse_columns(props.get("prop:columns"));
        let views = parse_views(props.get("prop:views"));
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
                                SessionReadValue::Any(any) => any_as_i64(any),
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

    fn read_database_cells_with_json(
        &self,
        id: &TypeIdentity,
        mode: SnapshotReadMode,
    ) -> DocResult<(BTreeMap<(String, String), DatabaseCellValue>, JsonValue)> {
        self.read_database_cells_map(id, mode, true)
            .map(|(cells, json)| (cells, json.unwrap_or(JsonValue::Null)))
    }

    fn read_database_cells_map(
        &self,
        id: &TypeIdentity,
        mode: SnapshotReadMode,
        need_json: bool,
    ) -> DocResult<(
        BTreeMap<(String, String), DatabaseCellValue>,
        Option<JsonValue>,
    )> {
        let mut cells = BTreeMap::new();
        let session = self.page.inner();
        let rows = session.read_map(&TypeTarget::Identity(id.clone()))?;
        let mut cells_json = need_json.then(|| serde_json::Map::with_capacity(rows.len()));
        for (row_id, row_val) in rows {
            match row_val {
                SessionReadValue::Map(rm) => {
                    let cols = session.read_map(&TypeTarget::Identity(rm))?;
                    let mut row_json = cells_json
                        .as_ref()
                        .map(|_| serde_json::Map::with_capacity(cols.len()));
                    for (k, v) in cols {
                        let (val, col_json) =
                            self.decode_database_cell_entry(v, mode, need_json)?;
                        if let Some(rj) = row_json.as_mut() {
                            rj.insert(k.clone(), col_json.unwrap_or(JsonValue::Null));
                        }
                        cells.insert((row_id.clone(), k), val);
                    }
                    if let (Some(cj), Some(rj)) = (cells_json.as_mut(), row_json) {
                        cj.insert(row_id, JsonValue::Object(rj));
                    }
                }
                SessionReadValue::Any(any @ Any::Object(_)) => {
                    if let Some(cj) = cells_json.as_mut() {
                        cj.insert(row_id.clone(), crate::session::any_to_normalized_json(&any));
                    }
                    let Any::Object(obj) = any else {
                        unreachable!()
                    };
                    for (k, v) in *obj {
                        cells.insert(
                            (row_id.clone(), k),
                            self.decode_database_cell_entry(SessionReadValue::Any(v), mode, false)?
                                .0,
                        );
                    }
                }
                other => {
                    if let Some(cj) = cells_json.as_mut() {
                        cj.insert(row_id, self.page.export_y_value(&other)?);
                    }
                }
            }
        }
        Ok((cells, cells_json.map(JsonValue::Object)))
    }

    fn decode_database_cell_entry(
        &self,
        cell_val: SessionReadValue,
        mode: SnapshotReadMode,
        need_json: bool,
    ) -> DocResult<(DatabaseCellValue, Option<JsonValue>)> {
        match cell_val {
            SessionReadValue::Map(id) if need_json => {
                let entries = self.page.inner().read_map(&TypeTarget::Identity(id))?;
                let mut cell_json = serde_json::Map::with_capacity(entries.len());
                let mut value = None;
                for (k, v) in entries {
                    if k == "value" {
                        let (decoded, json) = self.decode_cell_value_inner(&v, mode, true)?;
                        cell_json.insert(k, json.unwrap_or(JsonValue::Null));
                        value = Some(decoded);
                    } else {
                        cell_json.insert(k, self.page.export_y_value(&v)?);
                    }
                }
                Ok((
                    value.unwrap_or(DatabaseCellValue::Null),
                    Some(JsonValue::Object(cell_json)),
                ))
            }
            SessionReadValue::Map(id) => {
                let v = self
                    .page
                    .inner()
                    .get_map_value(&TypeTarget::Identity(id), "value")?;
                let val = match v {
                    Some(v) => self.decode_cell_value_inner(&v, mode, false)?.0,
                    None => DatabaseCellValue::Null,
                };
                Ok((val, None))
            }
            SessionReadValue::Any(any @ Any::Object(_)) => {
                let cell_json = need_json.then(|| crate::session::any_to_normalized_json(&any));
                let Any::Object(obj) = any else {
                    unreachable!()
                };
                let val = obj
                    .get("value")
                    .map(|v| decode_any_cell_value(v, mode))
                    .unwrap_or(DatabaseCellValue::Null);
                Ok((val, cell_json))
            }
            other => self.decode_cell_value_inner(&other, mode, need_json),
        }
    }

    fn decode_cell_value_inner(
        &self,
        value: &SessionReadValue,
        mode: SnapshotReadMode,
        need_json: bool,
    ) -> DocResult<(DatabaseCellValue, Option<JsonValue>)> {
        match value {
            SessionReadValue::Text(id) if need_json => {
                let (mut rich, json) = self.read_y_text_with_json(id)?;
                if mode == SnapshotReadMode::Searchable {
                    rich.delta.clear();
                }
                Ok((DatabaseCellValue::RichText(rich), Some(json)))
            }
            SessionReadValue::Text(_) => Ok((
                DatabaseCellValue::RichText(self.rich_text_with_mode(Some(value), mode)?),
                None,
            )),
            SessionReadValue::Any(any) => Ok((
                decode_any_cell_value(any, mode),
                need_json.then(|| crate::session::any_to_normalized_json(any)),
            )),
            SessionReadValue::Array(arr_id) => {
                let items = self
                    .page
                    .inner()
                    .read_array(&TypeTarget::Identity(arr_id.clone()))?;
                let mut json_items = need_json.then(|| Vec::with_capacity(items.len()));
                let mut strings: Option<Vec<String>> = Some(Vec::with_capacity(items.len()));
                for item in &items {
                    match item {
                        SessionReadValue::Any(Any::String(s)) => {
                            if let Some(j) = &mut json_items {
                                j.push(JsonValue::String(s.clone()));
                            }
                            if let Some(vec) = &mut strings {
                                vec.push(s.clone());
                            }
                        }
                        other => {
                            strings = None;
                            if let Some(j) = &mut json_items {
                                j.push(self.page.export_y_value(other)?);
                            }
                        }
                    }
                }
                let json = json_items.map(JsonValue::Array);
                let cell = match strings {
                    Some(s) => DatabaseCellValue::MultiSelect(dedup_strings(s)),
                    None => {
                        let fallback;
                        let j = match &json {
                            Some(j) => j,
                            None => {
                                fallback = self.page.export_y_value(value)?;
                                &fallback
                            }
                        };
                        decode_json_cell_value(j, mode)
                    }
                };
                Ok((cell, json))
            }
            _ => {
                let json = self.page.export_y_value(value)?;
                Ok((
                    decode_json_cell_value(&json, mode),
                    need_json.then_some(json),
                ))
            }
        }
    }

    fn read_database_cells(
        &self,
        raw_value: Option<&SessionReadValue>,
        normalized: Option<&JsonValue>,
        mode: SnapshotReadMode,
    ) -> DocResult<BTreeMap<(String, String), DatabaseCellValue>> {
        if let Some(SessionReadValue::Map(id)) = raw_value {
            return Ok(self.read_database_cells_map(id, mode, false)?.0);
        }
        let mut cells = BTreeMap::new();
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

    pub(super) fn decode_cell_value(
        &self,
        value: &SessionReadValue,
        mode: SnapshotReadMode,
    ) -> DocResult<DatabaseCellValue> {
        Ok(self.decode_cell_value_inner(value, mode, false)?.0)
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
        Any::Float32(v) if v.0.is_finite() => DatabaseCellValue::Number(f64::from(v.0)),
        Any::Float64(v) if v.0.is_finite() => DatabaseCellValue::Number(v.0),
        Any::Float32(_) | Any::Float64(_) => DatabaseCellValue::Null,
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
            .or_else(|| {
                n.as_f64()
                    .filter(|v| v.is_finite())
                    .map(DatabaseCellValue::Number)
            })
            .unwrap_or(DatabaseCellValue::Null),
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

fn parse_i64_str(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix('+')
        .or_else(|| trimmed.strip_prefix('-'))
        .unwrap_or(trimmed);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return trimmed.parse::<i64>().ok();
    }
    parse_finite_number_str(trimmed).and_then(finite_f64_to_i64)
}

fn json_as_i64(value: &JsonValue) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().and_then(finite_f64_to_i64))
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

    #[test]
    fn non_finite_database_cell_floats_fail_closed_and_as_i64_checks_bounds() -> crate::DocResult {
        use crate::{read::BlockContent, session::PageDocSession};
        use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

        let mut page = PageDocSession::new("db-nonfinite", 126)?;
        let cases: [(&str, Any, DatabaseCellValue); 8] = [
            (
                "f32-ok",
                Any::Float32((1.5_f32).into()),
                DatabaseCellValue::Number(1.5),
            ),
            (
                "f64-ok",
                Any::Float64((-2.25_f64).into()),
                DatabaseCellValue::Number(-2.25),
            ),
            (
                "f32-nan",
                Any::Float32(f32::NAN.into()),
                DatabaseCellValue::Null,
            ),
            (
                "f32-pos-inf",
                Any::Float32(f32::INFINITY.into()),
                DatabaseCellValue::Null,
            ),
            (
                "f32-neg-inf",
                Any::Float32(f32::NEG_INFINITY.into()),
                DatabaseCellValue::Null,
            ),
            (
                "f64-nan",
                Any::Float64(f64::NAN.into()),
                DatabaseCellValue::Null,
            ),
            (
                "f64-pos-inf",
                Any::Float64(f64::INFINITY.into()),
                DatabaseCellValue::Null,
            ),
            (
                "f64-neg-inf",
                Any::Float64(f64::NEG_INFINITY.into()),
                DatabaseCellValue::Null,
            ),
        ];
        for (name, any, expected) in &cases {
            let decoded =
                page.decode_database_cell_read_value(&SessionReadValue::Any(any.clone()))?;
            assert_eq!(decoded, *expected, "direct decode {name}");
        }

        // End-to-end snapshot keeps PartialEq reflexivity and cached/uncached parity.
        let blocks = TypeTarget::Path(TypePath::root("blocks"));
        page.inner_mut().map_set(
            &blocks,
            "root".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:page".into())),
                ),
                (
                    "sys:children".into(),
                    SessionValue::Array(vec![SessionValue::Any(Any::String("db".into()))]),
                ),
            ]),
        )?;
        let cell_entries: Vec<(String, SessionValue)> = cases
            .iter()
            .map(|(name, any, _)| {
                (
                    (*name).to_owned(),
                    SessionValue::Map(vec![("value".into(), SessionValue::Any(any.clone()))]),
                )
            })
            .collect();
        page.inner_mut().map_set(
            &blocks,
            "db".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:database".into())),
                ),
                (
                    "sys:children".into(),
                    SessionValue::Array(vec![SessionValue::Any(Any::String("r0".into()))]),
                ),
                (
                    "prop:cells".into(),
                    SessionValue::Map(vec![("r0".into(), SessionValue::Map(cell_entries))]),
                ),
            ]),
        )?;
        page.inner_mut().map_set(
            &blocks,
            "r0".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:paragraph".into())),
                ),
                (
                    "prop:meta:createdAt".into(),
                    SessionValue::Any(Any::Float64((1e30_f64).into())),
                ),
                (
                    "sys:createdAt".into(),
                    SessionValue::Any(Any::Integer(12345)),
                ),
            ]),
        )?;

        let cached = page.read_page_snapshot_arc()?;
        let uncached = page.read_page_snapshot_uncached()?;
        assert_eq!(*cached, *cached);
        assert_eq!(*cached, uncached);
        let BlockContent::Database(db) = &cached.block("db").expect("db").content else {
            panic!("expected database");
        };
        assert_eq!(db.rows[0].created_at, Some(12345));
        for (name, _, expected) in &cases {
            assert_eq!(db.cell("r0", name), Some(expected), "snapshot cell {name}");
        }

        // `as_i64` rejects non-finite and out-of-range floats instead of saturating.
        for (val, expected) in [
            (DatabaseCellValue::Number(42.0), Some(42)),
            (DatabaseCellValue::Number(f64::NAN), None),
            (DatabaseCellValue::Number(f64::INFINITY), None),
            (DatabaseCellValue::Number(i64::MAX as f64), None),
            (DatabaseCellValue::Number(-1e30), None),
            (DatabaseCellValue::Json(serde_json::json!(1e30)), None),
        ] {
            assert_eq!(val.as_i64(), expected, "as_i64({val:?})");
        }

        // Integer strings parse with exact `i64` range across Text, RichText, and Json(String).
        for (raw, expected) in [
            ("9223372036854775807", Some(i64::MAX)),
            ("-9223372036854775808", Some(i64::MIN)),
            ("9223372036854775808", None),
            ("-9223372036854775809", None),
            ("9007199254740993", Some(9_007_199_254_740_993)),
            ("42.5", Some(42)),
            ("1e5", Some(100_000)),
            ("1e30", None),
        ] {
            assert_eq!(
                DatabaseCellValue::Text(raw.into()).as_i64(),
                expected,
                "Text({raw})"
            );
            assert_eq!(
                DatabaseCellValue::RichText(RichText {
                    plain: raw.into(),
                    delta: Vec::new(),
                })
                .as_i64(),
                expected,
                "RichText({raw})"
            );
            assert_eq!(
                DatabaseCellValue::Json(serde_json::json!(raw)).as_i64(),
                expected,
                "Json({raw})"
            );
        }
        Ok(())
    }
}

//! Live incremental `Y.Text` splicing and relative-position tracking for `affine:table` cells.

use std::collections::{BTreeMap, BTreeSet};

use y_octo::{
    Any, RelativePosition, SessionReadValue, SessionValue, TextDeltaOp, TextInsert, TypeIdentity,
    TypePath, TypeTarget,
};

use crate::{DocResult, read::TableData};

use super::{
    PageCommit, PageDocSession,
    table_axes::{axis_names, logical_id},
};

/// Live state of a verified `affine:table` cell (table block, row, and column all exist).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveTableCell {
    /// The cell holds a shared `Y.Text` identity.
    LiveText,
    /// The cell holds a legacy scalar string or has no cell entry yet.
    Unupgraded,
}

pub(super) enum ResolvedCellValue {
    LiveText(TypeIdentity),
    PlainString(String),
    Empty,
}

#[derive(Clone)]
pub(super) enum CellWriteTarget {
    Flat {
        block_target: TypeTarget,
        flat_key: String,
    },
    LegacyNestedCellMap {
        cell_target: TypeTarget,
    },
    LegacyNestedCellsMap {
        cells_target: TypeTarget,
        cell_key: String,
    },
}

/// Whether a table block holds a flat `prop:cells.<row>:<column>.text` key.
pub(super) fn any_flat_cell(block_entries: &BTreeMap<String, SessionReadValue>) -> bool {
    block_entries
        .range("prop:cells.".to_owned()..)
        .take_while(|(k, _)| k.starts_with("prop:cells."))
        .any(|(k, _)| TableData::is_flat_cell_text_key(k))
}

/// True when the block has no nested axis or cell map, every flat axis key is its own logical
/// ID, and every flat cell names a flat row and column. Then the decoded rows and columns
/// hold every reserved axis ID.
pub(super) fn flat_axes_are_identity(entries: &BTreeMap<String, SessionReadValue>) -> bool {
    let mut rows = BTreeSet::new();
    let mut cols = BTreeSet::new();
    let mut cells = Vec::new();
    for (key, value) in entries {
        if matches!(key.as_str(), "prop:rows" | "prop:columns" | "prop:cells")
            && matches!(value, SessionReadValue::Map(_))
        {
            return false;
        }
        if let Some((physical, attr)) = TableData::parse_flat_row_key(key) {
            if attr == "rowId" && logical_id(Some(value)).is_some_and(|id| id != physical) {
                return false;
            }
            rows.insert(physical);
        } else if let Some(rest) = key.strip_prefix("prop:rows.")
            && rest.rsplit_once('.').is_some_and(|(p, _)| !p.is_empty())
        {
            return false;
        } else if let Some((physical, attr)) = TableData::parse_flat_column_key(key) {
            if attr == "columnId" && logical_id(Some(value)).is_some_and(|id| id != physical) {
                return false;
            }
            cols.insert(physical);
        } else if let Some(rest) = key.strip_prefix("prop:columns.")
            && rest.rsplit_once('.').is_some_and(|(p, _)| !p.is_empty())
        {
            return false;
        } else if let Some((r, c, _)) = TableData::parse_flat_cell_key(key) {
            cells.push((r, c));
        } else if let Some(rest) = key.strip_prefix("prop:cells.")
            && let Some((cell, _)) = rest.rsplit_once('.')
            && let Some((r, c)) = cell.split_once(':')
            && (!r.is_empty() || !c.is_empty())
        {
            return false;
        }
    }
    cells
        .iter()
        .all(|(r, c)| rows.contains(r) && cols.contains(c))
}

/// The cell value of a `text` field.
fn cell_text_value(value: Option<SessionReadValue>) -> ResolvedCellValue {
    match value {
        Some(SessionReadValue::Text(text_id)) => ResolvedCellValue::LiveText(text_id),
        Some(SessionReadValue::Any(Any::String(s))) => ResolvedCellValue::PlainString(s),
        _ => ResolvedCellValue::Empty,
    }
}

impl PageDocSession {
    /// Check in O(1) whether `sys:flavour` of `block` is `affine:table`.
    pub(super) fn is_table_block(&self, block: &TypeTarget) -> bool {
        matches!(
            self.session.get_map_value(block, "sys:flavour"),
            Ok(Some(SessionReadValue::Any(Any::String(s)))) if s == "affine:table"
        )
    }

    /// Prove in O(1) that the flat key `id` of an axis has the logical ID `id`, so that
    /// `table_axis_keys(..).active()` holds `id`. `false` means unknown, not absent.
    pub(super) fn flat_axis_has_identity_id(
        &self,
        block: &TypeTarget,
        row: bool,
        id: &str,
    ) -> DocResult<bool> {
        let (prefix, _, field) = axis_names(row);
        if id.is_empty() {
            return Ok(false);
        }
        Ok(
            match self
                .session
                .get_map_value(block, &format!("{prefix}{id}.{field}"))?
            {
                Some(SessionReadValue::Any(Any::String(s))) if !s.is_empty() => s == id,
                Some(_) => true,
                None => self
                    .session
                    .get_map_value(block, &format!("{prefix}{id}.order"))?
                    .is_some(),
            },
        )
    }

    /// Check whether `block_id` is a live `affine:table` whose row and column sets still contain
    /// `row_id` and `column_id` (using `read_table` flat-overrides-nested precedence).
    ///
    /// Returns `Ok(None)` when the table, row, or column was deleted.
    pub fn resolve_live_table_cell(
        &self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
    ) -> DocResult<Option<LiveTableCell>> {
        let Some((_, value)) = self.resolve_live_table_cell_inner(block_id, row_id, column_id)?
        else {
            return Ok(None);
        };
        Ok(Some(match value {
            ResolvedCellValue::LiveText(_) => LiveTableCell::LiveText,
            ResolvedCellValue::PlainString(_) | ResolvedCellValue::Empty => {
                LiveTableCell::Unupgraded
            }
        }))
    }

    /// Splice a UTF-16 range directly on a live `affine:table` cell's `Y.Text`.
    ///
    /// Returns `Ok(None)` with zero writeback when the table, row, or column was deleted, or
    /// when the clamped splice is a no-op (`del == 0 && insert.is_empty()`).
    ///
    /// When the cell does not yet hold a `Y.Text` (a missing key or legacy `Any::String` scalar),
    /// it upgrades lazily on the first real mutation by applying `(utf16_start, utf16_delete_len,
    /// insert)` to the existing string and writing `SessionValue::Text`. Concurrent offline
    /// first-time upgrades of a missing or `Any::String` scalar cell follow native Yjs V1
    /// `Y.Map` LWW convergence semantics.
    #[allow(clippy::too_many_arguments)]
    pub fn splice_table_cell_text(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        utf16_start: u64,
        utf16_delete_len: u64,
        insert: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some((write_target, resolved)) =
            self.resolve_live_table_cell_inner(block_id, row_id, column_id)?
        else {
            return Ok(None);
        };

        if let ResolvedCellValue::LiveText(identity) = resolved {
            let target = TypeTarget::Identity(identity);
            return self.splice_live_text(&target, utf16_start, utf16_delete_len, insert, now_ms);
        }

        let old = match resolved {
            ResolvedCellValue::PlainString(s) => s,
            ResolvedCellValue::Empty => String::new(),
            ResolvedCellValue::LiveText(_) => unreachable!(),
        };
        let mut u16_buf: Vec<u16> = old.encode_utf16().collect();
        let start = (utf16_start as usize).min(u16_buf.len());
        let del = (utf16_delete_len as usize).min(u16_buf.len() - start);
        if del == 0 && insert.is_empty() {
            return Ok(None);
        }
        u16_buf.splice(start..start + del, insert.encode_utf16());
        let upgraded = String::from_utf16_lossy(&u16_buf);
        let delta = if upgraded.is_empty() {
            Vec::new()
        } else {
            vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(upgraded),
                format: None,
            }]
        };

        self.advance_time(now_ms)?;
        let commit = match write_target {
            CellWriteTarget::Flat {
                block_target,
                flat_key,
            } => self
                .session
                .map_set(&block_target, flat_key, SessionValue::Text(delta))?,
            CellWriteTarget::LegacyNestedCellMap { cell_target } => {
                self.session
                    .map_set(&cell_target, "text".to_string(), SessionValue::Text(delta))?
            }
            CellWriteTarget::LegacyNestedCellsMap {
                cells_target,
                cell_key,
            } => {
                let cell_val = SessionValue::Map(vec![("text".into(), SessionValue::Text(delta))]);
                self.session.map_set(&cells_target, cell_key, cell_val)?
            }
        };
        Ok(self.record_commit(commit))
    }

    /// Encode a `RelativePosition` at UTF-16 `offset` on a live table cell's `Y.Text`.
    ///
    /// Returns `Ok(None)` when the cell is deleted or does not yet hold a `Y.Text`.
    pub fn encode_table_cell_relative_position(
        &self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        offset: u64,
    ) -> DocResult<Option<RelativePosition>> {
        let Some((_, ResolvedCellValue::LiveText(identity))) =
            self.resolve_live_table_cell_inner(block_id, row_id, column_id)?
        else {
            return Ok(None);
        };
        let target = TypeTarget::Identity(identity);
        let clamped = offset.min(self.session.read_text_len(&target)?);
        Ok(Some(
            self.session
                .create_relative_position(&target, clamped, -1)?,
        ))
    }

    /// Resolve a `RelativePosition` back to a UTF-16 offset on a live table cell's `Y.Text`.
    ///
    /// Returns `Ok(None)` when the cell is deleted, has no `Y.Text`, or `pos` points elsewhere.
    pub fn resolve_table_cell_relative_position(
        &self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        pos: &RelativePosition,
    ) -> DocResult<Option<u64>> {
        let Some((_, ResolvedCellValue::LiveText(identity))) =
            self.resolve_live_table_cell_inner(block_id, row_id, column_id)?
        else {
            return Ok(None);
        };
        let Some(abs) = self.session.resolve_relative_position(pos, true) else {
            return Ok(None);
        };
        Ok((abs.r#type == identity).then_some(abs.index))
    }

    pub(super) fn resolve_live_table_cell_inner(
        &self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
    ) -> DocResult<Option<(CellWriteTarget, ResolvedCellValue)>> {
        let block_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        if !self.is_table_block(&block_target) {
            return Ok(None);
        }
        // Flat keys of both axes win over nested maps. A present flat cell key, or the absence
        // of a nested `prop:cells` map, then fixes the flat cell as the target.
        if self.flat_axis_has_identity_id(&block_target, true, row_id)?
            && self.flat_axis_has_identity_id(&block_target, false, column_id)?
        {
            let flat_key = format!("prop:cells.{row_id}:{column_id}.text");
            let value = match self.session.get_map_value(&block_target, &flat_key)? {
                Some(value) => Some(cell_text_value(Some(value))),
                None => (!matches!(
                    self.session.get_map_value(&block_target, "prop:cells")?,
                    Some(SessionReadValue::Map(_))
                ))
                .then_some(ResolvedCellValue::Empty),
            };
            if let Some(value) = value {
                let target = CellWriteTarget::Flat {
                    block_target,
                    flat_key,
                };
                return Ok(Some((target, value)));
            }
        }
        let block_entries: BTreeMap<String, SessionReadValue> =
            self.session.read_map(&block_target)?.into_iter().collect();
        for (row, id) in [(true, row_id), (false, column_id)] {
            let keys = self.table_axis_keys(&block_entries, row, false)?;
            if !keys.active().values().any(|v| v == id) {
                return Ok(None);
            }
        }
        self.resolve_table_cell_in_entries(
            &block_entries,
            any_flat_cell(&block_entries),
            &block_target,
            row_id,
            column_id,
        )
        .map(Some)
    }

    /// Resolve the write target and value of a cell whose row and column exist, from the
    /// entries of its table block. `any_flat_cell` is [`any_flat_cell`] of `block_entries`.
    pub(super) fn resolve_table_cell_in_entries(
        &self,
        block_entries: &BTreeMap<String, SessionReadValue>,
        any_flat_cell: bool,
        block_target: &TypeTarget,
        row_id: &str,
        column_id: &str,
    ) -> DocResult<(CellWriteTarget, ResolvedCellValue)> {
        let flat_key = format!("prop:cells.{row_id}:{column_id}.text");
        let nested = match block_entries.get("prop:cells") {
            Some(SessionReadValue::Map(cells_id)) if !any_flat_cell => cells_id,
            _ => {
                let value = cell_text_value(block_entries.get(&flat_key).cloned());
                let target = CellWriteTarget::Flat {
                    block_target: block_target.clone(),
                    flat_key,
                };
                return Ok((target, value));
            }
        };
        let cells_target = TypeTarget::Identity(nested.clone());
        let cell_key = format!("{row_id}:{column_id}");
        let cell = self.session.get_map_value(&cells_target, &cell_key)?;
        if let Some(SessionReadValue::Map(cell_id)) = cell {
            let cell_target = TypeTarget::Identity(cell_id);
            let value = cell_text_value(self.session.get_map_value(&cell_target, "text")?);
            return Ok((CellWriteTarget::LegacyNestedCellMap { cell_target }, value));
        }
        let value = match cell {
            Some(SessionReadValue::Any(Any::String(s))) => ResolvedCellValue::PlainString(s),
            _ => ResolvedCellValue::Empty,
        };
        let target = CellWriteTarget::LegacyNestedCellsMap {
            cells_target,
            cell_key,
        };
        Ok((target, value))
    }

    pub(super) fn write_inserted_table_row(
        &mut self,
        block_id: &str,
        new_row_id: &str,
        prev_order: Option<&str>,
        next_order: Option<&str>,
        col_ids: Vec<String>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let order = self.next_jittered_order_key(prev_order, next_order)?;
        let (rows_nested, _, cells_nested) = self.table_nested_map_targets(block_id)?;
        let bid = block_id.to_string();
        let rid = new_row_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let block_target = TypeTarget::Path(TypePath::root("blocks").key(&bid));
            if let Some(rows_target) = &rows_nested {
                page.session.map_set(
                    rows_target,
                    rid.clone(),
                    SessionValue::Map(vec![
                        (
                            "rowId".to_string(),
                            SessionValue::Any(Any::String(rid.clone())),
                        ),
                        ("order".to_string(), SessionValue::Any(Any::String(order))),
                    ]),
                )?;
            } else {
                page.session.map_set(
                    &block_target,
                    format!("prop:rows.{rid}.rowId"),
                    SessionValue::Any(Any::String(rid.clone())),
                )?;
                page.session.map_set(
                    &block_target,
                    format!("prop:rows.{rid}.order"),
                    SessionValue::Any(Any::String(order)),
                )?;
            }
            for cid in &col_ids {
                if let Some(cells_target) = &cells_nested {
                    page.session.map_set(
                        cells_target,
                        format!("{rid}:{cid}"),
                        SessionValue::Map(vec![(
                            "text".to_string(),
                            SessionValue::Text(Vec::new()),
                        )]),
                    )?;
                } else {
                    page.session.map_set(
                        &block_target,
                        format!("prop:cells.{rid}:{cid}.text"),
                        SessionValue::Text(Vec::new()),
                    )?;
                }
            }
            Ok(())
        })
    }

    pub(super) fn write_inserted_table_column(
        &mut self,
        block_id: &str,
        new_col_id: &str,
        prev_order: Option<&str>,
        next_order: Option<&str>,
        row_ids: Vec<String>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let order = self.next_jittered_order_key(prev_order, next_order)?;
        let (_, cols_nested, cells_nested) = self.table_nested_map_targets(block_id)?;
        let bid = block_id.to_string();
        let cid = new_col_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let block_target = TypeTarget::Path(TypePath::root("blocks").key(&bid));
            if let Some(cols_target) = &cols_nested {
                page.session.map_set(
                    cols_target,
                    cid.clone(),
                    SessionValue::Map(vec![
                        (
                            "columnId".to_string(),
                            SessionValue::Any(Any::String(cid.clone())),
                        ),
                        ("order".to_string(), SessionValue::Any(Any::String(order))),
                    ]),
                )?;
            } else {
                page.session.map_set(
                    &block_target,
                    format!("prop:columns.{cid}.columnId"),
                    SessionValue::Any(Any::String(cid.clone())),
                )?;
                page.session.map_set(
                    &block_target,
                    format!("prop:columns.{cid}.order"),
                    SessionValue::Any(Any::String(order)),
                )?;
            }
            for rid in &row_ids {
                if let Some(cells_target) = &cells_nested {
                    page.session.map_set(
                        cells_target,
                        format!("{rid}:{cid}"),
                        SessionValue::Map(vec![(
                            "text".to_string(),
                            SessionValue::Text(Vec::new()),
                        )]),
                    )?;
                } else {
                    page.session.map_set(
                        &block_target,
                        format!("prop:cells.{rid}:{cid}.text"),
                        SessionValue::Text(Vec::new()),
                    )?;
                }
            }
            Ok(())
        })
    }

    /// Insert a new row after `after_row_id` (or at the end when `None`) in one atomic undo step,
    /// preserving the table block's existing storage format (nested `Y.Map` vs flat dotted keys).
    pub fn insert_table_row(
        &mut self,
        block_id: &str,
        after_row_id: Option<&str>,
        new_row_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        self.validate_table_axis_id(block_id, &table, true, new_row_id)?;
        let (prev_order, next_order) =
            match after_row_id.and_then(|id| table.rows.iter().position(|r| r.row_id == id)) {
                Some(idx) => (
                    Some(table.rows[idx].order.as_str()),
                    table.rows.get(idx + 1).map(|r| r.order.as_str()),
                ),
                None => (table.rows.last().map(|r| r.order.as_str()), None),
            };
        let col_ids = table.columns.iter().map(|c| c.column_id.clone()).collect();
        self.write_inserted_table_row(
            block_id, new_row_id, prev_order, next_order, col_ids, now_ms,
        )
    }

    /// Delete `row_id` and its cells in one atomic undo step. No-op if the table has `<= 1` row.
    pub fn delete_table_row(
        &mut self,
        block_id: &str,
        row_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        if table.rows.len() <= 1 || !table.rows.iter().any(|r| r.row_id == row_id) {
            return Ok(None);
        }
        self.remove_table_axes(block_id, [row_id].into(), Default::default(), now_ms)
    }

    /// Insert a new column after `after_col_id` (or at the end when `None`) in one atomic undo
    /// step, preserving the table block's existing storage format (nested `Y.Map` vs flat keys).
    pub fn insert_table_column(
        &mut self,
        block_id: &str,
        after_col_id: Option<&str>,
        new_col_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        self.validate_table_axis_id(block_id, &table, false, new_col_id)?;
        let (prev_order, next_order) = match after_col_id
            .and_then(|id| table.columns.iter().position(|c| c.column_id == id))
        {
            Some(idx) => (
                Some(table.columns[idx].order.as_str()),
                table.columns.get(idx + 1).map(|c| c.order.as_str()),
            ),
            None => (table.columns.last().map(|c| c.order.as_str()), None),
        };
        let row_ids = table.rows.iter().map(|r| r.row_id.clone()).collect();
        self.write_inserted_table_column(
            block_id, new_col_id, prev_order, next_order, row_ids, now_ms,
        )
    }

    /// Delete `column_id` and its cells in one atomic undo step. No-op if the table has `<= 1` column.
    pub fn delete_table_column(
        &mut self,
        block_id: &str,
        column_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        if table.columns.len() <= 1 || !table.columns.iter().any(|c| c.column_id == column_id) {
            return Ok(None);
        }
        self.remove_table_axes(block_id, Default::default(), [column_id].into(), now_ms)
    }

    /// Detect whether `prop:rows`, `prop:columns`, and `prop:cells` on `block_id` use nested
    /// `Y.Map` storage (returns `Some(TypeTarget)` when no flat dotted keys exist and a nested
    /// `Y.Map` is present).
    pub(super) fn table_nested_map_targets(
        &self,
        block_id: &str,
    ) -> DocResult<(Option<TypeTarget>, Option<TypeTarget>, Option<TypeTarget>)> {
        let block_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let entries: BTreeMap<String, SessionReadValue> =
            self.session.read_map(&block_target)?.into_iter().collect();
        let mode = crate::read::detect_table_storage_mode(entries.keys().map(String::as_str));
        let rows_nested = (!mode.flat_rows)
            .then(|| match entries.get("prop:rows") {
                Some(SessionReadValue::Map(id)) => Some(TypeTarget::Identity(id.clone())),
                _ => None,
            })
            .flatten();
        let cols_nested = (!mode.flat_cols)
            .then(|| match entries.get("prop:columns") {
                Some(SessionReadValue::Map(id)) => Some(TypeTarget::Identity(id.clone())),
                _ => None,
            })
            .flatten();
        let cells_nested = (!mode.flat_cells)
            .then(|| match entries.get("prop:cells") {
                Some(SessionReadValue::Map(id)) => Some(TypeTarget::Identity(id.clone())),
                _ => None,
            })
            .flatten();
        Ok((rows_nested, cols_nested, cells_nested))
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionValue};

    use super::{CellWriteTarget, ResolvedCellValue};
    use crate::{schema::BlockSpec, session::PageDocSession};

    fn str_val(s: &str) -> SessionValue {
        SessionValue::Any(Any::String(s.to_owned()))
    }

    fn text_val(s: &str) -> SessionValue {
        SessionValue::Text(vec![y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(s.to_owned()),
            format: None,
        }])
    }

    fn page_with(flavour: &str, props: Vec<(&str, SessionValue)>) -> PageDocSession {
        let mut page = PageDocSession::new("doc:cell-probe", 23).unwrap();
        page.add_block("root", BlockSpec::Page { title: "P".into() }, None, None, 1)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        let props = props.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        page.add_raw_block("tbl", flavour, 1, props, Some("note"), None, 3)
            .unwrap();
        page
    }

    fn describe(page: &PageDocSession, row: &str, col: &str) -> Option<(&'static str, String)> {
        let (target, value) = page
            .resolve_live_table_cell_inner("tbl", row, col)
            .unwrap()?;
        let target = match target {
            CellWriteTarget::Flat { flat_key, .. } => {
                assert_eq!(flat_key, format!("prop:cells.{row}:{col}.text"));
                "flat"
            }
            CellWriteTarget::LegacyNestedCellMap { .. } => "nested-cell",
            CellWriteTarget::LegacyNestedCellsMap { cell_key, .. } => {
                assert_eq!(cell_key, format!("{row}:{col}"));
                "nested-cells"
            }
        };
        let value = match value {
            ResolvedCellValue::LiveText(id) => {
                format!(
                    "text:{}",
                    page.session
                        .read_text_string(&y_octo::TypeTarget::Identity(id))
                        .unwrap()
                )
            }
            ResolvedCellValue::PlainString(s) => format!("str:{s}"),
            ResolvedCellValue::Empty => "empty".into(),
        };
        Some((target, value))
    }

    #[test]
    fn resolve_live_table_cell_probes_match_the_full_scan_on_every_storage_form() {
        let flat_axes = || {
            vec![
                ("prop:rows.r.1.rowId", str_val("r.1")),
                ("prop:rows.r.1.order", str_val("a0")),
                ("prop:rows.r2.order", str_val("a1")),
                ("prop:rows.phys.rowId", str_val("log")),
                ("prop:rows.phys.order", str_val("a2")),
                ("prop:rows.blank.rowId", str_val("")),
                ("prop:columns.c.1.columnId", str_val("c.1")),
                ("prop:columns.c.1.order", str_val("a0")),
            ]
        };
        let nested_cells = || {
            SessionValue::Map(vec![
                (
                    "r.1:c.1".into(),
                    SessionValue::Map(vec![("text".into(), str_val("nested"))]),
                ),
                ("r2:c.1".into(), str_val("scalar")),
            ])
        };
        let mut dense = flat_axes();
        dense.push(("prop:cells.r.1:c.1.text", text_val("live")));
        dense.push(("prop:cells.r2:c.1.text", str_val("plain")));
        let mut shadowed = dense.clone();
        shadowed.push(("prop:cells", nested_cells()));
        let mut mixed = flat_axes();
        mixed.push(("prop:cells", nested_cells()));
        let nested = vec![
            (
                "prop:rows",
                SessionValue::Map(vec![(
                    "r.1".into(),
                    SessionValue::Map(vec![("order".into(), str_val("a0"))]),
                )]),
            ),
            (
                "prop:columns",
                SessionValue::Map(vec![(
                    "c.1".into(),
                    SessionValue::Map(vec![("columnId".into(), str_val("c.1"))]),
                )]),
            ),
            ("prop:cells", nested_cells()),
        ];
        let cases: Vec<(&str, PageDocSession, Vec<(&str, Option<(&str, &str)>)>)> = vec![
            (
                "dense flat with dotted ids",
                page_with("affine:table", dense),
                vec![
                    ("r.1", Some(("flat", "text:live"))),
                    ("r2", Some(("flat", "str:plain"))),
                    ("log", Some(("flat", "empty"))),
                    ("blank", Some(("flat", "empty"))),
                    ("phys", None),
                    ("gone", None),
                ],
            ),
            (
                "flat cells shadow a nested map",
                page_with("affine:table", shadowed),
                vec![
                    ("r.1", Some(("flat", "text:live"))),
                    ("log", Some(("flat", "empty"))),
                ],
            ),
            (
                "flat axes with nested cells",
                page_with("affine:table", mixed),
                vec![
                    ("r.1", Some(("nested-cell", "str:nested"))),
                    ("r2", Some(("nested-cells", "str:scalar"))),
                    ("log", Some(("nested-cells", "empty"))),
                    ("phys", None),
                ],
            ),
            (
                "sparse flat",
                page_with("affine:table", flat_axes()),
                vec![
                    ("r.1", Some(("flat", "empty"))),
                    ("log", Some(("flat", "empty"))),
                    ("phys", None),
                ],
            ),
            (
                "nested",
                page_with("affine:table", nested),
                vec![("r.1", Some(("nested-cell", "str:nested"))), ("r2", None)],
            ),
            (
                "not a table",
                page_with("affine:paragraph", flat_axes()),
                vec![("r.1", None)],
            ),
        ];
        for (name, page, rows) in cases {
            for (row, expected) in rows {
                let expected = expected.map(|(t, v)| (t, v.to_owned()));
                assert_eq!(describe(&page, row, "c.1"), expected, "{name}: {row}");
            }
            assert_eq!(describe(&page, "r.1", "c9"), None, "{name}: missing column");
        }
        let page = page_with("affine:table", flat_axes());
        assert!(
            page.resolve_live_table_cell_inner("missing", "r.1", "c.1")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn splice_on_a_remapped_flat_key_writes_nothing() {
        let mut page = page_with(
            "affine:table",
            vec![
                ("prop:rows.r1.rowId", str_val("other")),
                ("prop:rows.r1.order", str_val("a0")),
                ("prop:columns.c1.order", str_val("a0")),
            ],
        );
        let rev = page.revision();
        let commit = page
            .splice_table_cell_text("tbl", "r1", "c1", 0, 0, "x", 4)
            .unwrap();
        assert!(commit.is_none());
        assert_eq!(page.revision(), rev);
        page.splice_table_cell_text("tbl", "other", "c1", 0, 0, "x", 5)
            .unwrap()
            .unwrap();
        let table = page.read_table_block("tbl").unwrap().unwrap();
        let cell = &table.cells[&("other".to_owned(), "c1".to_owned())];
        assert_eq!(cell.text.plain, "x");
        assert!(
            !table
                .cells
                .contains_key(&("r1".to_owned(), "c1".to_owned()))
        );
    }

    #[test]
    fn nested_table_splice_ignores_invalid_flat_cell_and_unknown_flat_axis_keys() {
        let mut page = page_with(
            "affine:table",
            vec![
                ("prop:cells.:c0.text", text_val("bad-flat")),
                ("prop:rows.noise.customMeta", str_val("noise")),
                (
                    "prop:rows",
                    SessionValue::Map(vec![
                        (
                            "r0".into(),
                            SessionValue::Map(vec![
                                ("rowId".into(), str_val("r0")),
                                ("order".into(), str_val("a0")),
                            ]),
                        ),
                        (
                            "r1".into(),
                            SessionValue::Map(vec![
                                ("rowId".into(), str_val("r1")),
                                ("order".into(), str_val("a1")),
                            ]),
                        ),
                    ]),
                ),
                (
                    "prop:columns",
                    SessionValue::Map(vec![(
                        "c0".into(),
                        SessionValue::Map(vec![
                            ("columnId".into(), str_val("c0")),
                            ("order".into(), str_val("a0")),
                        ]),
                    )]),
                ),
                (
                    "prop:cells",
                    SessionValue::Map(vec![
                        (
                            "r0:c0".into(),
                            SessionValue::Map(vec![("text".into(), text_val("原文"))]),
                        ),
                        (
                            "r1:c0".into(),
                            SessionValue::Map(vec![("text".into(), text_val("另行"))]),
                        ),
                    ]),
                ),
            ],
        );

        let before = page.read_page_snapshot().unwrap();
        let before_table = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(before, page.read_page_snapshot_uncached().unwrap());

        // Warm cached and cold uncached reserved axis IDs match and keep physical `noise`.
        let (warm_rows, warm_cols) = page.reserved_table_axis_ids("tbl", &before_table).unwrap();
        page.table_extra_axis_ids.borrow_mut().clear();
        let (cold_rows, cold_cols) = page.reserved_table_axis_ids("tbl", &before_table).unwrap();
        assert_eq!(warm_rows, cold_rows);
        assert_eq!(warm_cols, cold_cols);
        assert!(warm_rows.contains("noise"));
        assert!(!warm_rows.contains(""));
        assert!(!warm_cols.contains(""));

        // Append into nested `r0:c0` without creating a shadowing flat cell key.
        assert_eq!(
            page.resolve_live_table_cell("tbl", "r0", "c0").unwrap(),
            Some(super::LiveTableCell::LiveText)
        );
        page.stop_capturing().unwrap();
        page.splice_table_cell_text("tbl", "r0", "c0", 2, 0, "X", 10_000)
            .unwrap()
            .unwrap();

        let after = page.read_page_snapshot().unwrap();
        assert_eq!(after, page.read_page_snapshot_uncached().unwrap());
        assert!(
            !after
                .block("tbl")
                .unwrap()
                .props
                .contains_key("prop:cells.r0:c0.text")
        );
        let after_table = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(
            after_table.cell("r0", "c0").map(|c| c.text.plain.as_str()),
            Some("原文X")
        );
        assert_eq!(
            after_table.cell("r1", "c0").map(|c| c.text.plain.as_str()),
            Some("另行")
        );

        // Undo restores the original nested cell value and keeps the sibling row intact.
        page.undo().unwrap().unwrap();
        let undone_table = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(
            undone_table.cell("r0", "c0").map(|c| c.text.plain.as_str()),
            Some("原文")
        );
        assert_eq!(
            undone_table.cell("r1", "c0").map(|c| c.text.plain.as_str()),
            Some("另行")
        );
        assert_eq!(
            page.read_page_snapshot().unwrap(),
            page.read_page_snapshot_uncached().unwrap()
        );
    }
}

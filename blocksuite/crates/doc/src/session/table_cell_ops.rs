//! Extended `affine:table` CRDT mutations: rich-text delta application (for inline `@` reference
//! chips), insert row above / column left, column width resize, row/column background color,
//! row/column reorder, and row/column clear — all as single atomic undo steps preserving both
//! flat dotted-key and nested `Y.Map` table schemas.

use std::collections::{BTreeMap, BTreeSet};

use y_octo::{Any, SessionReadValue, SessionValue, TextDeltaOp, TypePath, TypeTarget};

use crate::{DocError, DocResult, read::TableData};

use super::{
    PageCommit, PageDocSession,
    table_cell::{CellWriteTarget, ResolvedCellValue, any_flat_cell},
};

fn compose_plain_with_delta(initial: &str, delta: &[TextDeltaOp]) -> Vec<TextDeltaOp> {
    let units: Vec<u16> = initial.encode_utf16().collect();
    let mut cursor = 0usize;
    let mut out = Vec::with_capacity(delta.len() + 2);
    for op in delta {
        match op {
            TextDeltaOp::Retain { retain, format } => {
                let end = (cursor + *retain as usize).min(units.len());
                if end > cursor {
                    let seg = String::from_utf16_lossy(&units[cursor..end]);
                    out.push(TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text(seg),
                        format: format.clone(),
                    });
                }
                cursor = end;
            }
            TextDeltaOp::Delete { delete } => {
                cursor = (cursor + *delete as usize).min(units.len());
            }
            TextDeltaOp::Insert { insert, format } => {
                out.push(TextDeltaOp::Insert {
                    insert: insert.clone(),
                    format: format.clone(),
                });
            }
        }
    }
    if cursor < units.len() {
        let tail = String::from_utf16_lossy(&units[cursor..]);
        out.push(TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(tail),
            format: None,
        });
    }
    out
}

impl PageDocSession {
    /// Apply a rich-text delta (e.g. inserting an inline `LinkedPage` reference chip) directly
    /// to an `affine:table` cell's `Y.Text`, lazily upgrading unupgraded cells in a single write.
    pub fn apply_table_cell_text_delta(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        delta: &[TextDeltaOp],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some((write_target, resolved)) =
            self.resolve_live_table_cell_inner(block_id, row_id, column_id)?
        else {
            return Ok(None);
        };
        if let ResolvedCellValue::LiveText(identity) = resolved {
            self.advance_time(now_ms)?;
            let commit = self
                .session
                .text_apply_delta(&TypeTarget::Identity(identity), delta)?;
            return Ok(self.record_commit(commit));
        }
        // Compose initial plain text with delta and upgrade the cell to a live Y.Text in one write.
        let initial = match resolved {
            ResolvedCellValue::PlainString(s) => s,
            ResolvedCellValue::Empty => String::new(),
            ResolvedCellValue::LiveText(_) => unreachable!(),
        };
        let composed_ops = compose_plain_with_delta(&initial, delta);
        self.structural_edit(now_ms, move |page| {
            page.write_cell_text(&write_target, composed_ops.clone())
        })
    }

    /// Insert a new row immediately BEFORE `before_row_id` (or at the start when `None`),
    /// supporting insertion above the first row in one atomic undo step.
    pub fn insert_table_row_before(
        &mut self,
        block_id: &str,
        before_row_id: Option<&str>,
        new_row_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        self.validate_table_axis_id(block_id, &table, true, new_row_id)?;
        let (prev_order, next_order) = match before_row_id {
            Some(id) => {
                let idx = table
                    .rows
                    .iter()
                    .position(|r| r.row_id == id)
                    .ok_or_else(|| DocError::InvalidState(format!("table row not found: {id}")))?;
                if idx == 0 {
                    (None, Some(table.rows[0].order.as_str()))
                } else {
                    (
                        Some(table.rows[idx - 1].order.as_str()),
                        Some(table.rows[idx].order.as_str()),
                    )
                }
            }
            None => (None, table.rows.first().map(|r| r.order.as_str())),
        };
        let order = self.next_jittered_order_key(prev_order, next_order)?;
        let col_ids: Vec<String> = table.columns.iter().map(|c| c.column_id.clone()).collect();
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

    /// Insert a new column immediately BEFORE `before_col_id` (or at the start when `None`),
    /// supporting insertion to the left of the first column in one atomic undo step.
    pub fn insert_table_column_before(
        &mut self,
        block_id: &str,
        before_col_id: Option<&str>,
        new_col_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        self.validate_table_axis_id(block_id, &table, false, new_col_id)?;
        let (prev_order, next_order) = match before_col_id {
            Some(id) => {
                let idx = table
                    .columns
                    .iter()
                    .position(|c| c.column_id == id)
                    .ok_or_else(|| {
                        DocError::InvalidState(format!("table column not found: {id}"))
                    })?;
                if idx == 0 {
                    (None, Some(table.columns[0].order.as_str()))
                } else {
                    (
                        Some(table.columns[idx - 1].order.as_str()),
                        Some(table.columns[idx].order.as_str()),
                    )
                }
            }
            None => (None, table.columns.first().map(|c| c.order.as_str())),
        };
        let order = self.next_jittered_order_key(prev_order, next_order)?;
        let row_ids: Vec<String> = table.rows.iter().map(|r| r.row_id.clone()).collect();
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

    /// Update the explicit width (`>= 60.0`) of `column_id` in one atomic undo step.
    pub fn set_table_column_width(
        &mut self,
        block_id: &str,
        column_id: &str,
        width: f64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_table_axis_field(
            block_id,
            false,
            column_id,
            "width",
            Some(SessionValue::Any(Any::from(
                width.clamp(60.0, 960.0).round(),
            ))),
            now_ms,
        )
    }

    /// Set or clear `backgroundColor` on a table row or column (`is_row == true` for row).
    pub fn set_table_axis_background(
        &mut self,
        block_id: &str,
        is_row: bool,
        axis_id: &str,
        background_color: Option<&str>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_table_axis_field(
            block_id,
            is_row,
            axis_id,
            "backgroundColor",
            background_color.map(|v| SessionValue::Any(Any::String(v.to_owned()))),
            now_ms,
        )
    }

    /// Move a table row (`is_row == true`) or column (`is_row == false`) one position earlier
    /// (`earlier == true`) or later (`earlier == false`) by updating its fractional `order`.
    pub fn move_table_axis(
        &mut self,
        block_id: &str,
        is_row: bool,
        axis_id: &str,
        earlier: bool,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        let Some(index) = table_axis_orders(&table, is_row)
            .iter()
            .position(|(id, _)| *id == axis_id)
        else {
            return Ok(None);
        };
        let gap = if earlier {
            index.saturating_sub(1)
        } else {
            index + 2
        };
        self.move_table_axis_to(block_id, is_row, axis_id, gap, now_ms)
    }

    /// Move a table row (`is_row == true`) or column (`is_row == false`) into `gap` of the
    /// visible order (`0` is before the first, `len` is after the last), like BlockSuite
    /// `moveRow` / `moveColumn`: one fractional `order` write in one undo step. A gap beside
    /// the axis or past the end writes nothing.
    pub fn move_table_axis_to(
        &mut self,
        block_id: &str,
        is_row: bool,
        axis_id: &str,
        gap: usize,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        let orders = table_axis_orders(&table, is_row);
        let Some(index) = orders.iter().position(|(id, _)| *id == axis_id) else {
            return Ok(None);
        };
        if gap > orders.len() || gap == index || gap == index + 1 {
            return Ok(None);
        }
        let prev = gap.checked_sub(1).map(|i| orders[i].1);
        let next = orders.get(gap).map(|(_, order)| *order);
        let new_order = self.next_jittered_order_key(prev, next)?;
        self.set_table_axis_field(
            block_id,
            is_row,
            axis_id,
            "order",
            Some(SessionValue::Any(Any::String(new_order))),
            now_ms,
        )
    }

    /// Clear text in every cell of a table row (`is_row == true`) or column (`is_row == false`)
    /// in one atomic undo step.
    pub fn clear_table_axis(
        &mut self,
        block_id: &str,
        is_row: bool,
        axis_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let block_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        if !self.is_table_block(&block_target) {
            return Ok(None);
        }
        let entries: BTreeMap<String, SessionReadValue> =
            self.session.read_map(&block_target)?.into_iter().collect();
        let axis = self.table_axis_keys(&entries, is_row, false)?;
        let others = if axis.active().values().any(|id| id == axis_id) {
            self.table_axis_ids_in_order(&entries, !is_row)?
        } else {
            Vec::new()
        };
        let any_flat_cell = any_flat_cell(&entries);
        // Plan once from one read: a clear writes no key that changes the target of another cell.
        let mut ops = Vec::new();
        for other in others {
            let (rid, cid) = if is_row {
                (axis_id, other.as_str())
            } else {
                (other.as_str(), axis_id)
            };
            let (target, value) = self.resolve_table_cell_in_entries(
                &entries,
                any_flat_cell,
                &block_target,
                rid,
                cid,
            )?;
            match value {
                ResolvedCellValue::LiveText(identity) => {
                    let text = TypeTarget::Identity(identity);
                    // An inline embed has no plain text but has length.
                    if self.session.read_text_len(&text)? > 0 {
                        ops.push(CellClear::Text(text));
                    }
                }
                ResolvedCellValue::PlainString(s) if !s.is_empty() => {
                    ops.push(CellClear::Upgrade(target));
                }
                _ => {}
            }
        }
        if ops.is_empty() {
            // An edit without writes still ends the undo capture.
            if self.session.tx_depth() == 0 {
                self.stop_capturing()?;
                self.advance_time(now_ms)?;
            }
            return Ok(None);
        }
        self.structural_edit(now_ms, move |page| {
            for op in &ops {
                match op {
                    CellClear::Text(text) => {
                        let len = page.session.read_text_len(text)?;
                        if len > 0 {
                            page.session
                                .text_apply_delta(text, &[TextDeltaOp::Delete { delete: len }])?;
                        }
                    }
                    CellClear::Upgrade(target) => page.write_cell_text(target, Vec::new())?,
                }
            }
            Ok(())
        })
    }

    /// Logical IDs of the rows (`row == true`) or columns of a table block in visible order,
    /// each once, as `read_table` orders them.
    fn table_axis_ids_in_order(
        &self,
        entries: &BTreeMap<String, SessionReadValue>,
        row: bool,
    ) -> DocResult<Vec<String>> {
        let keys = self.table_axis_keys(entries, row, false)?;
        let group = if row { "prop:rows" } else { "prop:columns" };
        let nested = match entries.get(group) {
            Some(SessionReadValue::Map(id)) if !keys.is_flat() => {
                Some(TypeTarget::Identity(id.clone()))
            }
            _ => None,
        };
        let mut ordered = Vec::with_capacity(keys.active().len());
        for (physical, logical) in keys.active() {
            let order = match &nested {
                None => entries.get(&format!("{group}.{physical}.order")).cloned(),
                Some(target) => match self.session.get_map_value(target, physical)? {
                    Some(SessionReadValue::Map(item)) => self
                        .session
                        .get_map_value(&TypeTarget::Identity(item), "order")?,
                    _ => None,
                },
            };
            let order = match order {
                Some(SessionReadValue::Any(Any::String(s))) => s,
                _ => String::new(),
            };
            ordered.push((order, logical.as_str()));
        }
        crate::wasm_sort::sort(&mut ordered);
        let mut seen = BTreeSet::new();
        Ok(ordered
            .into_iter()
            .filter(|(_, id)| seen.insert(*id))
            .map(|(_, id)| id.to_owned())
            .collect())
    }

    /// Write `delta` as the new `Y.Text` of a cell.
    fn write_cell_text(&mut self, target: &CellWriteTarget, delta: Vec<TextDeltaOp>) -> DocResult {
        match target {
            CellWriteTarget::Flat {
                block_target,
                flat_key,
            } => {
                self.session
                    .map_set(block_target, flat_key.clone(), SessionValue::Text(delta))?;
            }
            CellWriteTarget::LegacyNestedCellMap { cell_target } => {
                self.session
                    .map_set(cell_target, "text".to_string(), SessionValue::Text(delta))?;
            }
            CellWriteTarget::LegacyNestedCellsMap {
                cells_target,
                cell_key,
            } => {
                let cell = SessionValue::Map(vec![("text".into(), SessionValue::Text(delta))]);
                self.session.map_set(cells_target, cell_key.clone(), cell)?;
            }
        }
        Ok(())
    }
}

/// One planned write of [`PageDocSession::clear_table_axis`].
#[derive(Clone)]
enum CellClear {
    /// Delete all content of a live `Y.Text`.
    Text(TypeTarget),
    /// Replace a non-empty scalar string with an empty `Y.Text`.
    Upgrade(CellWriteTarget),
}

/// `(id, order)` of every row (`is_row == true`) or column in visible order.
fn table_axis_orders(table: &TableData, is_row: bool) -> Vec<(&str, &str)> {
    if is_row {
        table
            .rows
            .iter()
            .map(|r| (r.row_id.as_str(), r.order.as_str()))
            .collect()
    } else {
        table
            .columns
            .iter()
            .map(|c| (c.column_id.as_str(), c.order.as_str()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionValue, TextDeltaOp, TextInsert, TypePath, TypeTarget};

    use crate::{schema::BlockSpec, session::PageDocSession};

    #[test]
    fn table_ops_reject_missing_target_and_corrupt_orders_and_support_nested_maps() {
        let mut page = PageDocSession::new("p1", 42).unwrap();
        page.add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        // Build a nested Y.Map table (rows, columns, cells as nested maps).
        page.structural_edit(3, |p| {
            p.add_raw_block(
                "tbl",
                "affine:table",
                1,
                vec![
                    (
                        "prop:rows".into(),
                        SessionValue::Map(vec![
                            (
                                "r1".into(),
                                SessionValue::Map(vec![
                                    ("rowId".into(), SessionValue::Any(Any::String("r1".into()))),
                                    ("order".into(), SessionValue::Any(Any::String("a0".into()))),
                                ]),
                            ),
                            (
                                "r2".into(),
                                SessionValue::Map(vec![
                                    ("rowId".into(), SessionValue::Any(Any::String("r2".into()))),
                                    ("order".into(), SessionValue::Any(Any::String("a1".into()))),
                                ]),
                            ),
                        ]),
                    ),
                    (
                        "prop:columns".into(),
                        SessionValue::Map(vec![(
                            "c1".into(),
                            SessionValue::Map(vec![
                                (
                                    "columnId".into(),
                                    SessionValue::Any(Any::String("c1".into())),
                                ),
                                ("order".into(), SessionValue::Any(Any::String("a0".into()))),
                            ]),
                        )]),
                    ),
                    (
                        "prop:cells".into(),
                        SessionValue::Map(vec![(
                            "r1:c1".into(),
                            SessionValue::Map(vec![(
                                "text".into(),
                                SessionValue::Any(Any::String("hi".into())),
                            )]),
                        )]),
                    ),
                ],
                Some("note"),
                None,
                3,
            )?;
            Ok(())
        })
        .unwrap();

        // Nonexistent target row/column must return Err (never silently insert at start).
        assert!(
            page.insert_table_row_before("tbl", Some("no-such-row"), "r-bad", 4)
                .is_err()
        );
        assert!(
            page.insert_table_column_before("tbl", Some("no-such-col"), "c-bad", 5)
                .is_err()
        );

        // Nested Y.Map operations: insert before, resize, background, move, delta upgrade, clear.
        page.insert_table_row_before("tbl", Some("r1"), "r0", 6)
            .unwrap();
        page.insert_table_column_before("tbl", Some("c1"), "c0", 7)
            .unwrap();
        page.set_table_column_width("tbl", "c1", 220.0, 8).unwrap();
        page.set_table_axis_background("tbl", true, "r1", Some("var(--affine-tag-blue)"), 9)
            .unwrap();
        page.move_table_axis("tbl", true, "r2", true, 10).unwrap();
        page.apply_table_cell_text_delta(
            "tbl",
            "r1",
            "c1",
            &[
                TextDeltaOp::Retain {
                    retain: 2,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("!".into()),
                    format: None,
                },
            ],
            11,
        )
        .unwrap();
        let snap = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(snap.rows.len(), 3);
        assert_eq!(snap.rows[0].row_id, "r0");
        assert_eq!(snap.columns.len(), 2);
        assert_eq!(snap.columns[0].column_id, "c0");
        assert_eq!(snap.columns[1].width, Some(220.0));
        assert_eq!(
            snap.cells
                .get(&("r1".into(), "c1".into()))
                .unwrap()
                .text
                .plain,
            "hi!"
        );
        page.clear_table_axis("tbl", true, "r1", 12).unwrap();
        let after_clear = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(
            after_clear
                .cells
                .get(&("r1".into(), "c1".into()))
                .unwrap()
                .text
                .plain,
            ""
        );

        // Duplicate order keys must return Err instead of writing invalid "a..." fallback keys.
        let rows_target = TypeTarget::Path(TypePath::root("blocks").key("tbl").key("prop:rows"));
        if let Some(y_octo::SessionReadValue::Map(r2_id)) =
            page.session.get_map_value(&rows_target, "r2").unwrap()
        {
            page.session
                .map_set(
                    &TypeTarget::Identity(r2_id),
                    "order".into(),
                    SessionValue::Any(Any::String(after_clear.rows[0].order.clone())),
                )
                .unwrap();
        }
        assert!(
            page.insert_table_row_before("tbl", Some("r2"), "r-dup", 13)
                .is_err()
        );
    }

    #[test]
    fn two_peer_concurrent_row_insert_produces_distinct_jittered_orders_and_supports_midpoint_insert()
     {
        let mut peer_a = PageDocSession::new("p-coop", 101).unwrap();
        peer_a
            .add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
            .unwrap();
        peer_a
            .add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("page"),
                None,
                2,
            )
            .unwrap();
        peer_a
            .add_block(
                "tbl",
                BlockSpec::Table {
                    rows: vec![vec!["A1".into()], vec!["A2".into()]],
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        let seed_v1 = peer_a.encode_update_v1().unwrap();

        let mut peer_b = PageDocSession::new("p-coop", 202).unwrap();
        peer_b.apply_remote_update_v1(&seed_v1).unwrap();

        let initial = peer_a.read_table_block("tbl").unwrap().unwrap();
        let r1_id = initial.rows[0].row_id.clone();
        let r2_id = initial.rows[1].row_id.clone();
        let r1_order = initial.rows[0].order.clone();
        let r2_order = initial.rows[1].order.clone();

        // Both peers concurrently insert a row before `r2` without seeing each other's update.
        let upd_a = peer_a
            .insert_table_row_before("tbl", Some(&r2_id), "row-peer-a", 10)
            .unwrap()
            .expect("peer A insert commit")
            .update;
        let upd_b = peer_b
            .insert_table_row_before("tbl", Some(&r2_id), "row-peer-b", 10)
            .unwrap()
            .expect("peer B insert commit")
            .update;

        peer_a.apply_remote_update_v1(&upd_b).unwrap();
        peer_b.apply_remote_update_v1(&upd_a).unwrap();

        let merged = peer_a.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(merged.rows.len(), 4);
        assert_eq!(merged.rows[0].row_id, r1_id);
        assert_eq!(merged.rows[3].row_id, r2_id);
        let first_mid = &merged.rows[1];
        let second_mid = &merged.rows[2];
        assert_ne!(
            first_mid.order, second_mid.order,
            "concurrent inserts at same slot must produce distinct jittered order keys"
        );
        assert!(r1_order < first_mid.order);
        assert!(first_mid.order < second_mid.order);
        assert!(second_mid.order < r2_order);

        // Subsequent midpoint insertion between the two concurrent rows must succeed cleanly.
        peer_a
            .insert_table_row_before("tbl", Some(&second_mid.row_id), "row-between", 20)
            .unwrap()
            .expect("midpoint insert between concurrent rows must succeed");
        let after_mid = peer_a.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(after_mid.rows.len(), 5);
        assert_eq!(after_mid.rows[2].row_id, "row-between");
        for pair in after_mid.rows.windows(2) {
            assert!(
                pair[0].order < pair[1].order,
                "row orders must stay strictly increasing: {} vs {}",
                pair[0].order,
                pair[1].order
            );
            assert!(crate::fractional_index::validate_order_key(&pair[0].order).is_ok());
            assert!(crate::fractional_index::validate_order_key(&pair[1].order).is_ok());
        }
    }

    #[test]
    fn move_table_axis_to_writes_one_order_per_real_move_and_undoes_in_one_step() {
        let ids = |page: &PageDocSession, is_row: bool| -> Vec<String> {
            let table = page.read_table_block("tbl").unwrap().unwrap();
            if is_row {
                table.rows.into_iter().map(|r| r.row_id).collect()
            } else {
                table.columns.into_iter().map(|c| c.column_id).collect()
            }
        };
        for (is_row, axis, gap, expected) in [
            (true, "row-0", 3, Some(["row-1", "row-2", "row-0", "row-3"])),
            (true, "row-3", 0, Some(["row-3", "row-0", "row-1", "row-2"])),
            (true, "row-1", 4, Some(["row-0", "row-2", "row-3", "row-1"])),
            (
                false,
                "col-2",
                1,
                Some(["col-0", "col-2", "col-1", "col-3"]),
            ),
            (true, "row-1", 1, None),
            (true, "row-1", 2, None),
            (false, "col-0", 5, None),
            (false, "missing", 0, None),
        ] {
            let mut page = PageDocSession::new("p-move", 7).unwrap();
            page.add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
                .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("page"),
                None,
                2,
            )
            .unwrap();
            let rows = (0..4)
                .map(|r| (0..4).map(|c| format!("{r}{c}")).collect())
                .collect();
            page.add_block("tbl", BlockSpec::Table { rows }, Some("note"), None, 3)
                .unwrap();
            page.stop_capturing().unwrap();
            let before = page.read_table_block("tbl").unwrap().unwrap();
            let commit = page
                .move_table_axis_to("tbl", is_row, axis, gap, 10)
                .unwrap();
            let case = format!("{axis} -> {gap}");
            let Some(expected) = expected else {
                assert!(commit.is_none(), "{case}: zero writes");
                assert_eq!(page.read_table_block("tbl").unwrap().unwrap(), before);
                continue;
            };
            assert!(commit.is_some(), "{case}");
            assert_eq!(ids(&page, is_row), expected, "{case}");
            let after = page.read_table_block("tbl").unwrap().unwrap();
            assert_eq!(after.cells, before.cells, "{case}: cells follow their ids");
            page.undo().unwrap();
            assert_eq!(
                page.read_table_block("tbl").unwrap().unwrap(),
                before,
                "{case}: one undo step"
            );
        }
    }

    #[test]
    fn clear_table_axis_clears_embeds_and_scalars_in_one_step_and_skips_no_ops() {
        use y_octo::SessionReadValue;

        let str_val = |s: &str| SessionValue::Any(Any::String(s.into()));
        let embed = SessionValue::Text(vec![TextDeltaOp::Insert {
            insert: TextInsert::Embed(vec![Any::String("ref".into())]),
            format: None,
        }]);
        let mut props: Vec<(String, SessionValue)> = vec![
            ("prop:rows.r1.order".into(), str_val("a0")),
            ("prop:rows.r2.order".into(), str_val("a1")),
            ("prop:rows.r2.rowId".into(), str_val("r1")),
            ("prop:rows.r3.order".into(), str_val("a2")),
        ];
        for (col, cell) in [
            ("c.1", Some(embed)),
            ("c2", Some(str_val("x"))),
            ("c3", Some(str_val(""))),
            ("c4", Some(SessionValue::Text(Vec::new()))),
            ("c5", None),
        ] {
            props.push((format!("prop:columns.{col}.order"), str_val("a0")));
            if let Some(cell) = cell {
                props.push((format!("prop:cells.r1:{col}.text"), cell));
            }
        }
        props.push(("prop:cells.r3:c2.text".into(), str_val("keep")));
        let mut page = PageDocSession::new("p-clear", 9).unwrap();
        page.add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        page.add_raw_block("tbl", "affine:table", 1, props, Some("note"), None, 3)
            .unwrap();
        page.stop_capturing().unwrap();
        let before = page.read_table_block("tbl").unwrap().unwrap();
        let block = TypeTarget::Path(TypePath::root("blocks").key("tbl"));
        let cell = |page: &PageDocSession, col: &str| {
            page.session
                .get_map_value(&block, &format!("prop:cells.r1:{col}.text"))
                .unwrap()
        };
        let text_len = |page: &PageDocSession, col: &str| match cell(page, col) {
            Some(SessionReadValue::Text(id)) => page
                .session
                .read_text_len(&TypeTarget::Identity(id))
                .unwrap(),
            other => panic!("{col}: expected a Y.Text, got {other:?}"),
        };
        let rev = page.revision();
        for (is_row, axis) in [(true, "missing"), (false, "missing"), (true, "r3x")] {
            assert!(
                page.clear_table_axis("tbl", is_row, axis, 4)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(
            page.clear_table_axis("tbl", false, "c5", 4)
                .unwrap()
                .is_none()
        );
        assert!(
            page.clear_table_axis("note", true, "r1", 4)
                .unwrap()
                .is_none()
        );
        assert_eq!(page.revision(), rev, "no-op clears write nothing");

        page.clear_table_axis("tbl", true, "r1", 5)
            .unwrap()
            .unwrap();
        assert_eq!(text_len(&page, "c.1"), 0, "an embed-only cell is cleared");
        assert_eq!(text_len(&page, "c2"), 0, "a scalar becomes an empty Y.Text");
        assert_eq!(
            cell(&page, "c3"),
            Some(SessionReadValue::Any(Any::String(String::new())))
        );
        assert_eq!(cell(&page, "c5"), None);
        let after = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(after.cells[&("r3".into(), "c2".into())].text.plain, "keep");
        assert!(
            page.clear_table_axis("tbl", true, "r1", 6)
                .unwrap()
                .is_none()
        );
        page.undo().unwrap().unwrap();
        assert_eq!(page.read_table_block("tbl").unwrap().unwrap(), before);
        page.redo().unwrap().unwrap();
        assert_eq!(page.read_table_block("tbl").unwrap().unwrap(), after);

        // A clear without writes still splits typing into two undo steps.
        let plain = |page: &PageDocSession| {
            let table = page.read_table_block("tbl").unwrap().unwrap();
            table.cells[&("r3".into(), "c2".into())].text.plain.clone()
        };
        for (axis, now) in [("c5", 41), ("missing", 51)] {
            page.splice_table_cell_text("tbl", "r3", "c2", 0, 0, "a", now)
                .unwrap()
                .unwrap();
            assert!(
                page.clear_table_axis("tbl", false, axis, now + 1)
                    .unwrap()
                    .is_none()
            );
            page.splice_table_cell_text("tbl", "r3", "c2", 0, 0, "b", now + 2)
                .unwrap()
                .unwrap();
            page.undo().unwrap().unwrap();
            assert_eq!(plain(&page), "akeep", "{axis}");
            page.undo().unwrap().unwrap();
            assert_eq!(plain(&page), "keep", "{axis}");
        }
    }
}

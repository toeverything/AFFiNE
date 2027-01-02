//! Append, trim, and duplicate table axes and their cells in one undo step.

use std::collections::{BTreeMap, HashSet};

use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

use crate::{DocError, DocResult, read::TableData};

use super::{PageCommit, PageDocSession};

#[derive(Default)]
struct TableAxisEntry {
    logical_id: String,
    order: String,
}

fn table_axis_string(value: Option<&SessionReadValue>) -> Option<&str> {
    match value {
        Some(SessionReadValue::Any(Any::String(value))) => Some(value),
        _ => None,
    }
}

fn reject_duplicate_axis_ids(
    kind: &str,
    mut seen: HashSet<String>,
    incoming: &[String],
) -> DocResult {
    for id in incoming {
        if id.is_empty() || !seen.insert(id.clone()) {
            return Err(DocError::InvalidState(format!(
                "duplicate or empty table {kind} id: {id}"
            )));
        }
    }
    Ok(())
}

impl TableData {
    /// Count consecutive empty axes at the end. Keep one row and one column.
    pub fn empty_table_tail(&self, rows: bool) -> usize {
        let occupied: HashSet<_> = self
            .cells
            .iter()
            .filter(|(_, cell)| !cell.text.is_empty())
            .map(|((row, col), _)| if rows { row } else { col })
            .collect();
        if rows {
            self.rows
                .iter()
                .skip(1)
                .rev()
                .take_while(|r| !occupied.contains(&r.row_id))
                .count()
        } else {
            self.columns
                .iter()
                .skip(1)
                .rev()
                .take_while(|c| !occupied.contains(&c.column_id))
                .count()
        }
    }
}

impl PageDocSession {
    /// Append `row_ids` after the last row and `column_ids` after the last column of `block_id`,
    /// with an empty `Y.Text` for every new cell, in one atomic undo step. Keeps the storage
    /// format of the table (nested `Y.Map` or flat dotted keys).
    pub fn append_table_rows_and_columns(
        &mut self,
        block_id: &str,
        row_ids: &[String],
        column_ids: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if row_ids.is_empty() && column_ids.is_empty() {
            return Ok(None);
        }
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        let (used_rows, used_cols) = self.reserved_table_axis_ids(block_id, &table)?;
        reject_duplicate_axis_ids("row", used_rows, row_ids)?;
        reject_duplicate_axis_ids("column", used_cols, column_ids)?;
        let rows = self.orders_after(table.rows.last().map(|r| r.order.clone()), row_ids)?;
        let columns =
            self.orders_after(table.columns.last().map(|c| c.order.clone()), column_ids)?;
        let all_columns: Vec<&str> = table
            .columns
            .iter()
            .map(|c| c.column_id.as_str())
            .chain(column_ids.iter().map(String::as_str))
            .collect();
        let new_cells: Vec<(String, String)> = table
            .rows
            .iter()
            .map(|r| r.row_id.as_str())
            .chain(row_ids.iter().map(String::as_str))
            .flat_map(|row| {
                let new_row = row_ids.iter().any(|id| id == row);
                all_columns
                    .iter()
                    .filter(move |col| new_row || column_ids.iter().any(|id| id == *col))
                    .map(move |col| (row.to_string(), col.to_string()))
            })
            .collect();
        let (rows_nested, columns_nested, cells_nested) =
            self.table_nested_map_targets(block_id)?;
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        self.structural_edit(now_ms, move |page| {
            for (id, order) in &rows {
                page.set_table_axis_entry(
                    &block,
                    rows_nested.as_ref(),
                    "rows",
                    "rowId",
                    id,
                    order,
                )?;
            }
            for (id, order) in &columns {
                page.set_table_axis_entry(
                    &block,
                    columns_nested.as_ref(),
                    "columns",
                    "columnId",
                    id,
                    order,
                )?;
            }
            for (row, col) in &new_cells {
                match &cells_nested {
                    Some(cells) => page.session.map_set(
                        cells,
                        format!("{row}:{col}"),
                        SessionValue::Map(vec![(
                            "text".to_string(),
                            SessionValue::Text(Vec::new()),
                        )]),
                    )?,
                    None => page.session.map_set(
                        &block,
                        format!("prop:cells.{row}:{col}.text"),
                        SessionValue::Text(Vec::new()),
                    )?,
                };
            }
            Ok(())
        })
    }

    /// Recheck the current document on release and remove the physical trailing axes.
    pub fn trim_empty_table_tail(
        &mut self,
        block_id: &str,
        rows: usize,
        cols: usize,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        let rows = if rows == 0 {
            0
        } else {
            rows.min(table.empty_table_tail(true))
        };
        let cols = if cols == 0 {
            0
        } else {
            cols.min(table.empty_table_tail(false))
        };
        if rows == 0 && cols == 0 {
            return Ok(None);
        }

        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let entries: BTreeMap<_, _> = self.session.read_map(&block)?.into_iter().collect();
        let nested = |group| match entries.get(group) {
            Some(SessionReadValue::Map(id)) => Some(TypeTarget::Identity(id.clone())),
            _ => None,
        };
        let mut removals: Vec<(TypeTarget, Vec<String>)> = Vec::new();
        let mut flat = Vec::new();
        let mut unused_rows = HashSet::new();
        let mut unused_cols = HashSet::new();
        for (group, field, count, unused) in [
            ("prop:rows", "rowId", rows, &mut unused_rows),
            ("prop:columns", "columnId", cols, &mut unused_cols),
        ] {
            if count == 0 {
                continue;
            }
            let prefix = format!("{group}.");
            let mut flat_axes = BTreeMap::<_, TableAxisEntry>::new();
            for (key, value) in entries.range(prefix.clone()..) {
                if !key.starts_with(&prefix) {
                    break;
                }
                let Some((physical, attr)) =
                    TableData::parse_flat_axis_key(key, group == "prop:rows")
                else {
                    continue;
                };
                let axis = flat_axes
                    .entry(physical.to_owned())
                    .or_insert_with(|| TableAxisEntry {
                        logical_id: physical.to_owned(),
                        ..TableAxisEntry::default()
                    });
                match (attr, table_axis_string(Some(value))) {
                    (attr, Some(id)) if attr == field && !id.is_empty() => {
                        axis.logical_id = id.into()
                    }
                    ("order", Some(order)) => axis.order = order.into(),
                    _ => {}
                }
            }

            let target = nested(group);
            let flat_is_active = !flat_axes.is_empty();
            let mut nested_axes = Vec::new();
            if let Some(target) = &target {
                for (physical, value) in self.session.read_map(target)? {
                    let SessionReadValue::Map(item) = value else {
                        continue;
                    };
                    let item = TypeTarget::Identity(item);
                    let id = self.session.get_map_value(&item, field)?;
                    let logical_id = table_axis_string(id.as_ref())
                        .filter(|id| !id.is_empty())
                        .unwrap_or(&physical)
                        .to_owned();
                    let order = if flat_is_active {
                        String::new()
                    } else {
                        let order = self.session.get_map_value(&item, "order")?;
                        table_axis_string(order.as_ref())
                            .unwrap_or_default()
                            .to_owned()
                    };
                    nested_axes.push((physical, TableAxisEntry { logical_id, order }));
                }
            }
            let (mut active, shadowed) = if flat_is_active {
                (flat_axes.into_iter().collect::<Vec<_>>(), nested_axes)
            } else {
                (nested_axes, Vec::new())
            };
            // Match the table reader's stable sort, including ties in order and logical ID.
            crate::wasm_sort::sort_by(&mut active, |(_, a), (_, b)| {
                a.order
                    .cmp(&b.order)
                    .then_with(|| a.logical_id.cmp(&b.logical_id))
            });
            let count = count.min(active.len().saturating_sub(1));
            if count == 0 {
                continue;
            }
            let (kept, removed) = active.split_at(active.len() - count);
            let kept_ids: HashSet<_> = kept
                .iter()
                .map(|(_, axis)| axis.logical_id.as_str())
                .collect();
            unused.extend(
                removed
                    .iter()
                    .map(|(_, axis)| &axis.logical_id)
                    .filter(|id| !kept_ids.contains(id.as_str()))
                    .cloned(),
            );

            if flat_is_active {
                let removed: HashSet<_> = removed.iter().map(|(key, _)| key.as_str()).collect();
                flat.extend(
                    entries
                        .range(prefix.clone()..)
                        .map_while(|(key, _)| key.strip_prefix(&prefix).map(|rest| (key, rest)))
                        .filter_map(|(key, rest)| {
                            let (physical, _) = rest.rsplit_once('.')?;
                            removed.contains(physical).then(|| key.clone())
                        }),
                );
            }
            if let Some(target) = target {
                let keys = if flat_is_active {
                    shadowed
                        .into_iter()
                        .filter_map(|(key, axis)| unused.contains(&axis.logical_id).then_some(key))
                        .collect()
                } else {
                    removed.iter().map(|(key, _)| key.clone()).collect()
                };
                removals.push((target, keys));
            }
        }

        if !unused_rows.is_empty() || !unused_cols.is_empty() {
            let unused_cell = |key: &str| {
                key.split_once(':').is_some_and(|(row, col)| {
                    unused_rows.contains(row) || unused_cols.contains(col)
                })
            };
            flat.extend(
                entries
                    .keys()
                    .filter(|key| {
                        key.strip_prefix("prop:cells.")
                            .and_then(|rest| rest.rsplit_once('.'))
                            .is_some_and(|(cell, _)| unused_cell(cell))
                    })
                    .cloned(),
            );
            if let Some(target) = nested("prop:cells") {
                let keys = self
                    .session
                    .read_map(&target)?
                    .into_iter()
                    .filter_map(|(key, _)| unused_cell(&key).then_some(key))
                    .collect();
                removals.push((target, keys));
            }
        }
        if flat.is_empty() && removals.iter().all(|(_, keys)| keys.is_empty()) {
            return Ok(None);
        }
        removals.push((block, flat));
        self.structural_edit(now_ms, |page| {
            for (target, keys) in &removals {
                for key in keys {
                    page.session.map_remove(target, key)?;
                }
            }
            Ok(())
        })
    }

    /// Copy one axis, its dimensions, colors and rich cell text into the adjacent slot.
    pub fn duplicate_table_axis(
        &mut self,
        block_id: &str,
        row: bool,
        source: &str,
        target: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(table) = self.read_table_block(block_id)? else {
            return Ok(None);
        };
        let (bg, width) = if row {
            let Some(r) = table.rows.iter().find(|r| r.row_id == source) else {
                return Ok(None);
            };
            (r.background_color.as_deref(), None)
        } else {
            let Some(c) = table.columns.iter().find(|c| c.column_id == source) else {
                return Ok(None);
            };
            (c.background_color.as_deref(), c.width)
        };
        let (_, columns, cells) = self.table_nested_map_targets(block_id)?;
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        self.structural_edit(now_ms, |page| {
            if row {
                page.insert_table_row(block_id, Some(source), target, now_ms)?;
            } else {
                page.insert_table_column(block_id, Some(source), target, now_ms)?;
            }
            if let Some(bg) = bg {
                page.set_table_axis_background(block_id, row, target, Some(bg), now_ms)?;
            }
            if let Some(width) = width {
                let value = SessionValue::Any(Any::Float64(width.into()));
                if columns.is_some() {
                    let column = TypeTarget::Path(
                        TypePath::root("blocks")
                            .key(block_id)
                            .key("prop:columns")
                            .key(target),
                    );
                    page.session.map_set(&column, "width".into(), value)?;
                } else {
                    page.session
                        .map_set(&block, format!("prop:columns.{target}.width"), value)?;
                }
            }
            for ((rid, cid), cell) in &table.cells {
                if cell.text.is_empty() || (if row { rid } else { cid }) != source {
                    continue;
                }
                let key = if row {
                    format!("{target}:{cid}")
                } else {
                    format!("{rid}:{target}")
                };
                let text = SessionValue::Text(cell.text.delta.clone());
                if let Some(cells) = &cells {
                    page.session.map_set(
                        cells,
                        key,
                        SessionValue::Map(vec![("text".into(), text)]),
                    )?;
                } else {
                    page.session
                        .map_set(&block, format!("prop:cells.{key}.text"), text)?;
                }
            }
            Ok(())
        })
    }

    /// Pair each of `ids` with an order key that sorts after `last` and after the ids before it.
    fn orders_after(
        &self,
        mut last: Option<String>,
        ids: &[String],
    ) -> DocResult<Vec<(String, String)>> {
        ids.iter()
            .map(|id| {
                let order = self.next_jittered_order_key(last.as_deref(), None)?;
                last = Some(order.clone());
                Ok((id.clone(), order))
            })
            .collect()
    }

    /// Write the id and the order of one row or column in the storage format of the table.
    fn set_table_axis_entry(
        &mut self,
        block: &TypeTarget,
        nested: Option<&TypeTarget>,
        axis: &str,
        id_field: &str,
        id: &str,
        order: &str,
    ) -> DocResult {
        let id_value = SessionValue::Any(Any::String(id.to_string()));
        let order_value = SessionValue::Any(Any::String(order.to_string()));
        match nested {
            Some(target) => {
                self.session.map_set(
                    target,
                    id.to_string(),
                    SessionValue::Map(vec![
                        (id_field.to_string(), id_value),
                        ("order".to_string(), order_value),
                    ]),
                )?;
            }
            None => {
                self.session
                    .map_set(block, format!("prop:{axis}.{id}.{id_field}"), id_value)?;
                self.session
                    .map_set(block, format!("prop:{axis}.{id}.order"), order_value)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::BlockSpec;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Storage {
        Flat,
        Nested,
        Mixed,
    }

    fn import_trim_table(storage: Storage, row_ids: &[&str], col_ids: &[&str]) -> PageDocSession {
        let string = |s: &str| SessionValue::Any(Any::String(s.into()));
        let mut props = Vec::new();
        for (group, id_attr, ids) in [("rows", "rowId", row_ids), ("columns", "columnId", col_ids)]
        {
            let mut nested = vec![("scalar".into(), string("ignored"))];
            for (index, &id) in ids.iter().enumerate() {
                let physical = format!("p.{}", ids.len() - index);
                let attrs = [
                    (id_attr, string(id)),
                    ("order", string(&format!("a{index}"))),
                    (
                        "backgroundColor",
                        string(if index == 0 { "blue" } else { "red" }),
                    ),
                    ("width", SessionValue::Any(Any::Integer(185 + index as i32))),
                ];
                if storage != Storage::Nested {
                    props.extend(attrs.iter().map(|(field, value)| {
                        (format!("prop:{group}.{physical}.{field}"), value.clone())
                    }));
                }
                nested.push((
                    physical,
                    SessionValue::Map(
                        attrs
                            .into_iter()
                            .map(|(key, value)| (key.into(), value))
                            .collect(),
                    ),
                ));
            }
            if storage != Storage::Flat {
                props.push((format!("prop:{group}"), SessionValue::Map(nested)));
            }
        }
        let mut nested_cells = Vec::new();
        let rows: std::collections::BTreeSet<_> = row_ids.iter().copied().collect();
        let cols: std::collections::BTreeSet<_> = col_ids.iter().copied().collect();
        for row in rows {
            for &col in &cols {
                let key = format!("{row}:{col}");
                if storage != Storage::Nested {
                    props.push((
                        format!("prop:cells.{key}.text"),
                        SessionValue::Text(Vec::new()),
                    ));
                }
                if storage != Storage::Flat {
                    nested_cells.push((
                        key,
                        SessionValue::Map(vec![("text".into(), SessionValue::Text(Vec::new()))]),
                    ));
                }
            }
        }
        if storage != Storage::Flat {
            props.push(("prop:cells".into(), SessionValue::Map(nested_cells)));
        }

        let mut page = PageDocSession::new("table-trim", 17).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Table".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_raw_block("tbl", "affine:table", 1, props, Some("note"), None, 3)
            .unwrap();
        page
    }

    fn reload_trim_table(page: &PageDocSession) -> PageDocSession {
        let mut reader = PageDocSession::new("table-trim", 18).unwrap();
        reader
            .apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        reader
    }

    #[test]
    fn trim_table_tail_preserves_physical_prefix_and_shared_cells_through_undo() {
        let rows = &["A", "B", "C", "A"];
        let cols = &["C1", "C2", "C3", "C4"];
        for storage in [Storage::Flat, Storage::Nested, Storage::Mixed] {
            for (row_ids, col_ids, trim, kept) in [
                (&rows[..], &cols[..], (1, 0), (3, 4)),
                (&["A", "A"][..], &cols[..], (1, 0), (1, 4)),
                (&["A", "A"][..], &cols[..], (2, 0), (1, 4)),
                (&rows[..], &["C1", "C2", "C1"][..], (0, 1), (4, 2)),
                (&rows[..], &["C1", "C1"][..], (0, 1), (4, 1)),
                (&rows[..], &["C1", "C1"][..], (0, 2), (4, 1)),
                (&rows[..], &["C1", "C2", "C1"][..], (2, 1), (2, 2)),
            ] {
                let mut page = import_trim_table(storage, row_ids, col_ids);
                let before = page.read_table_block("tbl").unwrap().unwrap();
                assert_eq!(before.rows[0].background_color.as_deref(), Some("blue"));
                assert_eq!(before.columns[0].width, Some(185.0));
                let mut expected = before.clone();
                expected.rows.truncate(kept.0);
                expected.columns.truncate(kept.1);
                expected.cells.retain(|(r, c), _| {
                    row_ids[..kept.0].contains(&r.as_str())
                        && col_ids[..kept.1].contains(&c.as_str())
                });

                page.trim_empty_table_tail("tbl", trim.0, trim.1, 4)
                    .unwrap()
                    .unwrap();
                let reader = reload_trim_table(&page);
                assert_eq!(
                    reader.read_table_block("tbl").unwrap().unwrap(),
                    expected,
                    "{storage:?}, {row_ids:?}, {col_ids:?}, {trim:?}"
                );
                let block = TypeTarget::Path(TypePath::root("blocks").key("tbl"));
                let raw: BTreeMap<_, _> = reader
                    .inner()
                    .read_map(&block)
                    .unwrap()
                    .into_iter()
                    .collect();
                for (group, ids, kept) in [
                    ("prop:rows", row_ids, kept.0),
                    ("prop:columns", col_ids, kept.1),
                ] {
                    let map = raw.get(group).and_then(|value| match value {
                        SessionReadValue::Map(id) => Some(TypeTarget::Identity(id.clone())),
                        _ => None,
                    });
                    for (index, id) in ids.iter().enumerate() {
                        let key = format!("p.{}", ids.len() - index);
                        if storage != Storage::Nested {
                            assert_eq!(
                                raw.contains_key(&format!("{group}.{key}.order")),
                                index < kept
                            );
                        }
                        if let Some(map) = &map {
                            let remains = if storage == Storage::Nested {
                                index < kept
                            } else {
                                ids[..kept].contains(id)
                            };
                            assert_eq!(
                                reader.inner().get_map_value(map, &key).unwrap().is_some(),
                                remains
                            );
                        }
                    }
                }
                page.undo().unwrap().unwrap();
                assert_eq!(
                    reload_trim_table(&page)
                        .read_table_block("tbl")
                        .unwrap()
                        .unwrap(),
                    before
                );
            }
        }
    }

    #[test]
    fn trim_table_tail_rechecks_occupied_axes_at_commit() {
        let mut page = import_trim_table(Storage::Flat, &["A", "A"], &["C", "C"]);
        let preview = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(
            (
                preview.empty_table_tail(true),
                preview.empty_table_tail(false)
            ),
            (1, 1)
        );

        page.splice_table_cell_text("tbl", "A", "C", 0, 0, "arrived", 4)
            .unwrap()
            .unwrap();
        let before = page.encode_update_v1().unwrap();
        assert!(
            page.trim_empty_table_tail("tbl", 1, 1, 5)
                .unwrap()
                .is_none()
        );
        assert_eq!(page.encode_update_v1().unwrap(), before);
    }

    fn seed_table() -> PageDocSession {
        let mut page = PageDocSession::new("page-table-dup", 17).expect("page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Table Guard".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "tbl",
            BlockSpec::Table {
                rows: vec![vec!["a0".into(), "b0".into()]],
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.append_table_rows_and_columns("tbl", &["row-native-11-1".into()], &[], 4)
            .unwrap()
            .unwrap();
        let table = page.read_table_block("tbl").unwrap().unwrap();
        let col0 = table.columns[0].column_id.clone();
        page.splice_table_cell_text("tbl", "row-native-11-1", &col0, 0, 0, "kept", 5)
            .unwrap()
            .unwrap();
        page
    }

    #[test]
    fn axis_duplicates_keep_rich_text_in_independent_shared_cells() {
        use y_octo::{TextAttributes, TextDeltaOp, TextInsert};
        for row in [true, false] {
            let mut page = seed_table();
            let mut marks = TextAttributes::default();
            marks.insert("bold".into(), Any::True);
            let delta = vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("kept".into()),
                format: Some(marks),
            }];
            page.set_block_prop(
                "tbl",
                "prop:cells.row-0:col-0.text",
                SessionValue::Text(delta.clone()),
                10,
            )
            .unwrap();
            let source = if row { "row-0" } else { "col-0" };
            page.set_table_axis_background("tbl", row, source, Some("blue"), 11)
                .unwrap();
            page.set_table_column_width("tbl", "col-0", 185.0, 12)
                .unwrap();
            page.duplicate_table_axis("tbl", row, source, "copy", 13)
                .unwrap()
                .unwrap();
            let copy = if row {
                ("copy".into(), "col-0".into())
            } else {
                ("row-0".into(), "copy".into())
            };
            let table = page.read_table_block("tbl").unwrap().unwrap();
            assert_eq!(table.cells[&copy].text.delta, delta);
            if row {
                assert_eq!(table.rows[1].background_color.as_deref(), Some("blue"));
            } else {
                assert_eq!(
                    (
                        table.columns[1].width,
                        table.columns[1].background_color.as_deref()
                    ),
                    (Some(185.0), Some("blue"))
                );
            }
            page.splice_table_cell_text("tbl", &copy.0, &copy.1, 0, 4, "edited", 14)
                .unwrap();
            assert_eq!(
                page.read_table_block("tbl").unwrap().unwrap().cells
                    [&("row-0".into(), "col-0".into())]
                    .text
                    .delta,
                delta
            );
        }
    }

    #[test]
    fn table_axis_mutations_reject_duplicate_or_existing_ids_without_overwriting_cells() {
        let mut page = seed_table();
        let before = page.read_table_block("tbl").unwrap().unwrap();
        let existing_row = "row-native-11-1".to_string();
        let existing_col = before.columns[0].column_id.clone();
        assert_eq!(before.rows.len(), 2);
        assert_eq!(
            before
                .cells
                .get(&(existing_row.clone(), existing_col.clone()))
                .map(|c| c.text.plain.as_str()),
            Some("kept")
        );

        let append_cases: [(&str, Vec<String>, Vec<String>); 4] = [
            ("existing row", vec![existing_row.clone()], vec![]),
            ("existing col", vec![], vec![existing_col.clone()]),
            (
                "in-batch dup rows",
                vec!["row-dup".into(), "row-dup".into()],
                vec![],
            ),
            (
                "in-batch dup cols",
                vec![],
                vec!["col-dup".into(), "col-dup".into()],
            ),
        ];
        for (label, rows, cols) in append_cases {
            let err = page
                .append_table_rows_and_columns("tbl", &rows, &cols, 10)
                .expect_err(label);
            assert!(
                matches!(err, DocError::InvalidState(_)),
                "{label}: expected InvalidState, got {err:?}"
            );
        }

        assert!(matches!(
            page.insert_table_row("tbl", None, &existing_row, 11),
            Err(DocError::InvalidState(_))
        ));
        assert!(matches!(
            page.insert_table_column("tbl", None, &existing_col, 12),
            Err(DocError::InvalidState(_))
        ));
        assert!(matches!(
            page.insert_table_row_before("tbl", None, &existing_row, 13),
            Err(DocError::InvalidState(_))
        ));
        assert!(matches!(
            page.insert_table_column_before("tbl", None, &existing_col, 14),
            Err(DocError::InvalidState(_))
        ));

        let after = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(after.rows.len(), 2);
        assert_eq!(after.columns.len(), before.columns.len());
        assert_eq!(
            after
                .cells
                .get(&(existing_row, existing_col))
                .map(|c| c.text.plain.as_str()),
            Some("kept"),
            "rejected duplicate axis writes must never clear existing cell text"
        );
    }

    #[test]
    fn trim_empty_table_tail_ignores_unknown_flat_axis_keys_for_rows_and_columns() {
        let str_val = |s: &str| SessionValue::Any(Any::String(s.into()));
        let text_val = |s: &str| {
            SessionValue::Text(vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(s.into()),
                format: None,
            }])
        };

        let cases = [
            (
                "row-tail",
                vec![
                    ("prop:rows.a.customMeta", str_val("noise-a")),
                    ("prop:rows.r0.customMeta", str_val("noise-r0")),
                ],
                vec![("r0", "a0"), ("r1", "a1")],
                vec![("c0", "a0")],
                (1usize, 0usize),
                (1usize, 1usize),
                ["prop:rows.a.customMeta", "prop:rows.r0.customMeta"],
            ),
            (
                "col-tail",
                vec![
                    ("prop:columns.a.customMeta", str_val("noise-a")),
                    ("prop:columns.c0.customMeta", str_val("noise-c0")),
                ],
                vec![("r0", "a0")],
                vec![("c0", "a0"), ("c1", "a1")],
                (0usize, 1usize),
                (1usize, 1usize),
                ["prop:columns.a.customMeta", "prop:columns.c0.customMeta"],
            ),
        ];

        for (name, extra_flat, rows, cols, trim, kept_counts, keep_props) in cases {
            let mut props: Vec<(String, SessionValue)> = extra_flat
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect();
            props.push((
                "prop:rows".into(),
                SessionValue::Map(
                    rows.iter()
                        .map(|(id, order)| {
                            (
                                (*id).to_owned(),
                                SessionValue::Map(vec![
                                    ("rowId".into(), str_val(id)),
                                    ("order".into(), str_val(order)),
                                ]),
                            )
                        })
                        .collect(),
                ),
            ));
            props.push((
                "prop:columns".into(),
                SessionValue::Map(
                    cols.iter()
                        .map(|(id, order)| {
                            (
                                (*id).to_owned(),
                                SessionValue::Map(vec![
                                    ("columnId".into(), str_val(id)),
                                    ("order".into(), str_val(order)),
                                ]),
                            )
                        })
                        .collect(),
                ),
            ));
            let mut cell_entries = vec![(
                "r0:c0".into(),
                SessionValue::Map(vec![("text".into(), text_val("原文"))]),
            )];
            if rows.len() > 1 {
                cell_entries.push((
                    "r1:c0".into(),
                    SessionValue::Map(vec![("text".into(), text_val(""))]),
                ));
            }
            if cols.len() > 1 {
                cell_entries.push((
                    "r0:c1".into(),
                    SessionValue::Map(vec![("text".into(), text_val(""))]),
                ));
            }
            props.push(("prop:cells".into(), SessionValue::Map(cell_entries)));

            let mut page = PageDocSession::new(format!("table-trim-noise-{name}"), 29).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Table".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            page.add_raw_block("tbl", "affine:table", 1, props, Some("note"), None, 3)
                .unwrap();

            page.stop_capturing().unwrap();
            page.trim_empty_table_tail("tbl", trim.0, trim.1, 10_000)
                .unwrap()
                .unwrap();

            page.snapshot_cache_mut().clear();
            let cold = page.read_page_snapshot().unwrap();
            let warm = page.read_page_snapshot().unwrap();
            let uncached = page.read_page_snapshot_uncached().unwrap();
            assert_eq!(cold, uncached, "{name}: cold == uncached");
            assert_eq!(warm, uncached, "{name}: warm == uncached");

            let tbl_block = cold.block("tbl").expect("tbl");
            for prop_key in keep_props {
                assert!(
                    tbl_block.props.contains_key(prop_key),
                    "{name}: missing {prop_key}"
                );
            }
            let table = page.read_table_block("tbl").unwrap().unwrap();
            assert_eq!(table.rows.len(), kept_counts.0, "{name}: rows");
            assert_eq!(table.columns.len(), kept_counts.1, "{name}: cols");
            assert_eq!(table.rows[0].row_id, "r0", "{name}: kept row");
            assert_eq!(table.columns[0].column_id, "c0", "{name}: kept col");
            assert_eq!(
                table.cell("r0", "c0").map(|c| c.text.plain.as_str()),
                Some("原文"),
                "{name}: kept cell text"
            );

            // Undo restores the trimmed empty tail and preserves the original content.
            page.undo().unwrap().unwrap();
            let undone = page.read_table_block("tbl").unwrap().unwrap();
            assert_eq!(undone.rows.len(), rows.len(), "{name}: undo rows");
            assert_eq!(undone.columns.len(), cols.len(), "{name}: undo cols");
            assert_eq!(
                undone.cell("r0", "c0").map(|c| c.text.plain.as_str()),
                Some("原文"),
                "{name}: undo cell text"
            );
            assert_eq!(
                page.read_page_snapshot().unwrap(),
                page.read_page_snapshot_uncached().unwrap(),
                "{name}: undo parity"
            );
        }
    }
}

//! Fill database cells with one value in one undo step (BlockSuite `0.27.5`
//! `fillSelectionWithFocusCellData`).

use std::collections::BTreeSet;

use y_octo::{Any, SessionReadValue, SessionValue, TextDeltaOp, TextInsert, TypePath, TypeTarget};

use crate::{DocResult, schema::DatabaseCellSpec};

use super::{
    PageCommit, PageDocSession, cell_text::ResolvedDbCellText, read_raw_database_cell_value,
    write_cell_in_tx,
};

/// The value that a fill writes into each target cell.
#[derive(Clone, Debug, PartialEq)]
pub enum DatabaseFillValue {
    /// The delta of a `title` or `rich-text` cell. A fill replaces the content of each live
    /// target `Y.Text` in place, as `Text.clear()` and `Text.applyDelta()` do.
    Text(Vec<TextDeltaOp>),
    /// The value of any other cell, written as `cell.valueSet` writes it.
    Cell(DatabaseCellSpec),
}

#[derive(Clone)]
enum FillWrite {
    LiveText(TypeTarget, Vec<TextDeltaOp>),
    Title(String, Vec<TextDeltaOp>),
    Cell(String, SessionValue),
}

fn is_empty_delta(delta: &[TextDeltaOp]) -> bool {
    delta.iter().all(|op| {
        matches!(
            op,
            TextDeltaOp::Insert {
                insert: TextInsert::Text(s),
                ..
            } if s.is_empty()
        )
    })
}

impl PageDocSession {
    /// Write `value` into the cells of `rows` in column `column_id` (`None` for the row title)
    /// of database `block_id` as one tracked undo step. The call skips rows that do not exist
    /// and skips no-op empty-to-empty writes.
    pub fn fill_database_cells(
        &mut self,
        block_id: &str,
        column_id: Option<&str>,
        rows: &[String],
        value: &DatabaseFillValue,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let children_target =
            TypeTarget::Path(TypePath::root("blocks").key(block_id).key("sys:children"));
        let Ok(children) = self.inner().read_array(&children_target) else {
            return Ok(None);
        };
        let existing_rows: BTreeSet<String> = children
            .into_iter()
            .filter_map(|item| match item {
                SessionReadValue::Any(Any::String(id)) => Some(id),
                _ => None,
            })
            .collect();
        let col_id = column_id.unwrap_or_default();
        let mut writes = Vec::with_capacity(rows.len());
        for row in rows {
            if !existing_rows.contains(row.as_str()) {
                continue;
            }
            let write = match value {
                DatabaseFillValue::Cell(spec) => {
                    if matches!(spec, DatabaseCellSpec::Null)
                        && matches!(
                            read_raw_database_cell_value(self, block_id, row, col_id)?,
                            None | Some(SessionReadValue::Any(Any::Null | Any::Undefined))
                        )
                    {
                        continue;
                    }
                    FillWrite::Cell(row.clone(), spec.clone().into_session_value())
                }
                DatabaseFillValue::Text(delta) => {
                    let empty_delta = is_empty_delta(delta);
                    let resolved = self.resolve_existing_database_cell_text(
                        block_id,
                        row,
                        col_id,
                        column_id.is_none(),
                    )?;
                    match resolved {
                        ResolvedDbCellText::LiveText(identity) => {
                            let target = TypeTarget::Identity(identity);
                            let len = self.inner().read_text_len(&target)?;
                            if len == 0 && empty_delta {
                                continue;
                            }
                            let mut ops = Vec::with_capacity(delta.len() + 1);
                            if len > 0 {
                                ops.push(TextDeltaOp::Delete { delete: len });
                            }
                            if !empty_delta {
                                ops.extend(delta.iter().cloned());
                            }
                            FillWrite::LiveText(target, ops)
                        }
                        ResolvedDbCellText::Empty if empty_delta => continue,
                        _ if column_id.is_none() => FillWrite::Title(
                            row.clone(),
                            if empty_delta {
                                Vec::new()
                            } else {
                                delta.clone()
                            },
                        ),
                        _ => FillWrite::Cell(
                            row.clone(),
                            SessionValue::Text(if empty_delta {
                                Vec::new()
                            } else {
                                delta.clone()
                            }),
                        ),
                    }
                }
            };
            writes.push(write);
        }
        if writes.is_empty() {
            return Ok(None);
        }
        let block_id = block_id.to_string();
        let column_id = col_id.to_string();
        self.structural_edit(now_ms, move |page| {
            for write in writes {
                match write {
                    FillWrite::LiveText(target, ops) => {
                        if !ops.is_empty() {
                            page.session_mut_in_tx()?.text_apply_delta(&target, &ops)?;
                        }
                    }
                    FillWrite::Title(row, delta) => {
                        let row_target = TypeTarget::Path(TypePath::root("blocks").key(&row));
                        page.session_mut_in_tx()?.map_set(
                            &row_target,
                            "prop:text".to_string(),
                            SessionValue::Text(delta),
                        )?;
                    }
                    FillWrite::Cell(row, value) => {
                        write_cell_in_tx(page, &block_id, &row, &column_id, value)?;
                    }
                }
            }
            Ok(())
        })
    }
}

//! The editors of the cells of the database rows of `Doc Info`, as `0.27.5`
//! `DocDatabaseBacklinkInfo` edits them: a tap flips a checkbox, a tap on the progress bar sets
//! its percent, `rich-text`, `number`, and `link` values edit in the one-line field of their
//! row, a `date` value in a calendar below it, and `select` and `multi-select` values in the
//! option list below it.

use affine_client::doc_backlinks::{DatabaseBacklinkRow, DatabaseCellEdit};
use blocksuite_playground_doc::{
    read::{DatabaseCellValue, DatabaseColumn},
    schema::DatabaseCellSpec,
};

use super::{
    MobileAppState,
    doc_info::{FieldOwner, PropertyEdit, PropertyFieldTarget},
};

/// A cell of a database row of `Doc Info`: the key of the row and the ID of the column.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CellRef {
    pub(crate) row: String,
    pub(crate) column: String,
}

/// A cell write: the row, the column ID, and the edit.
pub(crate) type CellWrite = (DatabaseBacklinkRow, String, DatabaseCellEdit);

/// The editor of the edited cell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum CellEditor {
    /// The one-line field of a `rich-text`, `number`, or `link` cell.
    Field,
    /// The calendar of a `date` cell, at the month of `month`.
    Date { month: String },
    /// The option list of a `select` or `multi-select` cell.
    Options,
}

/// The text of a `number` cell in its field, without a fraction for whole numbers.
fn format_cell_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        value.to_string()
    }
}

/// The text that the field of a cell of `column` starts with.
fn field_text(column: &DatabaseColumn, value: &DatabaseCellValue) -> String {
    match column.column_type.as_str() {
        "number" => value.as_f64().map(format_cell_number).unwrap_or_default(),
        "link" => value.as_str().unwrap_or_default().trim().to_owned(),
        _ => value.as_str().unwrap_or_default().to_owned(),
    }
}

/// The edit that the field text `text` of a cell of `column` writes, as the `0.27.5` cells read
/// it: blank text is zero for a `number`, other text that is no number writes nothing, and a
/// link is trimmed.
fn field_edit(column: &DatabaseColumn, text: String) -> Option<DatabaseCellEdit> {
    match column.column_type.as_str() {
        "number" => {
            let trimmed = text.trim();
            let value = if trimmed.is_empty() {
                0.0
            } else {
                trimmed
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite())?
            };
            Some(DatabaseCellEdit::Value(DatabaseCellSpec::Number(value)))
        }
        "link" => Some(DatabaseCellEdit::Value(DatabaseCellSpec::Text(
            text.trim().to_owned(),
        ))),
        _ => Some(DatabaseCellEdit::RichText(text)),
    }
}

impl MobileAppState {
    /// The row, the column, and the value of `cell` in the open `Doc Info`.
    pub(crate) fn database_cell(
        &self,
        cell: &CellRef,
    ) -> Option<(&DatabaseBacklinkRow, &DatabaseColumn, &DatabaseCellValue)> {
        let info = self.page_session.doc_info.as_ref()?;
        let row = info
            .database_rows
            .iter()
            .find(|row| row.key() == cell.row)?;
        let (column, value) = row
            .cells
            .iter()
            .find(|(column, _)| column.id == cell.column)?;
        Some((row, column, value))
    }

    /// Whether the cells of `row` take an edit: the document of the open `Doc Info` and the
    /// document of the row are both writable and outside the trash, as the desktop shell
    /// decides. A field that a closed `Doc Info` writes needs only the document of the row.
    pub(crate) fn can_edit_database_row(&self, row: &DatabaseBacklinkRow) -> bool {
        let ws_id = self.active_workspace_id();
        self.page_session
            .doc_info
            .as_ref()
            .is_none_or(|info| self.can_edit_doc_properties(ws_id, &info.doc_id))
            && self.can_edit_doc_properties(ws_id, &row.doc_id)
    }

    /// Whether the active workspace has untrashed documents whose state only its store holds.
    pub(crate) fn has_store_only_docs(&self) -> bool {
        let ws = self.active_workspace();
        ws.store_backed
            && ws
                .docs()
                .iter()
                .any(|doc| !doc.trashed && !ws.doc_crdt_updates().contains_key(&doc.id))
    }

    /// A tap on the value of cell `column` of database row `index`. A checkbox returns the edit
    /// that flips it. Another type opens its editor, or closes it when it is the open one.
    pub(crate) fn tap_database_cell(&mut self, index: usize, column: &str) -> Option<CellWrite> {
        let info = self.page_session.doc_info.as_ref()?;
        let cell = CellRef {
            row: info.database_rows.get(index)?.key(),
            column: column.to_owned(),
        };
        let (row, column, value) = self.database_cell(&cell)?;
        if !self.can_edit_database_row(row) {
            return None;
        }
        let editor = match column.column_type.as_str() {
            // The write inverts the value of its turn: an earlier tap can still wait.
            "checkbox" => {
                return Some((row.clone(), cell.column, DatabaseCellEdit::ToggleCheckbox));
            }
            "progress" => return None,
            "date" => CellEditor::Date {
                month: value
                    .as_f64()
                    .map(|ms| crate::views::format_local_ms(ms as i64, self.utc_offset_minutes))
                    .and_then(|local| local.get(..10).map(str::to_owned))
                    .unwrap_or_else(|| self.today_date.clone()),
            },
            "select" | "multi-select" => CellEditor::Options,
            _ => CellEditor::Field,
        };
        let initial = field_text(column, value);
        let (ws_id, doc_id) = (self.active_workspace_id().to_owned(), row.doc_id.clone());
        let cell_row = Some(row.clone());
        let info = self.page_session.doc_info.as_mut()?;
        if matches!(&info.editing, Some(PropertyEdit::Cell { cell: open, .. }) if *open == cell) {
            info.editing = None;
            return None;
        }
        if editor == CellEditor::Field {
            self.page_session.property_field.set(initial.clone());
            self.page_session.property_field_target = Some(PropertyFieldTarget {
                ws_id,
                doc_id,
                owner: FieldOwner::Cell(cell.clone()),
                initial,
                cell_row,
            });
        }
        info.editing = Some(PropertyEdit::Cell { cell, editor });
        None
    }

    /// The edit that sets the `progress` cell `column` of database row `index` to `percent`,
    /// clamped to `0..=100`, when the row takes an edit and the value changes. A document that
    /// `is_pending` names can still get an earlier write that the sheet does not show, so there
    /// the shown value counts as a change too.
    pub(crate) fn database_progress_edit(
        &self,
        index: usize,
        column: &str,
        percent: i64,
        is_pending: impl Fn(&str) -> bool,
    ) -> Option<CellWrite> {
        let info = self.page_session.doc_info.as_ref()?;
        let cell = CellRef {
            row: info.database_rows.get(index)?.key(),
            column: column.to_owned(),
        };
        let (row, column, value) = self.database_cell(&cell)?;
        let percent = percent.clamp(0, 100);
        (column.column_type == "progress"
            && self.can_edit_database_row(row)
            && (value.as_i64() != Some(percent) || is_pending(&row.doc_id)))
        .then(|| {
            (
                row.clone(),
                cell.column,
                DatabaseCellEdit::Value(DatabaseCellSpec::Integer(percent)),
            )
        })
    }

    /// End the edit of the field of a cell and return the edit that its text writes, when the
    /// user changed the text and it reads as a value of the column. The field keeps the row
    /// that it belongs to, so a closed `Doc Info` still writes it.
    pub(crate) fn take_doc_cell_field(&mut self) -> Option<CellWrite> {
        let (target, text) = self.take_field_if(|owner| matches!(owner, FieldOwner::Cell(_)))?;
        let (FieldOwner::Cell(cell), Some(row)) = (target.owner, target.cell_row) else {
            return None;
        };
        if text == target.initial || self.active_workspace_id() != target.ws_id {
            return None;
        }
        let (column, _) = row
            .cells
            .iter()
            .find(|(column, _)| column.id == cell.column)?;
        let edit = field_edit(column, text)?;
        Some((row, cell.column, edit))
    }

    /// The edit that picks option `option` in the option list of the edited cell: a
    /// `multi-select` adds or removes it and keeps the list open, and a `select` sets it, or
    /// clears the cell when it is the selected one, and closes the list.
    pub(crate) fn pick_database_option(&mut self, option: &str) -> Option<CellWrite> {
        let Some(PropertyEdit::Cell {
            cell,
            editor: CellEditor::Options,
        }) = self
            .page_session
            .doc_info
            .as_ref()
            .and_then(|info| info.editing.clone())
        else {
            return None;
        };
        let (row, column, value) = self.database_cell(&cell)?;
        if !self.can_edit_database_row(row)
            || !column
                .select_options()
                .iter()
                .any(|known| known.id == option)
        {
            return None;
        }
        let row = row.clone();
        let edit = if column.column_type == "multi-select" {
            DatabaseCellEdit::ToggleOption(option.to_owned())
        } else {
            let selected = matches!(value, DatabaseCellValue::Text(id) if id == option);
            if let Some(info) = self.page_session.doc_info.as_mut() {
                info.editing = None;
            }
            DatabaseCellEdit::Value(if selected {
                DatabaseCellSpec::Null
            } else {
                DatabaseCellSpec::Text(option.to_owned())
            })
        };
        Some((row, cell.column, edit))
    }

    /// End the edit of a `date` cell with day `date` (`YYYY-MM-DD`) and return the edit that
    /// writes the local midnight of that day, as `0.27.5` `DateCell` stores a picked day.
    pub(crate) fn take_database_cell_date(&mut self, date: &str) -> Option<CellWrite> {
        let info = self.page_session.doc_info.as_mut()?;
        let Some(PropertyEdit::Cell { cell, .. }) = info.editing.take_if(|edit| {
            matches!(
                edit,
                PropertyEdit::Cell {
                    editor: CellEditor::Date { .. },
                    ..
                }
            )
        }) else {
            return None;
        };
        let (row, ..) = self.database_cell(&cell)?;
        let offset_ms = i64::from(self.utc_offset_minutes) * 60_000;
        let ms = crate::views::journal_day_start_ms(date).saturating_sub(offset_ms);
        Some((
            row.clone(),
            cell.column,
            DatabaseCellEdit::Value(DatabaseCellSpec::Integer(ms)),
        ))
    }

    /// Show the cells that the document of the row `key` now holds, after an edit.
    pub(crate) fn refresh_database_row(
        &mut self,
        key: &str,
        cells: Vec<(DatabaseColumn, DatabaseCellValue)>,
    ) {
        if let Some(row) = self
            .page_session
            .doc_info
            .as_mut()
            .and_then(|info| info.database_rows.iter_mut().find(|row| row.key() == key))
        {
            row.cells = cells;
        }
    }
}

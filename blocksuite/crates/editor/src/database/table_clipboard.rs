use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseCellValue, DatabaseData, DatabaseSelectOption},
    schema::DatabaseCellSpec,
    session::PageDocSession,
};

use serde::{Deserialize, Serialize};

use super::{
    DatabaseFlowState, DatabaseUiState, ParsedCellInput,
    authoring_id::DatabaseIdAllocator,
    is_editable_column_type, next_tag_color, parse_cell_draft, resolve_initial_cell_draft,
    table_selection::{RowSlot, focused_position, grid_position, table_grid},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum TableClipboardCell {
    Text(String),
    Options {
        ids: Vec<String>,
        labels: Vec<String>,
        #[serde(default)]
        source: Option<TableClipboardColumn>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TableClipboardColumn {
    page: String,
    block: String,
    column: String,
}

impl TableClipboardCell {
    pub fn plain_text(&self) -> Cow<'_, str> {
        match self {
            Self::Text(value) => Cow::Borrowed(value),
            Self::Options { labels, .. } => Cow::Owned(labels.join(",")),
        }
    }
}

static EMPTY_CELL: TableClipboardCell = TableClipboardCell::Text(String::new());

fn selected_axes(
    ui: &DatabaseUiState,
    rows: &[RowSlot],
    columns: &[(String, String)],
) -> Option<(Vec<usize>, Vec<usize>)> {
    if let Some(range) = &ui.cell_range {
        let row_indices = rows
            .iter()
            .enumerate()
            .filter_map(|(i, (group, row))| range.contains_row(group.as_deref(), row).then_some(i))
            .collect();
        let column_indices = columns
            .iter()
            .enumerate()
            .filter_map(|(i, (id, _))| range.columns.contains(id).then_some(i))
            .collect();
        return Some((row_indices, column_indices));
    }
    let (row, col) = grid_position(rows, columns, &focused_position(ui)?)?;
    Some((vec![row], vec![col]))
}

pub fn copy_table_cells(
    page_guid: &str,
    state: &DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    titles: &BTreeMap<String, String>,
    offset: &dyn Fn(i64) -> i32,
) -> Option<Vec<Vec<TableClipboardCell>>> {
    let (rows, columns) = table_grid(state, block_id, data, titles, offset)?;
    let ui = state.state_for(block_id);
    let (selected_rows, selected_cols) = if ui.selected_rows.is_empty() {
        selected_axes(&ui, &rows, &columns)?
    } else {
        // A row selection copies every shown column of its shown rows in view order, each row
        // once (`0.27.5` `clipboard.ts` `getSelectedArea`). Paste and clear keep cell axes only.
        let mut seen = BTreeSet::new();
        let row_indices: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, (_, row))| ui.selected_rows.contains(row) && seen.insert(row.as_str()))
            .map(|(i, _)| i)
            .collect();
        if row_indices.is_empty() {
            return None;
        }
        (row_indices, (0..columns.len()).collect())
    };
    let by_id: BTreeMap<_, _> = data.rows.iter().map(|r| (r.row_id.as_str(), r)).collect();
    Some(
        selected_rows
            .into_iter()
            .filter_map(|r| {
                let row = by_id.get(rows[r].1.as_str())?;
                Some(
                    selected_cols
                        .iter()
                        .map(|&c| {
                            let (id, ty) = &columns[c];
                            let value = data.cell(&row.row_id, id);
                            match ty.as_str() {
                                "checkbox" => TableClipboardCell::Text(match value {
                                    Some(DatabaseCellValue::Bool(value)) => value.to_string(),
                                    _ => String::new(),
                                }),
                                "select" | "multi-select" => {
                                    let options = data
                                        .columns
                                        .iter()
                                        .find(|column| column.id == *id)
                                        .map(|column| column.select_options())
                                        .unwrap_or_default();
                                    let ids = match value {
                                        Some(DatabaseCellValue::MultiSelect(ids)) => ids.clone(),
                                        Some(DatabaseCellValue::Text(id)) => vec![id.clone()],
                                        _ => Vec::new(),
                                    };
                                    let labels = ids
                                        .iter()
                                        .map(|id| {
                                            options
                                                .iter()
                                                .find(|option| option.id == *id)
                                                .map_or_else(String::new, |option| {
                                                    option.value.clone()
                                                })
                                        })
                                        .collect();
                                    TableClipboardCell::Options {
                                        ids,
                                        labels,
                                        source: Some(TableClipboardColumn {
                                            page: page_guid.to_string(),
                                            block: block_id.to_string(),
                                            column: id.clone(),
                                        }),
                                    }
                                }
                                _ => TableClipboardCell::Text(resolve_initial_cell_draft(
                                    data, row, id, ty, offset,
                                )),
                            }
                        })
                        .collect(),
                )
            })
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn paste_table_cells(
    page: &mut PageDocSession,
    state: &DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    titles: &BTreeMap<String, String>,
    offset: &dyn Fn(i64) -> i32,
    input: &[Vec<TableClipboardCell>],
    now_ms: u64,
) -> DocResult<bool> {
    let Some((rows, columns)) = table_grid(state, block_id, data, titles, offset) else {
        return Ok(false);
    };
    let Some((selected_rows, selected_cols)) =
        selected_axes(&state.state_for(block_id), &rows, &columns)
    else {
        return Ok(false);
    };
    let source_width = input.first().map_or(0, Vec::len);
    if source_width == 0 || selected_rows.is_empty() || selected_cols.is_empty() {
        return Ok(false);
    }
    let (target_rows, target_cols) = if selected_rows.len() == 1 && selected_cols.len() == 1 {
        let row = selected_rows[0];
        let col = selected_cols[0];
        (
            (row..rows.len()).take(input.len()).collect(),
            (col..columns.len()).take(source_width).collect(),
        )
    } else {
        (selected_rows, selected_cols)
    };
    let cells = target_rows.iter().enumerate().flat_map(|(i, &r)| {
        let row = &rows[r].1;
        let source = &input[i % input.len()];
        let columns = &columns;
        target_cols.iter().enumerate().map(move |(j, &c)| {
            let (column, ty) = &columns[c];
            let value = Some(source.get(j % source_width).unwrap_or(&EMPTY_CELL));
            (row.as_str(), column.as_str(), ty.as_str(), value)
        })
    });
    write_cells(page, block_id, data, cells, offset, now_ms)
}

pub fn clear_table_cells(
    page: &mut PageDocSession,
    state: &DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    titles: &BTreeMap<String, String>,
    offset: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<bool> {
    let Some((rows, columns)) = table_grid(state, block_id, data, titles, offset) else {
        return Ok(false);
    };
    let Some((selected_rows, selected_cols)) =
        selected_axes(&state.state_for(block_id), &rows, &columns)
    else {
        return Ok(false);
    };
    let cells = selected_rows.iter().flat_map(|&r| {
        let row = &rows[r].1;
        selected_cols.iter().map(|&c| {
            let (column, ty) = &columns[c];
            (row.as_str(), column.as_str(), ty.as_str(), None)
        })
    });
    write_cells(page, block_id, data, cells, offset, now_ms)
}

fn write_cells<'a>(
    page: &mut PageDocSession,
    block_id: &str,
    data: &DatabaseData,
    cells: impl Iterator<Item = (&'a str, &'a str, &'a str, Option<&'a TableClipboardCell>)>,
    offset: &dyn Fn(i64) -> i32,
    now_ms: u64,
) -> DocResult<bool> {
    let mut seen = BTreeSet::new();
    let mut option_ids = None;
    let mut column_options = BTreeMap::new();
    let mut new_options = Vec::new();
    let changes: Vec<_> = cells
        .filter_map(|(row, column, ty, cell)| {
            if !is_editable_column_type(ty) || !seen.insert((row, column)) {
                return None;
            }
            let value = cell.map(TableClipboardCell::plain_text).unwrap_or_default();
            let parsed = if ty == "title" {
                let old = &data
                    .rows
                    .iter()
                    .find(|item| item.row_id == row)?
                    .title
                    .plain;
                if old == value.as_ref() {
                    return None;
                }
                ParsedCellInput::RowTitle(value.to_string())
            } else if value.is_empty() {
                let spec = match ty {
                    "rich-text" if cell.is_some() => {
                        if data.cell(row, column).and_then(DatabaseCellValue::as_str) == Some("") {
                            return None;
                        }
                        DatabaseCellSpec::RichText(String::new())
                    }
                    ty => {
                        let old = data.cell(row, column)?;
                        if matches!(old, DatabaseCellValue::Null) {
                            return None;
                        }
                        if ty == "multi-select" {
                            DatabaseCellSpec::MultiSelect(Vec::new())
                        } else {
                            DatabaseCellSpec::Null
                        }
                    }
                };
                ParsedCellInput::Cell(spec)
            } else {
                let spec = match ty {
                    "checkbox" => DatabaseCellSpec::Bool(value.parse().ok()?),
                    "select" | "multi-select" => {
                        let schema = data.columns.iter().find(|col| col.id == column)?;
                        let options = column_options
                            .entry(column)
                            .or_insert_with(|| schema.select_options());
                        let labels = match cell {
                            Some(TableClipboardCell::Options {
                                ids,
                                labels,
                                source,
                            }) => {
                                let same_column = source.as_ref().is_some_and(|source| {
                                    source.page == page.guid()
                                        && source.block == block_id
                                        && source.column == column
                                });
                                labels
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, label)| !label.is_empty())
                                    .map(|(index, label)| {
                                        let id = ids.get(index).filter(|_| same_column);
                                        (label.as_str(), id.map(String::as_str))
                                    })
                                    .collect()
                            }
                            _ => option_labels_from_text(&value)
                                .map(|label| (label, None))
                                .collect::<Vec<_>>(),
                        };
                        let mut ids = Vec::new();
                        for (label, preferred_id) in labels {
                            let existing = preferred_id
                                .and_then(|id| {
                                    options
                                        .iter()
                                        .find(|opt| opt.id == id && opt.value == label)
                                })
                                .or_else(|| options.iter().find(|opt| opt.value == label));
                            let id = if let Some(option) = existing {
                                option.id.clone()
                            } else {
                                let option = DatabaseSelectOption {
                                    id: option_ids
                                        .get_or_insert_with(|| DatabaseIdAllocator::new(page, data))
                                        .next("opt"),
                                    value: label.to_string(),
                                    color: next_tag_color(options.len()).to_string(),
                                };
                                let id = option.id.clone();
                                options.push(option.clone());
                                new_options.push((column, option));
                                id
                            };
                            if ty == "select" {
                                ids.push(id);
                                break;
                            }
                            if !ids.contains(&id) {
                                ids.push(id);
                            }
                        }
                        if ty == "select" {
                            DatabaseCellSpec::Text(ids.into_iter().next()?)
                        } else if ids.is_empty() {
                            return None;
                        } else {
                            DatabaseCellSpec::MultiSelect(ids)
                        }
                    }
                    _ => match parse_cell_draft(ty, &value, offset).ok()? {
                        ParsedCellInput::Cell(spec) => spec,
                        ParsedCellInput::RowTitle(_) => return None,
                    },
                };
                ParsedCellInput::Cell(spec)
            };
            Some((row, column, parsed))
        })
        .collect();
    if changes.is_empty() {
        return Ok(false);
    }
    page.structural_edit(now_ms, move |page| {
        for (column, option) in new_options {
            page.upsert_database_select_option(
                block_id,
                column,
                &option.id,
                &option.value,
                &option.color,
                now_ms,
            )?;
        }
        for (row, column, value) in changes {
            match value {
                ParsedCellInput::RowTitle(title) => {
                    page.set_database_row_title(block_id, row, &title, now_ms)?;
                }
                ParsedCellInput::Cell(spec) => {
                    page.set_database_cell_value(block_id, row, column, spec, now_ms)?;
                }
            }
        }
        Ok(())
    })
    .map(|commit| commit.is_some())
}

/// BlockSuite `fromString` for select columns: split at every comma, trim, drop empties.
fn option_labels_from_text(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(',')
        .map(str::trim)
        .filter(|label| !label.is_empty())
}

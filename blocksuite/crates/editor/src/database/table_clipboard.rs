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
                                "checkbox" => {
                                    TableClipboardCell::Text(
                                        if value
                                            .and_then(DatabaseCellValue::as_bool)
                                            .unwrap_or(false)
                                        {
                                            "True"
                                        } else {
                                            "False"
                                        }
                                        .to_owned(),
                                    )
                                }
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
                    "checkbox" if cell.is_some() => {
                        let current = data
                            .cell(row, column)
                            .and_then(DatabaseCellValue::as_bool)
                            .unwrap_or(false);
                        if !current {
                            return None;
                        }
                        DatabaseCellSpec::Bool(false)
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
                    "checkbox" => {
                        let parsed = parse_checkbox_clipboard_text(&value);
                        let current = data
                            .cell(row, column)
                            .and_then(DatabaseCellValue::as_bool)
                            .unwrap_or(false);
                        if current == parsed {
                            return None;
                        }
                        DatabaseCellSpec::Bool(parsed)
                    }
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

/// BlockSuite `fromString` for checkbox columns (`checkbox/define.ts:7-43`):
/// trim + ASCII lowercase against `FALSE_VALUES`; everything else parses as `true`.
fn parse_checkbox_clipboard_text(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "false"
            | "no"
            | "0"
            | "undefined"
            | "null"
            | "否"
            | "不"
            | "错"
            | "错误"
            | "取消"
            | "关闭"
    )
}

/// BlockSuite `fromString` for select columns: split at every comma, trim, drop empties.
fn option_labels_from_text(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(',')
        .map(str::trim)
        .filter(|label| !label.is_empty())
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::{BlockContent, DatabaseCellValue, DatabaseData},
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
        session::PageDocSession,
    };

    use super::*;

    fn checkbox_page() -> (PageDocSession, String, String, String, String) {
        let mut page = PageDocSession::new("cb-clip", 7).unwrap();
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "Checkbox Clipboard".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 2)
            .unwrap();
        let note_id = "n1".to_owned();
        let db_id = "db-1".to_owned();
        let row_a = "row-a".to_owned();
        let row_b = "row-b".to_owned();
        let row_c = "row-c".to_owned();
        let mut cells = BTreeMap::new();
        cells.insert(
            row_a.clone(),
            BTreeMap::from([("col-done".into(), DatabaseCellSpec::Bool(true))]),
        );
        cells.insert(
            row_b.clone(),
            BTreeMap::from([("col-done".into(), DatabaseCellSpec::Bool(false))]),
        );
        page.add_block(
            &db_id,
            BlockSpec::Database(DatabaseSpec {
                title: "Tasks".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: serde_json::json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-done".into(),
                        column_type: "checkbox".into(),
                        name: "Done".into(),
                        data: serde_json::json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "view-1".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: serde_json::json!({ "columns": [] }),
                }],
                cells,
            }),
            Some(&note_id),
            None,
            10,
        )
        .unwrap();
        page.add_block(
            &row_a,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "A".into(),
            },
            Some(&db_id),
            None,
            11,
        )
        .unwrap();
        page.add_block(
            &row_b,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "B".into(),
            },
            Some(&db_id),
            None,
            12,
        )
        .unwrap();
        page.add_block(
            &row_c,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "C".into(),
            },
            Some(&db_id),
            None,
            13,
        )
        .unwrap();
        (page, db_id, row_a, row_b, row_c)
    }

    fn db_data<'a>(
        snap: &'a blocksuite_playground_doc::read::PageSnapshot,
        db_id: &str,
    ) -> &'a DatabaseData {
        match &snap.block(db_id).unwrap().content {
            BlockContent::Database(db) => db,
            _ => panic!("expected database"),
        }
    }

    #[test]
    fn checkbox_clipboard_exports_titlecase_and_parses_js_false_values() {
        let (mut page, db_id, row_a, row_b, row_c) = checkbox_page();
        let titles = BTreeMap::new();
        let utc = |_: i64| 0;
        let mut flow = DatabaseFlowState::default();
        flow.ui_states
            .entry(db_id.clone())
            .or_default()
            .focused_cell = Some((row_a.clone(), "col-done".into()));
        let snap = page.read_page_snapshot().unwrap();
        let copied_true = copy_table_cells(
            page.guid(),
            &flow,
            &db_id,
            db_data(&snap, &db_id),
            &titles,
            &utc,
        )
        .expect("copied true row");
        assert_eq!(copied_true.len(), 1);
        assert_eq!(copied_true[0].len(), 1);
        assert_eq!(copied_true[0][0].plain_text(), "True");

        flow.ui_states
            .entry(db_id.clone())
            .or_default()
            .focused_cell = Some((row_b.clone(), "col-done".into()));
        let copied_false = copy_table_cells(
            page.guid(),
            &flow,
            &db_id,
            db_data(&snap, &db_id),
            &titles,
            &utc,
        )
        .expect("copied false row");
        assert_eq!(copied_false.len(), 1);
        assert_eq!(copied_false[0].len(), 1);
        assert_eq!(copied_false[0][0].plain_text(), "False");

        // Untouched sparse checkbox cell exports "False" and skips redundant CRDT writes.
        flow.ui_states
            .entry(db_id.clone())
            .or_default()
            .focused_cell = Some((row_c.clone(), "col-done".into()));
        let copied_sparse = copy_table_cells(
            page.guid(),
            &flow,
            &db_id,
            db_data(&snap, &db_id),
            &titles,
            &utc,
        )
        .expect("copied sparse row");
        assert_eq!(copied_sparse.len(), 1);
        assert_eq!(copied_sparse[0].len(), 1);
        assert_eq!(copied_sparse[0][0].plain_text(), "False");
        for noop_val in ["False", ""] {
            let snap_before = page.read_page_snapshot().unwrap();
            assert!(
                !paste_table_cells(
                    &mut page,
                    &flow,
                    &db_id,
                    db_data(&snap_before, &db_id),
                    &titles,
                    &utc,
                    &[vec![TableClipboardCell::Text(noop_val.into())]],
                    15,
                )
                .unwrap(),
                "pasting {noop_val:?} onto untouched sparse checkbox cell should be a no-op"
            );
            let snap_after = page.read_page_snapshot().unwrap();
            assert_eq!(db_data(&snap_after, &db_id).cell(&row_c, "col-done"), None);
        }
        let snap_before_clear = page.read_page_snapshot().unwrap();
        assert!(
            !clear_table_cells(
                &mut page,
                &flow,
                &db_id,
                db_data(&snap_before_clear, &db_id),
                &titles,
                &utc,
                16,
            )
            .unwrap(),
            "clearing untouched sparse checkbox cell should be a no-op"
        );
        let snap_after_clear = page.read_page_snapshot().unwrap();
        assert_eq!(
            db_data(&snap_after_clear, &db_id).cell(&row_c, "col-done"),
            None
        );

        flow.ui_states
            .entry(db_id.clone())
            .or_default()
            .focused_cell = Some((row_a.clone(), "col-done".into()));

        for false_val in [
            "",
            "   ",
            "false",
            "FALSE",
            " no ",
            "0",
            "undefined",
            "null",
            "否",
            "不",
            "错",
            "错误",
            "取消",
            "关闭",
        ] {
            page.set_database_cell_value(
                &db_id,
                &row_a,
                "col-done",
                DatabaseCellSpec::Bool(true),
                20,
            )
            .unwrap();
            let snap = page.read_page_snapshot().unwrap();
            assert!(
                paste_table_cells(
                    &mut page,
                    &flow,
                    &db_id,
                    db_data(&snap, &db_id),
                    &titles,
                    &utc,
                    &[vec![TableClipboardCell::Text(false_val.into())]],
                    21,
                )
                .unwrap(),
                "pasting {false_val:?} should change true -> false"
            );
            let after = page.read_page_snapshot().unwrap();
            assert_eq!(
                db_data(&after, &db_id).cell(&row_a, "col-done"),
                Some(&DatabaseCellValue::Bool(false)),
                "expected false for {false_val:?}"
            );
        }

        for true_val in ["True", "TRUE", "yes", "1", "是", "checked"] {
            page.set_database_cell_value(
                &db_id,
                &row_a,
                "col-done",
                DatabaseCellSpec::Bool(false),
                30,
            )
            .unwrap();
            let snap = page.read_page_snapshot().unwrap();
            assert!(
                paste_table_cells(
                    &mut page,
                    &flow,
                    &db_id,
                    db_data(&snap, &db_id),
                    &titles,
                    &utc,
                    &[vec![TableClipboardCell::Text(true_val.into())]],
                    31,
                )
                .unwrap(),
                "pasting {true_val:?} should change false -> true"
            );
            let after = page.read_page_snapshot().unwrap();
            assert_eq!(
                db_data(&after, &db_id).cell(&row_a, "col-done"),
                Some(&DatabaseCellValue::Bool(true)),
                "expected true for {true_val:?}"
            );
        }
    }
}

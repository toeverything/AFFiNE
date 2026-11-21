use std::ops::RangeInclusive;

use blocksuite_editor::clipboard::{read_table_area, write_table_area};
use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, TableData},
};
use ui::{Context, Window};
use y_octo::{TextDeltaOp, TextInsert};

use super::InlineTableCell;
use crate::PlaygroundView;

pub(super) type AreaBounds = (RangeInclusive<usize>, RangeInclusive<usize>);

impl PlaygroundView {
    pub(crate) fn has_table_area(&self) -> bool {
        self.table_cell
            .as_ref()
            .is_some_and(|cell| cell.area.is_some())
    }

    pub(super) fn focused_table(&self, cell: &InlineTableCell) -> Option<&TableData> {
        match &self.snapshot.as_ref()?.block(&cell.block_id)?.content {
            BlockContent::Table(table) => Some(table),
            _ => None,
        }
    }

    pub(super) fn table_area_bounds(&self, cell: &InlineTableCell) -> Option<AreaBounds> {
        let table = self.focused_table(cell)?;
        cell.area?.bounds(table.rows.len(), table.columns.len())
    }

    pub(super) fn select_table_area(
        &mut self,
        row: &str,
        column: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(cell) = self.table_cell.as_ref() else {
            return false;
        };
        let Some(table) = self.focused_table(cell) else {
            return false;
        };
        let point = |r: &str, c: &str| {
            Some((
                table.rows.iter().position(|entry| entry.row_id == r)?,
                table
                    .columns
                    .iter()
                    .position(|entry| entry.column_id == c)?,
            ))
        };
        let Some(focus) = point(row, column) else {
            return false;
        };
        let Some(anchor) = cell
            .area
            .map(|area| area.anchor)
            .or_else(|| point(&cell.row_id, &cell.column_id))
        else {
            return false;
        };
        if cell.area.is_none() && cell.input.composing() {
            let _ = self.table_cell_edit(window, cx, |cell| cell.input.unmark());
        }
        self.update_table_area(anchor, focus, window, cx);
        true
    }

    fn update_table_area(
        &mut self,
        anchor: (usize, usize),
        focus: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cell) = self.table_cell.as_mut() {
            if cell
                .area
                .is_some_and(|area| area.anchor == anchor && area.focus == focus)
            {
                return;
            }
            cell.select_area(anchor, focus);
        }
        self.editor.linked_doc_trigger = None;
        self.overlays.close_linked_doc(self.now_ms(cx));
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }

    pub(super) fn extend_table_area_with_arrow(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(cell) = self.table_cell.as_ref() else {
            return false;
        };
        let Some(table) = self.focused_table(cell) else {
            return false;
        };
        let (anchor, focus) = if let Some(area) = cell.area {
            (area.anchor, area.focus)
        } else {
            let Some((_, _, _, row, column)) = self.focused_table_grid() else {
                return false;
            };
            if !self.table_text_at_arrow_edge(cell, key, window.layout_direction()) {
                return false;
            }
            ((row, column), (row, column))
        };
        let (row, column) = focus;
        let focus = match key {
            "up" => (row.saturating_sub(1), column),
            "down" => (row + 1, column),
            "left" if window.layout_direction() == ui::Direction::Rtl => (row, column + 1),
            "right" if window.layout_direction() == ui::Direction::Rtl => {
                (row, column.saturating_sub(1))
            }
            "left" => (row, column.saturating_sub(1)),
            "right" => (row, column + 1),
            _ => return false,
        };
        let focus = (
            focus.0.min(table.rows.len().saturating_sub(1)),
            focus.1.min(table.columns.len().saturating_sub(1)),
        );
        if cell.area.is_none() && anchor == focus {
            return false;
        }
        self.update_table_area(anchor, focus, window, cx);
        true
    }

    fn table_text_at_arrow_edge(
        &self,
        cell: &InlineTableCell,
        key: &str,
        direction: ui::Direction,
    ) -> bool {
        let focus = cell.input.focus();
        match key {
            "left" | "right" => {
                let toward_start = (key == "left") != (direction == ui::Direction::Rtl);
                let edge = if toward_start {
                    0
                } else {
                    cell.input.text.encode_utf16().count()
                };
                focus == edge
            }
            "up" | "down" => {
                let layout = self
                    .active_note_table_target()
                    .map(|(layout, _)| layout)
                    .or_else(|| self.flow_layout());
                layout
                    .as_deref()
                    .and_then(|layout| {
                        Self::find_table_cell_hit(
                            layout,
                            &cell.block_id,
                            &cell.row_id,
                            &cell.column_id,
                        )
                    })
                    .is_some_and(|(_, _, hit)| {
                        let (_, line) = hit.text.caret(focus);
                        if key == "up" {
                            line == 0
                        } else {
                            (line + 1) as f32 * hit.text.line_height() >= hit.text.height() - 0.5
                        }
                    })
            }
            _ => false,
        }
    }

    pub(crate) fn table_area_cells(&self) -> Option<Vec<Vec<String>>> {
        let cell = self.table_cell.as_ref()?;
        let (rows, columns) = self.table_area_bounds(cell)?;
        let table = self.focused_table(cell)?;
        Some(
            rows.map(|row| {
                columns
                    .clone()
                    .map(|column| {
                        let key = (
                            table.rows[row].row_id.clone(),
                            table.columns[column].column_id.clone(),
                        );
                        table
                            .cells
                            .get(&key)
                            .map(|cell| cell.text.plain.clone())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect(),
        )
    }

    pub(super) fn copy_table_area(&self, cx: &mut Context<Self>) -> bool {
        let Some(cells) = self.table_area_cells() else {
            return false;
        };
        write_table_area(&cells, cx);
        true
    }

    pub(super) fn clear_table_area(&mut self, cx: &mut Context<Self>) -> DocResult {
        self.replace_table_area(&[vec![String::new()]], cx)
    }

    pub(crate) fn paste_table_cell_item(
        &mut self,
        item: &ui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.table_is_readonly() {
            return;
        }
        if self.has_table_area() {
            if let Some(matrix) = read_table_area(item)
                && let Err(error) = self.replace_table_area(&matrix, cx)
            {
                eprintln!("table paste: {error}");
            }
        } else if let Some(text) = item.text() {
            let _ = self.table_cell_edit(window, cx, |cell| cell.input.replace(None, &text));
        }
    }

    fn replace_table_area(&mut self, matrix: &[Vec<String>], cx: &mut Context<Self>) -> DocResult {
        if self.table_is_readonly() {
            return Ok(());
        }
        let Some(cell) = self.table_cell.as_ref() else {
            return Ok(());
        };
        let Some((rows, columns)) = self.table_area_bounds(cell) else {
            return Ok(());
        };
        let block_id = cell.block_id.clone();
        let table = self
            .page()
            .and_then(|page| page.read_table_block(&block_id).ok().flatten())
            .ok_or_else(|| DocError::InvalidState("Cannot read the table".into()))?;
        let now = self.now_ms(cx) as u64;
        let commit = self.page_mut()?.structural_edit(now, |page| {
            for (row_index, row) in rows.enumerate() {
                let source_row = &matrix[row_index % matrix.len()];
                let r = &table.rows[row].row_id;
                for (column_index, column) in columns.clone().enumerate() {
                    let c = &table.columns[column].column_id;
                    let source = source_row
                        .get(column_index % matrix[0].len())
                        .map_or("", String::as_str);
                    let old = table
                        .cells
                        .get(&(r.clone(), c.clone()))
                        .map(|cell| &cell.text);
                    let len = old.map_or(0, |text| {
                        text.delta
                            .iter()
                            .map(|op| match op {
                                TextDeltaOp::Insert {
                                    insert: TextInsert::Text(text),
                                    ..
                                } => text.encode_utf16().count() as u64,
                                TextDeltaOp::Insert {
                                    insert: TextInsert::Embed(values),
                                    ..
                                } => values.len() as u64,
                                _ => 0,
                            })
                            .sum()
                    });
                    if len == 0 && source.is_empty() {
                        continue;
                    }
                    let mut delta = Vec::with_capacity(2);
                    if len != 0 {
                        delta.push(TextDeltaOp::Delete { delete: len });
                    }
                    if !source.is_empty() {
                        delta.push(TextDeltaOp::Insert {
                            insert: TextInsert::Text(source.to_owned()),
                            format: None,
                        });
                    }
                    page.apply_table_cell_text_delta(&block_id, r, c, &delta, now)?;
                }
            }
            Ok(())
        })?;
        if let Some(commit) = commit {
            self.did_table_cell_commit(&block_id, commit);
            self.sync_table_cell_from_snapshot();
            cx.notify();
        }
        Ok(())
    }
}

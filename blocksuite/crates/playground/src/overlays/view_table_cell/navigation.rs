//! Caret navigation for the focused `affine:table` cell: vertical line steps, cross-cell focus,
//! and leaving the table for the adjacent block.

use blocksuite_editor::inline_input::utf16_len;
use blocksuite_playground_doc::read::BlockContent;
use ui::{Context, KeyDownEvent, Window};

use super::InlineTargetEnd;

use crate::PlaygroundView;

impl PlaygroundView {
    /// Handle keyboard events while a table cell is focused in place. Returns `true` if consumed.
    pub(crate) fn table_cell_key_down(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(composing) = self.table_cell.as_ref().map(|c| c.input.composing()) else {
            return false;
        };
        let key = e.keystroke.key.as_str();
        if key == "escape" && self.cancel_table_axis_drag(cx) {
            return true;
        }
        let m = e.keystroke.modifiers;
        let cmd = m.secondary(cx);
        if composing || (e.prefer_character_input && !matches!(key, "escape" | "tab")) {
            if key == "escape" {
                let _ = self.table_cell_input(window, cx, |cell| {
                    cell.input.cancel_preedit();
                    cell.clear_preedit_anchors();
                });
                return true;
            }
            return false;
        }
        if self.table_cell_rich_key(e, window, cx).is_some() {
            return true;
        }
        if m.shift
            && !cmd
            && !m.alt
            && matches!(key, "left" | "right" | "up" | "down")
            && self.extend_table_area_with_arrow(key, window, cx)
        {
            return true;
        }
        let area = self.has_table_area();
        let readonly = self.table_is_readonly();
        if readonly
            && (matches!(key, "enter" | "backspace" | "delete")
                || (cmd && matches!(key, "x" | "v" | "z" | "y")))
        {
            return true;
        }
        if area {
            match key {
                "c" | "x" if cmd => {
                    if self.copy_table_area(cx)
                        && key == "x"
                        && let Err(error) = self.clear_table_area(cx)
                    {
                        eprintln!("table cut: {error}");
                    }
                    return true;
                }
                "backspace" | "delete" if !cmd => {
                    if let Err(error) = self.clear_table_area(cx) {
                        eprintln!("table clear: {error}");
                    }
                    return true;
                }
                "left" | "right" | "up" | "down" if !cmd => {
                    if let Some(cell) = self.table_cell.as_mut() {
                        cell.area = None;
                    }
                    window.notify_text_selection_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "escape" => {}
                "tab" => return false,
                "v" | "z" | "y" if cmd => {}
                _ => return true,
            }
        }
        match key {
            "escape" => {
                if let Some(cell) = self.table_cell.as_mut() {
                    if cell.col_resize_drag.take().is_some() {
                        cx.notify();
                        return true;
                    }
                    if cell.axis_menu.take().is_some() {
                        cx.notify();
                        return true;
                    }
                }
                let table_block_id = if area {
                    None
                } else {
                    self.table_cell.as_ref().map(|c| c.block_id.clone())
                };
                self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
                if let Some(id) = table_block_id {
                    self.set_block_selection(vec![id], false, window, cx);
                }
                true
            }
            "tab" if m.control || m.platform || m.alt || m.function => false,
            "tab" => {
                self.focus_table_cell_in_row_order(!m.shift, window, cx);
                true
            }
            "enter" => {
                let _ = self.table_cell_edit(window, cx, |c| c.input.replace(None, "\n"));
                true
            }
            "left" if !cmd && !m.shift => {
                let at_start = self
                    .table_cell
                    .as_ref()
                    .is_some_and(|c| c.input.selection == (0..0));
                if at_start && let Some((bid, rows, cols, r, c)) = self.focused_table_grid() {
                    if c > 0 {
                        self.focus_table_cell_at_edge(
                            bid,
                            rows[r].clone(),
                            cols[c - 1].clone(),
                            true,
                            window,
                            cx,
                        );
                    } else if r > 0 {
                        self.focus_table_cell_at_edge(
                            bid,
                            rows[r - 1].clone(),
                            cols[cols.len() - 1].clone(),
                            true,
                            window,
                            cx,
                        );
                    } else {
                        self.exit_table_to_adjacent_block(&bid, false, false, window, cx);
                    }
                    return true;
                }
                if let Some(cell) = self.table_cell.as_mut() {
                    cell.goal_x = None;
                }
                if let Some(Some(splice)) = self
                    .table_cell
                    .as_mut()
                    .and_then(|c| c.input.key_with_modifiers(key, &m, false))
                {
                    let _ = self.table_cell_edit(window, cx, |_| Some(splice));
                } else {
                    self.reveal_table_cell();
                    self.table_cell_update_anchors();
                    self.reset_caret_blink(cx);
                    window.notify_text_selection_changed(&self.editor_focus);
                    cx.notify();
                }
                true
            }
            "right" if !cmd && !m.shift => {
                let at_end = self.table_cell.as_ref().is_some_and(|c| {
                    let len = utf16_len(&c.input.text);
                    c.input.selection == (len..len)
                });
                if at_end && let Some((bid, rows, cols, r, c)) = self.focused_table_grid() {
                    if c + 1 < cols.len() {
                        self.focus_table_cell_at_edge(
                            bid,
                            rows[r].clone(),
                            cols[c + 1].clone(),
                            false,
                            window,
                            cx,
                        );
                    } else if r + 1 < rows.len() {
                        self.focus_table_cell_at_edge(
                            bid,
                            rows[r + 1].clone(),
                            cols[0].clone(),
                            false,
                            window,
                            cx,
                        );
                    } else {
                        self.exit_table_to_adjacent_block(&bid, true, false, window, cx);
                    }
                    return true;
                }
                if let Some(cell) = self.table_cell.as_mut() {
                    cell.goal_x = None;
                }
                if let Some(Some(splice)) = self
                    .table_cell
                    .as_mut()
                    .and_then(|c| c.input.key_with_modifiers(key, &m, false))
                {
                    let _ = self.table_cell_edit(window, cx, |_| Some(splice));
                } else {
                    self.reveal_table_cell();
                    self.table_cell_update_anchors();
                    self.reset_caret_blink(cx);
                    window.notify_text_selection_changed(&self.editor_focus);
                    cx.notify();
                }
                true
            }
            "up" | "down" if !cmd => {
                let down = key == "down";
                match self.move_table_cell_vertical(down, m.shift) {
                    Some(true) => {
                        self.table_cell_update_anchors();
                        self.reset_caret_blink(cx);
                        window.notify_text_input_changed(&self.editor_focus);
                        window.notify_text_selection_changed(&self.editor_focus);
                        cx.notify();
                    }
                    None if !m.shift => {
                        let goal_x = self.table_cell.as_ref().and_then(|c| c.goal_x);
                        if let Some((bid, rows, cols, r, c)) = self.focused_table_grid() {
                            if down && r + 1 < rows.len() {
                                self.focus_table_cell_at_x(
                                    bid,
                                    rows[r + 1].clone(),
                                    cols[c].clone(),
                                    goal_x,
                                    true,
                                    window,
                                    cx,
                                );
                            } else if !down && r > 0 {
                                self.focus_table_cell_at_x(
                                    bid,
                                    rows[r - 1].clone(),
                                    cols[c].clone(),
                                    goal_x,
                                    false,
                                    window,
                                    cx,
                                );
                            } else if !self
                                .exit_table_to_adjacent_block(&bid, down, true, window, cx)
                            {
                                // Last/first block in document — keep cell focus and move to edge.
                                if let Some(cell) = self.table_cell.as_mut() {
                                    let pos = if down { utf16_len(&cell.input.text) } else { 0 };
                                    cell.input.select(pos..pos);
                                }
                                self.table_cell_update_anchors();
                                self.reset_caret_blink(cx);
                                window.notify_text_selection_changed(&self.editor_focus);
                                cx.notify();
                            }
                        }
                    }
                    _ => {}
                }
                true
            }
            "z" if cmd => {
                let _ = self.history(m.shift, window, cx);
                true
            }
            "y" if cmd => {
                let _ = self.history(true, window, cx);
                true
            }
            "c" | "x" if cmd => {
                let selected = self
                    .table_cell
                    .as_ref()
                    .map(|c| c.input.selected_text().to_string())
                    .unwrap_or_default();
                if !selected.is_empty() {
                    cx.write_to_clipboard(ui::ClipboardItem::new_string(selected));
                    if key == "x" {
                        let _ = self.table_cell_edit(window, cx, |c| c.input.replace(None, ""));
                    }
                }
                true
            }
            "v" if cmd => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste_table_cell_item(&item, window, cx);
                    true
                } else {
                    false
                }
            }
            _ => {
                let outcome = self
                    .table_cell
                    .as_mut()
                    .and_then(|c| c.input.key_with_modifiers(key, &m, cmd));
                match outcome {
                    Some(Some(splice)) => {
                        let _ = self.table_cell_edit(window, cx, |_| Some(splice));
                        true
                    }
                    Some(None) => {
                        self.reveal_table_cell();
                        self.table_cell_update_anchors();
                        self.reset_caret_blink(cx);
                        window.notify_text_input_changed(&self.editor_focus);
                        window.notify_text_selection_changed(&self.editor_focus);
                        cx.notify();
                        true
                    }
                    None => false,
                }
            }
        }
    }

    /// Move the table cell caret one visual line up or down using `TableCellHit` geometry.
    /// Returns `Some(moved_within_cell)` or `None` when at the top/bottom visual edge (unshifted),
    /// always latching `cell.goal_x` so cross-row navigation preserves horizontal column position.
    pub(super) fn move_table_cell_vertical(&mut self, down: bool, shift: bool) -> Option<bool> {
        let (block_id, row_id, column_id, focus, display, saved_goal) =
            self.table_cell.as_ref().map(|c| {
                (
                    c.block_id.clone(),
                    c.row_id.clone(),
                    c.column_id.clone(),
                    c.input.focus(),
                    c.input.display_text(),
                    c.goal_x,
                )
            })?;
        let end = utf16_len(&display);
        let mut latched_x = saved_goal;
        let at_edge = self.flow_layout().and_then(|layout| {
            let (_, _, hit) = Self::find_table_cell_hit(&layout, &block_id, &row_id, &column_id)?;
            let lh = hit.text.line_height();
            let (cx_local, line) = hit.text.caret(focus);
            let gx = saved_goal.unwrap_or(cx_local);
            latched_x = Some(gx);
            let lines = (hit.text.height() / lh.max(1.0)).round().max(1.0) as usize;
            if down && line + 1 >= lines {
                return Some(Err(end));
            }
            if !down && line == 0 {
                return Some(Err(0));
            }
            let target = if down { line + 1 } else { line - 1 };
            let y = hit.text_origin.1 + target as f32 * lh + lh * 0.5;
            Some(Ok(hit
                .hit_text(hit.text_origin.0 + gx, y, &display)
                .utf16_offset as usize))
        });
        if let Some(cell) = self.table_cell.as_mut() {
            cell.goal_x = latched_x;
        }
        let to = match at_edge {
            Some(Ok(pos)) => pos,
            Some(Err(_)) if !shift => return None,
            Some(Err(edge)) => edge,
            None if !shift => return None,
            None => {
                if down {
                    end
                } else {
                    0
                }
            }
        };
        if let Some(cell) = self.table_cell.as_mut() {
            cell.input.move_caret(to, shift);
            cell.clear_preedit_anchors();
            Some(true)
        } else {
            Some(false)
        }
    }

    pub(super) fn focused_table_grid(
        &self,
    ) -> Option<(String, Vec<String>, Vec<String>, usize, usize)> {
        let cell = self.table_cell.as_ref()?;
        let snap = self.snapshot.as_ref()?;
        let BlockContent::Table(table) = &snap.block(&cell.block_id)?.content else {
            return None;
        };
        let rows: Vec<String> = table.rows.iter().map(|r| r.row_id.clone()).collect();
        let cols: Vec<String> = table.columns.iter().map(|c| c.column_id.clone()).collect();
        let r_idx = rows.iter().position(|r| r == &cell.row_id)?;
        let c_idx = cols.iter().position(|c| c == &cell.column_id)?;
        Some((cell.block_id.clone(), rows, cols, r_idx, c_idx))
    }

    /// Move the focus to the next (`forward`) or previous cell in row-major order, with the
    /// caret at the end of its text. The last cell (for `forward`) and the first cell keep
    /// the focus. This changes focus only and writes nothing.
    fn focus_table_cell_in_row_order(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((block_id, rows, cols, r, c)) = self.focused_table_grid() else {
            return;
        };
        let index = r * cols.len() + c;
        let target = if forward {
            Some(index + 1).filter(|next| *next < rows.len() * cols.len())
        } else {
            index.checked_sub(1)
        };
        if let Some(target) = target {
            let (row, col) = (target / cols.len(), target % cols.len());
            self.focus_table_cell_at_edge(
                block_id,
                rows[row].clone(),
                cols[col].clone(),
                true,
                window,
                cx,
            );
        }
    }

    pub(super) fn focus_table_cell_at_edge(
        &mut self,
        block_id: String,
        row_id: String,
        column_id: String,
        at_end: bool,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) {
        self.focus_table_cell(block_id, row_id, column_id, None, window, cx);
        if let Some(cell) = self.table_cell.as_mut() {
            let pos = if at_end {
                blocksuite_editor::inline_input::utf16_len(&cell.input.text)
            } else {
                0
            };
            cell.input.select(pos..pos);
        }
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }

    pub(super) fn focus_table_cell_at_x(
        &mut self,
        block_id: String,
        row_id: String,
        column_id: String,
        goal_x: Option<f32>,
        from_top: bool,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) {
        self.focus_table_cell(
            block_id.clone(),
            row_id.clone(),
            column_id.clone(),
            None,
            window,
            cx,
        );
        let target_pos = goal_x.and_then(|gx| {
            let layout = self.flow_layout()?;
            let (_, _, hit) = Self::find_table_cell_hit(&layout, &block_id, &row_id, &column_id)?;
            let display = self.table_cell.as_ref()?.input.display_text();
            let lh = hit.text.line_height();
            let lines = (hit.text.height() / lh.max(1.0)).round().max(1.0) as usize;
            let line = if from_top { 0 } else { lines.saturating_sub(1) };
            let y = hit.text_origin.1 + line as f32 * lh + lh * 0.5;
            Some(
                hit.hit_text(hit.text_origin.0 + gx, y, &display)
                    .utf16_offset as usize,
            )
        });
        if let Some(cell) = self.table_cell.as_mut() {
            let pos = target_pos.unwrap_or_else(|| {
                if from_top {
                    0
                } else {
                    blocksuite_editor::inline_input::utf16_len(&cell.input.text)
                }
            });
            cell.input.select(pos..pos);
            cell.goal_x = goal_x;
        }
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }

    pub(super) fn exit_table_to_adjacent_block(
        &mut self,
        table_block_id: &str,
        forward: bool,
        allow_non_editable: bool,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        let Some(layout) = self.flow_layout() else {
            return false;
        };
        let Some(idx) = layout
            .blocks
            .iter()
            .position(|b| b.block_id == table_block_id)
        else {
            return false;
        };
        let target = if forward {
            if allow_non_editable {
                layout.blocks.get(idx + 1)
            } else {
                layout.blocks[idx + 1..].iter().find(|b| b.editable())
            }
        } else if allow_non_editable {
            idx.checked_sub(1).and_then(|i| layout.blocks.get(i))
        } else {
            layout.blocks[..idx].iter().rev().find(|b| b.editable())
        };
        let Some(target) = target else {
            return false;
        };
        let target_id = target.block_id.clone();
        let target_editable = target.editable();
        let target_len = target.body.plain.encode_utf16().count() as u64;
        self.finish_inline_targets(
            super::InlineTargetEnd::CommitPreedit,
            Some(window),
            Some(cx),
        );
        if target_editable {
            let offset = if forward { 0 } else { target_len };
            self.change_selection(
                crate::editor_session::DocumentSelection::caret(
                    crate::editor_session::DocPoint::new(target_id, offset),
                ),
                window,
                cx,
            );
        } else {
            self.set_block_selection(vec![target_id], false, window, cx);
        }
        true
    }
}

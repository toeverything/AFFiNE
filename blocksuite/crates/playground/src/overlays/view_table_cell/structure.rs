//! Row and column structure edits on the focused `affine:table` cell (insert, delete, resize,
//! move, clear, and background), each one atomic undo step.

use ui::Window;

use crate::PlaygroundView;

impl PlaygroundView {
    pub(super) fn open_table_axis_menu_for(
        &mut self,
        block_id: String,
        row_id: String,
        column_id: String,
        kind: blocksuite_editor::overlays::TableAxisMenu,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) {
        let same_cell = self.table_cell.as_ref().is_some_and(|c| {
            c.block_id == block_id && c.row_id == row_id && c.column_id == column_id
        });
        if !same_cell {
            self.focus_table_cell(block_id, row_id, column_id, None, window, cx);
        }
        if let Some(cell) = self.table_cell.as_mut() {
            cell.area = None;
            cell.axis_menu_bg_open = false;
            cell.axis_menu = if same_cell && cell.axis_menu == Some(kind) {
                None
            } else {
                Some(kind)
            };
        }
        cx.notify();
    }

    pub(crate) fn is_table_block_readonly(&self, block_id: &str) -> bool {
        self.active_mode_readonly() || self.is_block_locked_in_subtree(block_id)
    }

    pub(crate) fn table_is_readonly(&self) -> bool {
        self.table_cell.as_ref().map_or_else(
            || self.active_mode_readonly(),
            |cell| self.is_table_block_readonly(&cell.block_id),
        )
    }

    fn unwrap_table_op(
        op: &str,
        res: blocksuite_playground_doc::DocResult<
            Option<y_octo::SessionCommit<blocksuite_playground_doc::session::SelectionSnapshot>>,
        >,
    ) -> Option<y_octo::SessionCommit<blocksuite_playground_doc::session::SelectionSnapshot>> {
        match res {
            Ok(commit) => commit,
            Err(err) => {
                eprintln!("table {op}: {err}");
                None
            }
        }
    }

    /// Insert a new row immediately BEFORE the focused table cell's row (1 atomic undo step),
    /// enabling insertion above the first row.
    pub fn table_insert_row_before(
        &mut self,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, _, _, _, _)) = self.focused_table_grid() else {
            return false;
        };
        let before_row = self.table_cell.as_ref().map(|c| c.row_id.clone());
        let new_row_id = self.fresh_table_axis_id(&block_id, "row");
        let now_ms = self.now_ms(cx) as u64;
        let res = self.page_mut().and_then(|page| {
            page.insert_table_row_before(&block_id, before_row.as_deref(), &new_row_id, now_ms)
        });
        let Some(commit) = Self::unwrap_table_op("insert_row_before", res) else {
            return false;
        };
        self.did_table_cell_commit(&block_id, commit);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Insert a new column immediately BEFORE the focused table cell's column (1 atomic undo step),
    /// enabling insertion to the left of the first column.
    pub fn table_insert_column_before(
        &mut self,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, _, _, _, _)) = self.focused_table_grid() else {
            return false;
        };
        let before_col = self.table_cell.as_ref().map(|c| c.column_id.clone());
        let new_col_id = self.fresh_table_axis_id(&block_id, "col");
        let now_ms = self.now_ms(cx) as u64;
        let res = self.page_mut().and_then(|page| {
            page.insert_table_column_before(&block_id, before_col.as_deref(), &new_col_id, now_ms)
        });
        let Some(commit) = Self::unwrap_table_op("insert_column_before", res) else {
            return false;
        };
        self.did_table_cell_commit(&block_id, commit);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Update the explicit width (`>= 60 px`) of `column_id` on `block_id`.
    pub fn table_resize_column(
        &mut self,
        block_id: &str,
        column_id: &str,
        width: f64,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.is_table_block_readonly(block_id) {
            return false;
        }
        let now_ms = self.now_ms(cx) as u64;
        let res = self
            .page_mut()
            .and_then(|page| page.set_table_column_width(block_id, column_id, width, now_ms));
        let Some(commit) = Self::unwrap_table_op("resize_column", res) else {
            return false;
        };
        self.did_table_cell_commit(block_id, commit);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Set or clear background color on the focused row (`is_row == true`) or column.
    pub fn table_set_axis_background(
        &mut self,
        is_row: bool,
        background_color: Option<&str>,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, axis_id)) = self.table_cell.as_ref().map(|c| {
            (
                c.block_id.clone(),
                if is_row {
                    c.row_id.clone()
                } else {
                    c.column_id.clone()
                },
            )
        }) else {
            return false;
        };
        let now_ms = self.now_ms(cx) as u64;
        let res = self.page_mut().and_then(|page| {
            page.set_table_axis_background(&block_id, is_row, &axis_id, background_color, now_ms)
        });
        let Some(commit) = Self::unwrap_table_op("set_axis_background", res) else {
            return false;
        };
        if let Some(cell) = self.table_cell.as_mut() {
            cell.close_axis_menu();
        }
        self.touch_table_axis_scroll.bg_submenu_bounds.set(None);
        self.did_table_cell_commit(&block_id, commit);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Move the focused row (`is_row == true`) or column one slot earlier/later.
    pub fn table_move_axis(
        &mut self,
        is_row: bool,
        earlier: bool,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, axis_id)) = self.table_cell.as_ref().map(|c| {
            (
                c.block_id.clone(),
                if is_row {
                    c.row_id.clone()
                } else {
                    c.column_id.clone()
                },
            )
        }) else {
            return false;
        };
        let now_ms = self.now_ms(cx) as u64;
        let res = self
            .page_mut()
            .and_then(|page| page.move_table_axis(&block_id, is_row, &axis_id, earlier, now_ms));
        let Some(commit) = Self::unwrap_table_op("move_axis", res) else {
            return false;
        };
        if let Some(cell) = self.table_cell.as_mut() {
            cell.close_axis_menu();
        }
        self.touch_table_axis_scroll.bg_submenu_bounds.set(None);
        self.did_table_cell_commit(&block_id, commit);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Clear all cell contents in the focused row (`is_row == true`) or column.
    pub fn table_clear_axis(
        &mut self,
        is_row: bool,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, axis_id)) = self.table_cell.as_ref().map(|c| {
            (
                c.block_id.clone(),
                if is_row {
                    c.row_id.clone()
                } else {
                    c.column_id.clone()
                },
            )
        }) else {
            return false;
        };
        let now_ms = self.now_ms(cx) as u64;
        let res = self
            .page_mut()
            .and_then(|page| page.clear_table_axis(&block_id, is_row, &axis_id, now_ms));
        let Some(commit) = Self::unwrap_table_op("clear_axis", res) else {
            return false;
        };
        if let Some(cell) = self.table_cell.as_mut() {
            cell.close_axis_menu();
            cell.input.text.clear();
            cell.input.select(0..0);
        }
        self.touch_table_axis_scroll.bg_submenu_bounds.set(None);
        self.did_table_cell_commit(&block_id, commit);
        self.table_cell_update_anchors();
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        true
    }

    pub(super) fn duplicate_table_axis(
        &mut self,
        row: bool,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) {
        if self.table_is_readonly() {
            return;
        }
        let Some(cell) = &self.table_cell else { return };
        let block = cell.block_id.clone();
        let source = if row { &cell.row_id } else { &cell.column_id }.clone();
        let target = self.fresh_table_axis_id(&block, if row { "row" } else { "col" });
        let now = self.now_ms(cx) as u64;
        let result = self
            .page_mut()
            .and_then(|p| p.duplicate_table_axis(&block, row, &source, &target, now));
        if let Some(commit) = Self::unwrap_table_op("duplicate axis", result) {
            self.did_table_cell_commit(&block, commit);
            window.notify_text_input_changed(&self.editor_focus);
            cx.notify();
        }
    }

    /// Insert a new row immediately after the focused table cell's row (1 atomic undo step).
    pub fn table_insert_row_after(
        &mut self,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, _, _, _, _)) = self.focused_table_grid() else {
            return false;
        };
        let after_row = self.table_cell.as_ref().map(|c| c.row_id.clone());
        let new_row_id = self.fresh_table_axis_id(&block_id, "row");
        let now_ms = self.now_ms(cx) as u64;
        let res = self.page_mut().and_then(|page| {
            page.insert_table_row(&block_id, after_row.as_deref(), &new_row_id, now_ms)
        });
        let Some(commit) = Self::unwrap_table_op("insert_row_after", res) else {
            return false;
        };
        self.did_table_cell_commit(&block_id, commit);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Delete the focused table cell's row (1 atomic undo step, no-op on single-row table).
    pub fn table_delete_focused_row(
        &mut self,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, rows, cols, r_idx, c_idx)) = self.focused_table_grid() else {
            return false;
        };
        if rows.len() <= 1 {
            return false;
        }
        let target_row = rows[r_idx].clone();
        let next_row = if r_idx + 1 < rows.len() {
            rows[r_idx + 1].clone()
        } else {
            rows[r_idx - 1].clone()
        };
        let keep_col = cols[c_idx].clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.delete_table_row(&block_id, &target_row, now_ms)
                .ok()
                .flatten()
        });
        let Some(commit) = commit else {
            return false;
        };
        self.did_table_cell_commit(&block_id, commit);
        self.focus_table_cell(block_id, next_row, keep_col, None, window, cx);
        true
    }

    /// Insert a new column immediately after the focused table cell's column (1 atomic undo step).
    pub fn table_insert_column_after(
        &mut self,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, _, _, _, _)) = self.focused_table_grid() else {
            return false;
        };
        let after_col = self.table_cell.as_ref().map(|c| c.column_id.clone());
        let new_col_id = self.fresh_table_axis_id(&block_id, "col");
        let now_ms = self.now_ms(cx) as u64;
        let res = self.page_mut().and_then(|page| {
            page.insert_table_column(&block_id, after_col.as_deref(), &new_col_id, now_ms)
        });
        let Some(commit) = Self::unwrap_table_op("insert_column_after", res) else {
            return false;
        };
        self.did_table_cell_commit(&block_id, commit);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Delete the focused table cell's column (1 atomic undo step, no-op on single-column table).
    pub fn table_delete_focused_column(
        &mut self,
        window: &mut Window,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.table_is_readonly() {
            return false;
        }
        let Some((block_id, rows, cols, r_idx, c_idx)) = self.focused_table_grid() else {
            return false;
        };
        if cols.len() <= 1 {
            return false;
        }
        let target_col = cols[c_idx].clone();
        let next_col = if c_idx + 1 < cols.len() {
            cols[c_idx + 1].clone()
        } else {
            cols[c_idx - 1].clone()
        };
        let keep_row = rows[r_idx].clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.delete_table_column(&block_id, &target_col, now_ms)
                .ok()
                .flatten()
        });
        let Some(commit) = commit else {
            return false;
        };
        self.did_table_cell_commit(&block_id, commit);
        self.focus_table_cell(block_id, keep_row, next_col, None, window, cx);
        true
    }
}

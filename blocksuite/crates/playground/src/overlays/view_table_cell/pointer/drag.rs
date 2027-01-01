//! Horizontal/vertical viewport reveal, pointer drag selection, hover add-bar drag, and
//! column-resize drag for `affine:table` cells.

use std::ops::Range;

use ui::{Context, MouseButton, MouseMoveEvent, Window};

use super::{TableAddDragKind as Kind, TableCellDragMode, trim_preview_count};
use crate::{
    PlaygroundView,
    block_flow::{FlowRect, TableCellHit, TableCells},
};

fn table_drag_target(
    cells: &TableCells,
    anchor: FlowRect,
    (x, y): (f32, f32),
    visible_x: Range<f32>,
) -> Option<&TableCellHit> {
    let first = cells.first()?.rect;
    let last = cells.last()?.rect;
    let left = first.x.max(visible_x.start);
    let right = last.right().min(visible_x.end);
    if left >= right {
        return None;
    }
    let x = x.clamp(left, right);
    let y = y.clamp(first.y, last.bottom());
    // A pointer on an internal edge includes the cell on the side away from the anchor.
    let use_right_edge = x == right || (x <= anchor.x && x > left);
    let use_bottom_edge = y == last.bottom() || (y <= anchor.y && y > first.y);
    let spans = |point, start, end, inclusive_end| {
        if inclusive_end {
            start < point && point <= end
        } else {
            start <= point && point < end
        }
    };
    // Only the rows within a pixel of `y` can hold it.
    cells[cells.in_band(y - 1.0, y + 1.0)].iter().find(|cell| {
        let rect = cell.rect;
        spans(x, rect.x.max(left), rect.right().min(right), use_right_edge)
            && spans(y, rect.y, rect.bottom(), use_bottom_edge)
    })
}

impl PlaygroundView {
    /// Mark the active table cell to be revealed vertically on the next frame and immediately
    /// scroll its wide table horizontally so the active cell and caret stay inside the viewport.
    pub(crate) fn reveal_table_cell(&mut self) {
        self.editor.reveal = true;
        self.reveal_table_cell_horizontal();
    }

    /// Scroll a wide table sideways so the focused cell and its caret stay in view.
    pub(crate) fn reveal_table_cell_horizontal(&mut self) {
        let Some(cell) = self.table_cell.as_ref() else {
            return;
        };
        let Some(layout) = self.flow_layout() else {
            return;
        };
        let Some(block) = layout.block(&cell.block_id) else {
            return;
        };
        let Some(code) = block.body.code_scroll else {
            return;
        };
        let Some(hit) = block.body.table_cells.find(&cell.row_id, &cell.column_id) else {
            return;
        };
        let (cx_local, _) = hit.text.caret(cell.input.focus());
        let cell_left = hit.rect.x - code.area.x;
        let cell_right = hit.rect.right() - code.area.x;
        let caret_x = hit.text_origin.0 + cx_local - code.area.x;
        self.overlays
            .reveal_table_cell_x(&cell.block_id, cell_left, cell_right, caret_x, code);
    }

    /// Extend the active table cell's text selection, or update the live preview of an axis pill
    /// drag, a column resize, or a hover add-bar drag (0 CRDT writes until release).
    pub(crate) fn table_cell_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_table_axis_drag(window, cx);
            self.finish_table_add_drag(window, cx);
            self.finish_table_col_resize_drag(window, cx);
            if let Some(cell) = self.table_cell.as_mut() {
                cell.dragging = false;
            }
            return;
        }
        if self
            .table_cell
            .as_ref()
            .is_some_and(|c| c.axis_drag.is_some())
        {
            let position = (f32::from(event.position.x), f32::from(event.position.y));
            self.table_axis_drag_move(position, cx);
            return;
        }
        // Drag distances are measured in flow units: an Active Note divides out the camera.
        let scale = self
            .active_note_table_target()
            .map_or(1.0, |(_, t)| t.scale.max(0.05));
        let page_generation = self.page_generation();
        if let Some(drag) = self.overlays.table_hover.add_drag.as_mut() {
            let cache = &mut self.table_empty_tail_cache;
            if !drag.moved {
                cache.clear();
            }
            let dx = (f32::from(event.position.x) - drag.start_screen.0) / scale;
            let dy = (f32::from(event.position.y) - drag.start_screen.1) / scale;
            drag.moved |= match drag.kind {
                Kind::Row => dy.abs() > 4.0,
                Kind::Column => dx.abs() > 4.0,
                Kind::Both => dx.abs().max(dy.abs()) > 4.0,
            };
            if drag.moved {
                let table = self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(&drag.block_id).map(|n| (s, n)))
                    .and_then(|(s, n)| match &n.content {
                        blocksuite_playground_doc::read::BlockContent::Table(t) => Some((s, t)),
                        _ => None,
                    });
                let mut count = |distance: f32, step: f32, row: bool| {
                    if distance.abs() <= 4.0 {
                        return 0;
                    }
                    if distance > 0.0 {
                        return ((distance / step).floor() as isize).clamp(1, 20);
                    }
                    let Some((snapshot, table)) = table else {
                        return 0;
                    };
                    let limit = cache.get_or_compute(
                        snapshot,
                        page_generation,
                        self.doc_rev,
                        &drag.block_id,
                        row,
                        || table.empty_table_tail(row),
                    );
                    trim_preview_count(table, distance, row, limit)
                };
                (drag.preview_rows, drag.preview_cols) = match drag.kind {
                    Kind::Row => (count(dy, 36.0, true), 0),
                    Kind::Column => (0, count(dx, 80.0, false)),
                    Kind::Both if dx.min(dy) < -4.0 && dx.max(dy) > 4.0 => (0, 0),
                    Kind::Both => (count(dy, 36.0, true), count(dx, 80.0, false)),
                };
            }
            cx.notify();
            return;
        }
        if let Some(cell) = self.table_cell.as_mut()
            && let Some(drag) = cell.col_resize_drag.as_mut()
        {
            let delta = (f32::from(event.position.x) - drag.start_screen_x) / scale;
            let next = (drag.start_width + delta).clamp(60.0, 960.0).round();
            if (drag.preview_width - next).abs() >= 0.5 {
                drag.preview_width = next;
                cx.notify();
            }
            return;
        }
        let Some((block_id, row_id, column_id, drag_mode, text)) =
            self.table_cell.as_ref().filter(|c| c.dragging).map(|c| {
                (
                    c.block_id.clone(),
                    c.row_id.clone(),
                    c.column_id.clone(),
                    c.drag_mode,
                    c.input.text.clone(),
                )
            })
        else {
            return;
        };
        let (layout, transform) = match self.active_note_table_target() {
            Some((layout, t)) => (layout, Some(t)),
            None => match self.flow_layout() {
                Some(layout) => (layout, None),
                None => return,
            },
        };
        let Some((bx, by, hit)) =
            Self::find_table_cell_hit(&layout, &block_id, &row_id, &column_id)
        else {
            return;
        };
        let (local_x, local_y) = self.table_cell_local_point(
            transform,
            &block_id,
            (bx, by),
            f32::from(event.position.x),
            f32::from(event.position.y),
            window,
        );
        if let Some(block) = layout.block(&block_id) {
            let scroll_x = self.overlays.code_scroll_x(&block_id);
            let visible_x = scroll_x..scroll_x + block.body.width;
            if (self.has_table_area()
                || !hit.rect.contains(local_x, local_y)
                || !visible_x.contains(&local_x))
                && let Some(target) = table_drag_target(
                    &block.body.table_cells,
                    hit.rect,
                    (local_x, local_y),
                    visible_x,
                )
                && self.select_table_area(&target.row_id, &target.column_id, window, cx)
            {
                return;
            }
        }
        if self.has_table_area() {
            return;
        }
        let off = hit.hit_text(local_x, local_y, &text).utf16_offset as usize;
        if let Some(cell) = self.table_cell.as_mut() {
            match drag_mode {
                TableCellDragMode::Character => {
                    cell.input.move_caret(off, true);
                }
                TableCellDragMode::Word(a_start, a_end) => {
                    let r = crate::editor_session::word_range(&text, off as u64);
                    let (f_start, f_end) = (r.start as usize, r.end as usize);
                    if f_start >= a_start {
                        cell.input.select(a_start..f_end);
                    } else {
                        cell.input.select(a_end..a_end);
                        cell.input.move_caret(f_start, true);
                    }
                }
                TableCellDragMode::All => {
                    let len = blocksuite_editor::inline_input::utf16_len(&text);
                    cell.input.select(0..len);
                }
            }
            cell.goal_x = None;
        }
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        self.reset_caret_blink(cx);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }

    /// Commit an active table column-resize drag on pointer release.
    pub(crate) fn finish_table_col_resize_drag(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((block_id, drag)) = self.table_cell.as_mut().and_then(|cell| {
            cell.col_resize_drag
                .take()
                .map(|d| (cell.block_id.clone(), d))
        }) else {
            return;
        };
        if (drag.preview_width - drag.start_width).abs() >= 1.0 {
            let _ = self.table_resize_column(
                &block_id,
                &drag.column_id,
                f64::from(drag.preview_width),
                window,
                cx,
            );
        } else {
            cx.notify();
        }
    }

    /// Commit an active Simple Table hover add-bar or corner press on pointer release: append
    /// its rows and columns at the end of the table in one undo step, wherever the focused cell
    /// is. A press without movement appends one row, one column, or both.
    pub(crate) fn finish_table_add_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.table_empty_tail_cache.clear();
        let Some(drag) = self.overlays.table_hover.add_drag.take() else {
            return;
        };
        if self.is_table_block_readonly(&drag.block_id) {
            cx.notify();
            return;
        }
        let row_ids =
            self.fresh_table_axis_ids(&drag.block_id, "row", drag.preview_rows.max(0) as usize);
        let column_ids =
            self.fresh_table_axis_ids(&drag.block_id, "col", drag.preview_cols.max(0) as usize);
        let now_ms = self.now_ms(cx) as u64;
        let res = self.page_mut().and_then(|page| {
            if drag.preview_rows < 0 || drag.preview_cols < 0 {
                return page.trim_empty_table_tail(
                    &drag.block_id,
                    drag.preview_rows.unsigned_abs(),
                    drag.preview_cols.unsigned_abs(),
                    now_ms,
                );
            }
            page.append_table_rows_and_columns(&drag.block_id, &row_ids, &column_ids, now_ms)
        });
        match res {
            Ok(Some(commit)) => {
                self.did_table_cell_commit(&drag.block_id, commit);
                self.sync_table_cell_from_snapshot();
                window.notify_text_input_changed(&self.editor_focus);
            }
            Ok(None) => {}
            Err(err) => eprintln!("resize table: {err}"),
        }
        cx.notify();
    }
}

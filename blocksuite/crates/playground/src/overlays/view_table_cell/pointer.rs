//! Pointer mapping (Page column or Active Note camera), hit-testing, IME bounds, drag selection,
//! and horizontal/vertical viewport reveal for focused `affine:table` cells.

use std::{ops::Range, rc::Rc};

use ui::{Bounds, Context, MouseButton, MouseMoveEvent, Pixels, Point, Window, point, px};

use super::{TableAddDragKind as Kind, TableCellDragMode};
use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowLayout, FlowRect, PageViewport, TableCellHit, TableCells},
    overlays::{OverlayScreenTransform, Presence},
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
    /// Layout holding the edited Edgeless Note's tables and its camera mapping, while a Note is
    /// edited; `None` in Page mode, where tables live in the Page column.
    pub(crate) fn active_note_table_target(
        &self,
    ) -> Option<(Rc<FlowLayout>, OverlayScreenTransform)> {
        if self.mode != PlaygroundMode::Edgeless {
            return None;
        }
        let (_, layout, transform) = self.active_overlay_target()?;
        Some((layout, transform?))
    }

    /// Map a screen point into the flow coordinates of `transform`'s Note, or of the Page column.
    pub(super) fn table_screen_to_flow(
        &self,
        transform: Option<OverlayScreenTransform>,
        sx: f32,
        sy: f32,
        window: &Window,
    ) -> (f32, f32) {
        if let Some(t) = transform {
            return t.screen_to_local(sx, sy);
        }
        let (origin, canvas_size) = self.canvas_rect(window);
        let geom = self.current_page_geometry(f32::from(canvas_size.width));
        (
            sx - f32::from(origin.x) - geom.column_x,
            sy - f32::from(origin.y) + self.scroll_y,
        )
    }

    /// Cell-local point of the focused-cell `hit` of the table at `(bx, by)` under `(sx, sy)`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn table_cell_local_point(
        &self,
        transform: Option<OverlayScreenTransform>,
        block_id: &str,
        (bx, by): (f32, f32),
        sx: f32,
        sy: f32,
        window: &Window,
    ) -> (f32, f32) {
        let (fx, fy) = self.table_screen_to_flow(transform, sx, sy, window);
        (fx - bx + self.overlays.code_scroll_x(block_id), fy - by)
    }

    /// Map a screen-space pointer location to a UTF-16 offset inside the focused table cell,
    /// accounting for any horizontal scroll offset of a wide table.
    pub(crate) fn table_cell_character_index_for_point(
        &self,
        p: Point<Pixels>,
        w: &Window,
    ) -> Option<usize> {
        let cell = self.table_cell.as_ref()?;
        let (layout, transform) = match self.active_note_table_target() {
            Some((layout, t)) => (layout, Some(t)),
            None => (self.flow_layout()?, None),
        };
        let (bx, by, hit) =
            Self::find_table_cell_hit(&layout, &cell.block_id, &cell.row_id, &cell.column_id)?;
        let (local_x, local_y) = self.table_cell_local_point(
            transform,
            &cell.block_id,
            (bx, by),
            f32::from(p.x),
            f32::from(p.y),
            w,
        );
        hit.rect.contains(local_x, local_y).then(|| {
            hit.hit_text(local_x, local_y, &cell.input.display_text())
                .utf16_offset as usize
        })
    }

    /// Screen-space IME candidate bounds for the focused table cell, accounting for horizontal
    /// table scroll and, inside an Active Note, the camera.
    pub(crate) fn table_cell_selection_bounds(
        &self,
        r: Range<usize>,
        layout: &FlowLayout,
        w: &Window,
    ) -> Vec<Bounds<Pixels>> {
        let note = self.active_note_table_target();
        let layout = note.as_ref().map_or(layout, |(l, _)| l.as_ref());
        let Some((scroll_x, bx, by, hit)) = self.table_cell.as_ref().and_then(|cell| {
            let scroll_x = self.overlays.code_scroll_x(&cell.block_id);
            let (bx, by, hit) =
                Self::find_table_cell_hit(layout, &cell.block_id, &cell.row_id, &cell.column_id)?;
            Some((scroll_x, bx, by, hit))
        }) else {
            return Vec::new();
        };
        let (lh, ox, oy) = (
            hit.text.line_height(),
            bx + hit.text_origin.0 - scroll_x,
            by + hit.text_origin.1,
        );
        let mut rects: Vec<FlowRect> = hit
            .text
            .selection_spans(r.start, r.end)
            .into_iter()
            .map(|(line, a, b)| FlowRect::new(ox + a, oy + line as f32 * lh, (b - a).max(1.0), lh))
            .collect();
        if rects.is_empty() {
            let (cx, line) = hit.text.caret(r.start);
            rects.push(FlowRect::new(ox + cx, oy + line as f32 * lh, 1.5, lh));
        }
        rects
            .into_iter()
            .map(|r| match &note {
                Some((_, t)) => t.rect_to_screen(&r).bounds(point(px(0.0), px(0.0))),
                None => self.screen_rect(r, w),
            })
            .collect()
    }

    /// Detect `@`, `[[`, or `【【` typed into the focused table cell and open or sync the
    /// `@` linked-document picker anchored to the cell caret.
    pub(super) fn handle_table_cell_at_trigger(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        splice: Option<(usize, usize, String)>,
        cx: &mut Context<Self>,
    ) {
        let mut trigger_at_offset: Option<usize> = None;
        if let Some((start, _, insert)) = splice
            && !self.table_is_readonly()
        {
            if insert == "@" {
                trigger_at_offset = Some(start);
            } else if (insert == "[" || insert == "【") && start >= 1 {
                let prev_matches = self.table_cell.as_ref().is_some_and(|c| {
                    let units: Vec<u16> = c.input.text.encode_utf16().collect();
                    let target_u16 = insert.encode_utf16().next();
                    units.get(start - 1).copied() == target_u16
                });
                if prev_matches {
                    let pair_start = start - 1;
                    let now_ms = self.now_ms(cx) as u64;
                    let replace_commit = self.page_mut().ok().and_then(|page| {
                        page.splice_table_cell_text(
                            block_id,
                            row_id,
                            column_id,
                            pair_start as u64,
                            2,
                            "@",
                            now_ms,
                        )
                        .ok()
                        .flatten()
                    });
                    if let Some(commit) = replace_commit {
                        self.did_table_cell_commit(block_id, commit);
                    }
                    if let Some(cell) = self.table_cell.as_mut() {
                        let _ = cell.input.replace(Some(pair_start..pair_start + 2), "@");
                    }
                    trigger_at_offset = Some(pair_start);
                }
            }
        }
        if let Some(at_offset) = trigger_at_offset {
            self.open_typed_table_cell_linked_doc_menu(
                block_id.to_string(),
                row_id.to_string(),
                column_id.to_string(),
                at_offset,
                cx,
            );
        } else {
            self.sync_table_cell_linked_doc_trigger(cx);
        }
    }

    /// Open the `@` linked-doc menu anchored inside an `affine:table` cell at `at_offset`.
    pub(crate) fn open_typed_table_cell_linked_doc_menu(
        &mut self,
        block_id: String,
        row_id: String,
        column_id: String,
        at_offset: usize,
        cx: &mut Context<Self>,
    ) {
        let now_ms = self.now_ms(cx);
        let results = self.query_non_journal_docs("", None).unwrap_or_default();
        let menu = self.build_linked_doc_menu_state(
            block_id,
            Some((row_id, column_id)),
            at_offset,
            String::new(),
            true,
            false,
            false,
            Presence::opening(now_ms),
            results,
            cx,
        );
        self.overlays.set_linked_doc_menu(Some(menu));
        cx.notify();
    }

    pub(crate) fn typed_table_cell_linked_doc(
        &self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        at_offset: usize,
    ) -> Option<(usize, usize, String)> {
        let cell = self.table_cell.as_ref()?;
        if cell.block_id != block_id || cell.row_id != row_id || cell.column_id != column_id {
            return None;
        }
        let units: Vec<u16> = cell.input.text.encode_utf16().collect();
        if units.get(at_offset) != Some(&u16::from(b'@')) {
            return None;
        }
        // A running composition replaces its range of the committed text in the query.
        let (end, query) = match cell.input.preedit.as_ref() {
            None => {
                let caret = cell.input.focus();
                if !cell.input.selection.is_empty() || caret <= at_offset {
                    return None;
                }
                (
                    caret,
                    String::from_utf16(units.get(at_offset + 1..caret)?).ok()?,
                )
            }
            Some(pre) => {
                let range = pre.replacement.clone();
                if range.start <= at_offset || range.start > range.end || range.end > units.len() {
                    return None;
                }
                let committed = String::from_utf16(units.get(at_offset + 1..range.start)?);
                (range.end, committed.ok()? + &pre.text)
            }
        };
        if query.contains('\n') || query.starts_with(char::is_whitespace) {
            return None;
        }
        Some((at_offset, end, query))
    }

    /// Drop a running composition of the focused cell that the `@` menu used as its filter,
    /// before the chosen item writes, so the composed text is never written next to the chip.
    pub(crate) fn discard_table_cell_menu_preedit(&mut self, window: &mut Window) {
        let Some(cell) = self
            .table_cell
            .as_mut()
            .filter(|cell| cell.input.composing())
        else {
            return;
        };
        cell.input.cancel_preedit();
        cell.clear_preedit_anchors();
        if let Some(dirty) = &mut self.dirty_text {
            dirty.insert(cell.block_id.clone());
        }
        self.doc_rev += 1;
        window.notify_text_input_changed(&self.editor_focus);
    }

    /// Synchronize an open table-cell `@` linked-doc menu with the focused cell's text and caret.
    pub(crate) fn sync_table_cell_linked_doc_trigger(&mut self, cx: &Context<Self>) {
        self.sync_linked_doc_date_picker_trigger(cx);
        let Some((block_id, row_id, col_id, at_offset, prev_query, prev_exp, prev_m_exp, presence)) =
            self.overlays
                .linked_doc_menu()
                .filter(|m| m.query_in_document)
                .and_then(|m| {
                    let (r, c) = m.table_cell.as_ref()?;
                    Some((
                        m.block_id.clone(),
                        r.clone(),
                        c.clone(),
                        m.utf16_offset,
                        m.query.clone(),
                        m.expanded,
                        m.members_expanded,
                        m.presence,
                    ))
                })
        else {
            return;
        };
        match self.typed_table_cell_linked_doc(&block_id, &row_id, &col_id, at_offset) {
            Some((at, _, query)) => {
                let same_q = prev_query.trim() == query.trim();
                if let Ok(results) = self.query_non_journal_docs(&query, None) {
                    let menu = self.build_linked_doc_menu_state(
                        block_id,
                        Some((row_id, col_id)),
                        at,
                        query,
                        true,
                        prev_exp && same_q,
                        prev_m_exp && same_q,
                        presence,
                        results,
                        cx,
                    );
                    self.overlays.set_linked_doc_menu(Some(menu));
                }
            }
            None => {
                let now_ms = self.now_ms(cx);
                self.overlays.close_linked_doc(now_ms);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_table_cell_reference_chips(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        offset: u64,
        delete_len: u64,
        doc_ids: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        if doc_ids.is_empty() {
            return Ok(());
        }
        let now = self.now_ms(cx) as u64;
        let (delta, inserted_u16) = super::build_reference_chips_delta(offset, delete_len, doc_ids);
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.apply_table_cell_text_delta(block_id, row_id, column_id, &delta, now)?;
        if let Some(commit) = commit {
            self.did_table_cell_commit(block_id, commit);
        }
        if let Some(cell) = self.table_cell.as_mut()
            && cell.block_id == block_id
            && cell.row_id == row_id
            && cell.column_id == column_id
        {
            let start = offset as usize;
            let end = (start + delete_len as usize)
                .min(blocksuite_editor::inline_input::utf16_len(&cell.input.text));
            let placeholder = " ".repeat(inserted_u16 as usize);
            let _ = cell.input.replace(Some(start..end), &placeholder);
        }
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_table_cell_mention_chip(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        offset: u64,
        delete_len: u64,
        member_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult<bool> {
        if member_id.is_empty() {
            return Ok(false);
        }
        let now = self.now_ms(cx) as u64;
        let (delta, inserted_u16) = super::build_mention_chip_delta(offset, delete_len, member_id);
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let Some(commit) =
            page.apply_table_cell_text_delta(block_id, row_id, column_id, &delta, now)?
        else {
            return Ok(false);
        };
        self.did_table_cell_commit(block_id, commit);
        if let Some(cell) = self.table_cell.as_mut()
            && cell.block_id == block_id
            && cell.row_id == row_id
            && cell.column_id == column_id
        {
            let start = offset as usize;
            let end = (start + delete_len as usize)
                .min(blocksuite_editor::inline_input::utf16_len(&cell.input.text));
            let placeholder = " ".repeat(inserted_u16 as usize);
            let _ = cell.input.replace(Some(start..end), &placeholder);
        }
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Ok(true)
    }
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
                    super::tail_cache::trim_preview_count(table, distance, row, limit)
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
        if self.table_is_readonly() {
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

/// Where table geometry in flow coordinates lands inside the element layer that paints it.
#[derive(Clone, Copy)]
pub(crate) enum TablePaintFrame {
    /// The Page column inside the page viewport element.
    Page(PageViewport),
    /// The edited Edgeless Note, mapped through the camera into the canvas layer at window
    /// position `vp_origin` (`width` × `height`).
    Note {
        transform: OverlayScreenTransform,
        vp_origin: (f32, f32),
        width: f32,
        height: f32,
    },
}

impl TablePaintFrame {
    pub(super) fn map(&self, r: FlowRect) -> FlowRect {
        match self {
            Self::Page(v) => FlowRect::new(v.column_x + r.x, r.y - v.scroll_y, r.w, r.h),
            Self::Note {
                transform,
                vp_origin,
                ..
            } => {
                let s = transform.rect_to_screen(&r);
                FlowRect::new(s.x - vp_origin.0, s.y - vp_origin.1, s.w, s.h)
            }
        }
    }

    /// Layer-local `(width, height)` of the visible area.
    pub(super) fn extent(&self) -> Option<(f32, f32)> {
        match self {
            Self::Page(_) => None,
            Self::Note { width, height, .. } => Some((*width, *height)),
        }
    }

    pub(super) fn intersects(&self, r: &FlowRect) -> bool {
        match (self, self.extent()) {
            (Self::Page(v), _) => r.bottom() >= v.scroll_y && r.y <= v.scroll_y + v.height,
            (_, Some((w, h))) => {
                let m = self.map(*r);
                m.bottom() >= 0.0 && m.y <= h && m.right() >= 0.0 && m.x <= w
            }
            _ => false,
        }
    }

    pub(super) fn fully_visible(&self, r: &FlowRect) -> bool {
        match (self, self.extent()) {
            (Self::Page(v), _) => v.fully_visible(r),
            (_, Some((w, h))) => {
                let m = self.map(*r);
                m.x >= 0.0 && m.y >= 0.0 && m.right() <= w && m.bottom() <= h
            }
            _ => false,
        }
    }
}

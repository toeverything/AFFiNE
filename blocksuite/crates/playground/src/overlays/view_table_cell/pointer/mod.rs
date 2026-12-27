//! Pointer mapping (Page column or Active Note camera), hit-testing, IME bounds, drag selection,
//! and horizontal/vertical viewport reveal for focused `affine:table` cells.

mod drag;
mod linked_doc;

use std::{ops::Range, rc::Rc};

use ui::{Bounds, Context, Pixels, Point, Window, point, px};

use super::{
    TableAddDragKind, TableCellDragMode, build_mention_chip_delta, build_reference_chips_delta,
    tail_cache::trim_preview_count,
};
use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowLayout, FlowRect, PageViewport},
    overlays::OverlayScreenTransform,
};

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

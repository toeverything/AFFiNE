//! In-place selection, IME underline, and caret overlay elements for focused `affine:database`
//! cells in Page flow.

use blocksuite_editor::{
    block_flow::{FlowLayout, FlowRect, PAGE_SURFACE_ID, PageViewport},
    theme::Palette,
};
use ui::{AnyElement, Window, div, prelude::*, px};

use crate::PlaygroundView;

use super::{DatabaseInlineTarget, inline_cell_font, paint_inline_box_elements};

impl PlaygroundView {
    /// In-place visual elements for a focused database cell (`LiveRichCell` or `ScalarCell`):
    /// focus ring, live scalar draft text, selection highlight, IME underline, and 500 ms
    /// blinking caret.
    pub(crate) fn database_inline_selection_elements(
        &self,
        layout: &FlowLayout,
        v: PageViewport,
        palette: &Palette,
        caret_alpha: f32,
        window: &Window,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some(session) = self.database_input.as_ref() else {
            return out;
        };
        if session.target.is_popover_field() {
            return out;
        }
        let block_id = session.target.block_id();
        let Some(block) = layout.block(block_id) else {
            return out;
        };
        if session.target.is_inline_search() {
            return self.paint_inline_search_elements(layout, v, palette, caret_alpha, window);
        }
        let active_rect = match &session.target {
            DatabaseInlineTarget::LiveRichCell {
                row_id, column_id, ..
            }
            | DatabaseInlineTarget::ScalarCell {
                row_id, column_id, ..
            } => self
                .flow
                .database_active_cell_rect_for(block_id, row_id, column_id),
            DatabaseInlineTarget::DatabaseTitle { .. } => {
                self.flow.database_active_cell_rect(block_id)
            }
            _ => None,
        };
        let Some((cell_rect, scrolls_x)) = active_rect else {
            return out;
        };
        let scroll_x = if scrolls_x {
            self.database_block_scroll_x(block_id, block.body.code_scroll)
        } else {
            0.0
        };
        let cell_world = cell_rect.translated(block.x - scroll_x, block.y);
        if cell_world.bottom() < v.scroll_y || cell_world.y > v.scroll_y + v.height {
            return out;
        }
        let clip = block.body.code_scroll.filter(|_| scrolls_x);
        let vis_left = block.x + clip.map_or(0.0, |cs| cs.area.x);
        let vis_right = block.x + clip.map_or(block.body.width, |cs| cs.area.right());
        let left = cell_world.x.max(vis_left);
        let right = cell_world.right().min(vis_right);
        if right <= left {
            return out;
        }
        let clipped = FlowRect::new(left, cell_world.y, right - left, cell_world.h);
        let title = matches!(session.target, DatabaseInlineTarget::DatabaseTitle { .. });
        let mut ring = div()
            .absolute()
            .left(px(v.column_x + clipped.x))
            .top(px(clipped.y - v.scroll_y))
            .w(px(clipped.w))
            .h(px(clipped.h))
            .when(!title, |el| el.border(px(1.5)).border_color(palette.brand));
        if v.fully_visible(&clipped) {
            ring = ring
                .snapshot(
                    ui::snap_id!("page.database_cell_focus"),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_focused(true)
                .snapshot_text(session.anchored.input.display_text());
        }
        out.push(ring.into_any_element());

        let has_error = self
            .flow
            .database_state
            .state_for(block_id)
            .authoring
            .active_cell
            .as_ref()
            .is_some_and(|e| e.error.is_some());
        if !has_error {
            if let Some(hit) = self.flow.database_active_cell_rich(block_id) {
                let lh = hit.text.line_height();
                let ox = block.x + hit.text_origin.0 - scroll_x;
                let oy = block.y + hit.text_origin.1;
                let (sel, reversed) = session.anchored.input.shown_selection();
                let marked = session.anchored.input.marked_range();
                let clip_x = |r: FlowRect| -> Option<FlowRect> {
                    let l = r.x.max(vis_left);
                    let rr = r.right().min(vis_right);
                    (rr > l).then(|| FlowRect::new(l, r.y, rr - l, r.h))
                };
                if let Some(marked) = &marked {
                    for (line, a, b) in hit.text.selection_spans(marked.start, marked.end) {
                        let y = (oy + line as f32 * lh + lh - 1.5).min(cell_world.bottom() - 2.0);
                        if let Some(c) = clip_x(FlowRect::new(ox + a, y, (b - a).max(2.0), 1.5)) {
                            out.push(
                                div()
                                    .absolute()
                                    .left(px(v.column_x + c.x))
                                    .top(px(c.y - v.scroll_y))
                                    .w(px(c.w))
                                    .h(px(1.5))
                                    .bg(palette.text_secondary)
                                    .into_any_element(),
                            );
                        }
                    }
                }
                if !sel.is_empty() {
                    for (line, a, b) in hit.text.selection_spans(sel.start, sel.end) {
                        let span =
                            FlowRect::new(ox + a, oy + line as f32 * lh, (b - a).max(2.0), lh);
                        if let Some(c) = clip_x(span) {
                            out.push(
                                div()
                                    .absolute()
                                    .left(px(v.column_x + c.x))
                                    .top(px(c.y - v.scroll_y))
                                    .w(px(c.w))
                                    .h(px(c.h))
                                    .bg(palette.brand.opacity(0.22))
                                    .into_any_element(),
                            );
                        }
                    }
                } else if caret_alpha > 0.01 {
                    let caret_pos = if reversed { sel.start } else { sel.end };
                    let (cx_off, line) = hit.text.caret(caret_pos);
                    let caret_x = (ox + cx_off).clamp(vis_left, (vis_right - 1.5).max(vis_left));
                    let caret_y = (oy + line as f32 * lh).clamp(
                        cell_world.y + 1.0,
                        (cell_world.bottom() - lh).max(cell_world.y + 1.0),
                    );
                    out.push(
                        div()
                            .absolute()
                            .left(px(v.column_x + caret_x))
                            .top(px(caret_y - v.scroll_y))
                            .w(px(1.5))
                            .h(px(lh.min((cell_world.h - 2.0).max(12.0))))
                            .bg(palette.brand.opacity(caret_alpha))
                            .snapshot(
                                ui::snap_id!("page.database_cell_caret"),
                                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                            )
                            .into_any_element(),
                    );
                }
            } else {
                let page_local_rect = FlowRect::new(
                    v.column_x + clipped.x,
                    clipped.y - v.scroll_y,
                    clipped.w,
                    cell_world.h,
                );
                let (font_px, weight) = if title {
                    blocksuite_editor::database::DATABASE_TITLE_FONT
                } else {
                    inline_cell_font(&session.target, cell_world.h)
                };
                out.extend(paint_inline_box_elements(
                    &session.anchored.input,
                    &session.scroll_x,
                    &session.laid_cache,
                    page_local_rect,
                    font_px,
                    weight,
                    palette,
                    caret_alpha,
                    Some(ui::snap_id!("page.database_cell_caret")),
                    window,
                ));
            }
        }
        out
    }
}

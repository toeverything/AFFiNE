//! In-place selection, IME underline, and caret overlay elements for focused `affine:database`
//! cells in Page flow.

use blocksuite_editor::{
    block_flow::{FlowLayout, FlowRect, PAGE_SURFACE_ID, PageViewport},
    theme::Palette,
};
use ui::{AnyElement, Hsla, Window, div, prelude::*, px};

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
        let right = if cell_world.right() > vis_right {
            (vis_right - 0.5).max(left)
        } else {
            cell_world.right()
        };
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
            .when(!title, |el| {
                el.rounded(px(4.0))
                    .border(px(1.5))
                    .border_color(palette.brand)
            });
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

    /// Unified horizontal overflow hint (right-edge fade + proportional bottom scroll pill) for
    /// any visible `affine:database` block whose Table or Kanban content overflows its container.
    pub(in crate::database_authoring) fn paint_database_overflow_indicators(
        &self,
        scale: f32,
        clip: Option<FlowRect>,
        palette: &Palette,
        window: &Window,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some((_, layout, _)) = self.active_overlay_target() else {
            return out;
        };
        let (_, canvas_size) = self.canvas_rect(window);
        let view_h = f32::from(canvas_size.height);
        for block in &layout.blocks {
            if !matches!(
                block.body.kind,
                blocksuite_editor::block_flow::FlowKind::Database
            ) {
                continue;
            }
            let Some(cs) = block.body.code_scroll else {
                continue;
            };
            if cs.max_x <= 1.0 || cs.area.w <= 32.0 {
                continue;
            }
            let Some(area) =
                self.database_local_rect_to_screen(&block.block_id, cs.area, false, window)
            else {
                continue;
            };
            if area.bottom() < 0.0 || area.y > view_h {
                continue;
            }
            if let Some(c) = clip
                && (area.bottom() <= c.y
                    || area.y >= c.bottom()
                    || area.right() <= c.x
                    || area.x >= c.right())
            {
                continue;
            }
            let scroll_x = self
                .database_block_scroll_x(&block.block_id, Some(cs))
                .clamp(0.0, cs.max_x);
            // 1. Subtle right-edge fade when content continues past the right edge.
            if cs.max_x - scroll_x > 1.0 {
                const FADE_STEPS: usize = 4;
                const FADE_ALPHAS: [f32; FADE_STEPS] = [0.10, 0.30, 0.56, 0.82];
                let fade_w = (18.0 * scale).min(area.w * 0.2);
                let step_w = (fade_w / FADE_STEPS as f32).max(1.0);
                for (i, alpha) in FADE_ALPHAS.into_iter().enumerate() {
                    let fx = area.right() - fade_w + i as f32 * step_w;
                    out.push(
                        div()
                            .absolute()
                            .left(px(fx))
                            .top(px(area.y))
                            .w(px(step_w + 0.5))
                            .h(px(area.h))
                            .bg(palette.background.opacity(alpha))
                            .into_any_element(),
                    );
                }
            }
            // 2. Proportional bottom horizontal scrollbar pill (`4px` high).
            if let Some((track_x, track_w, thumb_x, thumb_w)) = compute_overflow_scrollbar_geometry(
                area.x, area.w, cs.area.w, cs.max_x, scroll_x, scale,
            ) {
                let track_h = 4.0 * scale;
                let track_y = area.bottom() + 2.0 * scale;
                out.push(
                    div()
                        .absolute()
                        .left(px(track_x))
                        .top(px(track_y))
                        .w(px(track_w))
                        .h(px(track_h))
                        .rounded(px(track_h * 0.5))
                        .bg(palette.border.opacity(0.35))
                        .into_any_element(),
                );
                out.push(
                    div()
                        .absolute()
                        .left(px(thumb_x))
                        .top(px(track_y))
                        .w(px(thumb_w))
                        .h(px(track_h))
                        .rounded(px(track_h * 0.5))
                        .bg(palette.placeholder.opacity(0.65))
                        .into_any_element(),
                );
            }
        }
        out
    }
}

/// Compute `(track_x, track_w, thumb_x, thumb_w)` for the bottom horizontal overflow pill,
/// returning `None` when the visible area is too narrow to host an 8px track.
fn compute_overflow_scrollbar_geometry(
    area_x: f32,
    area_w: f32,
    content_viewport_w: f32,
    max_x: f32,
    scroll_x: f32,
    scale: f32,
) -> Option<(f32, f32, f32, f32)> {
    if !area_w.is_finite()
        || !content_viewport_w.is_finite()
        || !max_x.is_finite()
        || !scale.is_finite()
        || max_x <= 0.0
        || scale <= 0.0
    {
        return None;
    }
    let track_inset = 4.0 * scale;
    let track_w = (area_w - 2.0 * track_inset).max(0.0);
    if track_w < 8.0 {
        return None;
    }
    let content_w = (content_viewport_w + max_x).max(content_viewport_w.max(1.0));
    let min_thumb_w = (28.0 * scale).min(track_w);
    let thumb_w = ((content_viewport_w / content_w) * track_w).clamp(min_thumb_w, track_w);
    let ratio = (scroll_x / max_x).clamp(0.0, 1.0);
    let track_x = area_x + track_inset;
    let thumb_x = track_x + (track_w - thumb_w) * ratio;
    Some((track_x, track_w, thumb_x, thumb_w))
}

/// Union bounding box (with `2px` margin) covering one or two floating hover op buttons.
pub(in crate::database_authoring) fn hover_ops_cluster_rect(
    a: Option<FlowRect>,
    b: Option<FlowRect>,
    scale: f32,
) -> Option<FlowRect> {
    match (a, b) {
        (Some(a), Some(b)) => {
            let x = a.x.min(b.x) - 2.0 * scale;
            let r = a.right().max(b.right()) + 2.0 * scale;
            let y = a.y.min(b.y) - 2.0 * scale;
            let bot = a.bottom().max(b.bottom()) + 2.0 * scale;
            Some(FlowRect::new(x, y, r - x, bot - y))
        }
        (Some(a), None) | (None, Some(a)) => Some(FlowRect::new(
            a.x - 2.0 * scale,
            a.y - 2.0 * scale,
            a.w + 4.0 * scale,
            a.h + 4.0 * scale,
        )),
        (None, None) => None,
    }
}

/// Shared trailing fade + solid backdrop behind floating `[⊡]` / `[⋯]` row or card op buttons
/// so underlying title characters fade cleanly instead of colliding with button edges or gaps.
pub(in crate::database_authoring) fn paint_hover_ops_backdrop(
    cluster: FlowRect,
    fade_w: f32,
    bg: Hsla,
    rtl: bool,
) -> AnyElement {
    const STEPS: usize = 4;
    const ALPHAS: [f32; STEPS] = [0.22, 0.52, 0.80, 0.96];
    let step_w = (fade_w / STEPS as f32).max(1.0);
    let mut children = Vec::with_capacity(STEPS + 1);
    for (i, alpha) in ALPHAS.into_iter().enumerate() {
        let fx = if rtl {
            cluster.right() + (STEPS - 1 - i) as f32 * step_w
        } else {
            cluster.x - fade_w + i as f32 * step_w
        };
        children.push(
            div()
                .absolute()
                .left(px(fx))
                .top(px(cluster.y))
                .w(px(step_w + 0.5))
                .h(px(cluster.h))
                .bg(bg.opacity(alpha))
                .into_any_element(),
        );
    }
    children.push(
        div()
            .absolute()
            .left(px(cluster.x))
            .top(px(cluster.y))
            .w(px(cluster.w))
            .h(px(cluster.h))
            .bg(bg)
            .into_any_element(),
    );
    div()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .children(children)
        .into_any_element()
}

#[cfg(test)]
mod overflow_scrollbar_tests {
    use super::compute_overflow_scrollbar_geometry;

    #[test]
    fn overflow_scrollbar_geometry_never_panics_or_exceeds_container_across_widths_and_scales() {
        for area_w in (32..=500).step_by(4) {
            let area_w = area_w as f32;
            for scale in [0.1_f32, 0.5, 1.0, 2.0, 6.0] {
                for scroll_x in [0.0_f32, 50.0, 240.0] {
                    if let Some((track_x, track_w, thumb_x, thumb_w)) =
                        compute_overflow_scrollbar_geometry(
                            100.0, area_w, area_w, 240.0, scroll_x, scale,
                        )
                    {
                        assert!(track_w >= 8.0);
                        assert!(track_x >= 100.0 && track_x + track_w <= 100.0 + area_w + 1e-3);
                        assert!(thumb_w > 0.0 && thumb_w <= track_w + 1e-3);
                        assert!(
                            thumb_x >= track_x - 1e-3
                                && thumb_x + thumb_w <= track_x + track_w + 1e-3
                        );
                    }
                }
            }
        }
    }
}

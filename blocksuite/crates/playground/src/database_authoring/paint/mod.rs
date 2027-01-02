//! Screen-space overlay painting, hit-testing, and shared `InlineBoxPaint` (blinking caret,
//! selection band, IME preedit underline) for `affine:database` cells and popovers.

mod inline_cell;
mod popover;

pub(in crate::database_authoring) use inline_cell::{
    hover_ops_cluster_rect, paint_hover_ops_backdrop,
};

use blocksuite_editor::{
    block_flow::{
        FlowRect, InlineAlign, InlineBaseline, InlineLayout, InlineStyle, PAGE_SURFACE_ID,
        layout_inline,
    },
    inline_input::Utf16ImeBuffer,
    theme::{FONT_SANS, Palette},
};
use ui::{AnyElement, Window, canvas, div, point, prelude::*, px};

use super::{
    geometry::inline_cell_font,
    hover::DatabaseHoverTargetKind,
    inline::{DatabaseInlineTarget, InlineLayoutCache, InlineLayoutCacheKey},
};

pub(super) const INLINE_CARET_WIDTH_PX: f32 = 1.5;

/// Text layout of a database inline input box (cell or popover field). Painting, pointer
/// hit-testing and IME bounds all read it, so they agree on line metrics and on the
/// caret-follow scroll of a single-line box.
pub(super) struct InlineBoxLayout {
    pub display: String,
    pub laid: std::rc::Rc<InlineLayout>,
    /// Screen x of the visible text area (`8 px` inside the box).
    pub inner_x: f32,
    pub inner_w: f32,
    pub lh: f32,
    pub text_top_y: f32,
    /// Leftward text offset of a single-line box whose text is wider than `inner_w`: the
    /// smallest offset that keeps the caret at the focus end of the selection visible.
    pub scroll_x: f32,
}

impl InlineBoxLayout {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        buf: &Utf16ImeBuffer,
        scroll_cell: Option<&std::cell::Cell<f32>>,
        laid_cache: Option<&InlineLayoutCache>,
        follow_caret: bool,
        rect: FlowRect,
        font_size: f32,
        font_weight: f32,
        palette: &Palette,
        window: &Window,
    ) -> Self {
        let display = buf.display_text();
        let style = InlineStyle::new(FONT_SANS, font_size, font_weight, palette.text_primary);
        let inner_w = (rect.w - 16.0).max(INLINE_CARET_WIDTH_PX);
        let single_line = !buf.multiline || rect.h <= 34.5;
        let lh = if single_line { rect.h } else { 20.0 };
        let wrap_w = if single_line { f32::INFINITY } else { inner_w };
        let c = palette.text_primary;
        let cache_key: InlineLayoutCacheKey = (
            display.clone(),
            single_line,
            wrap_w.to_bits(),
            lh.to_bits(),
            font_size.to_bits(),
            font_weight.to_bits(),
            [c.h.to_bits(), c.s.to_bits(), c.l.to_bits(), c.a.to_bits()],
        );
        let laid = if let Some(cache) = laid_cache
            && let Some((k, cached)) = cache.0.borrow().as_ref()
            && k == &cache_key
        {
            std::rc::Rc::clone(cached)
        } else {
            let built = std::rc::Rc::new(layout_inline(
                &display,
                &style,
                wrap_w,
                lh,
                InlineBaseline::Of(&style),
                InlineAlign::Left,
                window,
            ));
            if let Some(cache) = laid_cache {
                *cache.0.borrow_mut() = Some((cache_key, std::rc::Rc::clone(&built)));
            }
            built
        };
        let scroll_x = if single_line {
            let end_u16 = display.encode_utf16().count();
            let max_scroll_x = (laid.caret(end_u16).0 + INLINE_CARET_WIDTH_PX - inner_w).max(0.0);
            let prev = scroll_cell
                .map_or(0.0, std::cell::Cell::get)
                .clamp(0.0, max_scroll_x);
            if follow_caret {
                let (sel, reversed) = buf.shown_selection();
                let focus = if reversed { sel.start } else { sel.end };
                let caret_x = laid.caret(focus).0;
                let visible_w = (inner_w - INLINE_CARET_WIDTH_PX).max(0.0);
                let next = if caret_x < prev {
                    caret_x
                } else if caret_x > prev + visible_w {
                    caret_x - visible_w
                } else {
                    prev
                }
                .clamp(0.0, max_scroll_x);
                if let Some(cell) = scroll_cell {
                    cell.set(next);
                }
                next
            } else {
                prev
            }
        } else {
            if let Some(cell) = scroll_cell
                && follow_caret
            {
                cell.set(0.0);
            }
            0.0
        };
        Self {
            display,
            laid,
            inner_x: rect.x + 8.0,
            inner_w,
            lh,
            text_top_y: if single_line { rect.y } else { rect.y + 6.0 },
            scroll_x,
        }
    }

    /// Screen x of the text-local x offset `local_x`.
    pub(super) fn screen_x(&self, local_x: f32) -> f32 {
        self.inner_x + local_x - self.scroll_x
    }

    pub(super) fn inner_right(&self) -> f32 {
        self.inner_x + self.inner_w
    }
}

/// Paint an inline text input's text, selection highlight band, IME preedit underline, and
/// 500 ms blinking caret inside `screen_rect` (absolute window coords).
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_inline_box_elements(
    buf: &Utf16ImeBuffer,
    scroll_cell: &std::cell::Cell<f32>,
    laid_cache: &InlineLayoutCache,
    screen_rect: FlowRect,
    font_size: f32,
    font_weight: f32,
    palette: &Palette,
    caret_alpha: f32,
    snapshot_caret_id: Option<ui::SnapshotId>,
    window: &Window,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let b = InlineBoxLayout::new(
        buf,
        Some(scroll_cell),
        Some(laid_cache),
        true,
        screen_rect,
        font_size,
        font_weight,
        palette,
        window,
    );
    let lh = b.lh;
    let text_top_y = b.text_top_y;

    if !b.display.is_empty() {
        let laid_paint = b.laid.clone();
        let text_x = b.screen_x(0.0);
        let clip_rect = FlowRect::new(b.inner_x, screen_rect.y, b.inner_w, screen_rect.h);
        out.push(
            canvas(
                move |_, _, _| {},
                move |bounds, _, window, cx| {
                    window.with_local_paint_mask(
                        ui::ContentMask {
                            bounds: clip_rect.bounds(bounds.origin),
                        },
                        |window| {
                            laid_paint.paint(
                                point(
                                    bounds.origin.x + px(text_x),
                                    bounds.origin.y + px(text_top_y),
                                ),
                                window,
                                cx,
                            );
                        },
                    );
                },
            )
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(1.0))
            .h(px(1.0))
            .into_any_element(),
        );
    }

    let (sel, reversed) = buf.shown_selection();
    let marked = buf.marked_range();
    let caret_h = (font_size + 4.0).min((lh - 4.0).max(12.0));
    let caret_y_off = ((lh - caret_h) * 0.5).floor().max(1.0);
    let clamp_span = |a: f32, z: f32| -> Option<(f32, f32)> {
        let left = b.screen_x(a).max(b.inner_x);
        let right = b.screen_x(z).min(b.inner_right());
        (right > left).then_some((left, right - left))
    };

    if let Some(marked) = &marked {
        for (line, a, z) in b.laid.selection_spans(marked.start, marked.end) {
            if let Some((x, w)) = clamp_span(a, z) {
                let uy = (text_top_y + line as f32 * lh + caret_y_off + caret_h)
                    .min(screen_rect.bottom() - 2.0);
                out.push(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(uy))
                        .w(px(w.max(2.0)))
                        .h(px(1.5))
                        .bg(palette.text_secondary)
                        .into_any_element(),
                );
            }
        }
    }

    if !sel.is_empty() {
        let min_y = screen_rect.y + 1.0;
        let max_y = (screen_rect.bottom() - caret_h - 1.0).max(min_y);
        for (line, a, z) in b.laid.selection_spans(sel.start, sel.end) {
            if let Some((x, w)) = clamp_span(a, z) {
                let sy = (text_top_y + line as f32 * lh + caret_y_off).clamp(min_y, max_y);
                out.push(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(sy))
                        .w(px(w.max(2.0)))
                        .h(px(caret_h))
                        .bg(palette.brand.opacity(0.22))
                        .into_any_element(),
                );
            }
        }
    } else if caret_alpha > 0.01 {
        let min_y = screen_rect.y + 1.0;
        let max_y = (screen_rect.bottom() - caret_h - 1.0).max(min_y);
        let caret_pos = if reversed { sel.start } else { sel.end };
        let (cx, line) = b.laid.caret(caret_pos);
        let caret_x = b.screen_x(cx).clamp(
            b.inner_x,
            (b.inner_right() - INLINE_CARET_WIDTH_PX).max(b.inner_x),
        );
        let caret_y = (text_top_y + line as f32 * lh + caret_y_off).clamp(min_y, max_y);
        let mut caret_el = div()
            .absolute()
            .left(px(caret_x))
            .top(px(caret_y))
            .w(px(INLINE_CARET_WIDTH_PX))
            .h(px(caret_h))
            .bg(palette.brand.opacity(caret_alpha));
        if let Some(snap_id) = snapshot_caret_id {
            caret_el = caret_el.snapshot(snap_id, Some(ui::snap_id!("{PAGE_SURFACE_ID}")));
        }
        out.push(caret_el.into_any_element());
    }

    out
}

//! Screen-space overlay painting, hit-testing, and shared `InlineBoxPaint` (blinking caret,
//! selection band, IME preedit underline) for `affine:database` cells and popovers.

use blocksuite_editor::{
    block_flow::{
        FlowLayout, FlowRect, InlineAlign, InlineBaseline, InlineLayout, InlineStyle,
        PAGE_SURFACE_ID, PageViewport, layout_inline,
    },
    database::{self, DatabasePrim},
    inline_input::Utf16ImeBuffer,
    theme::{FONT_SANS, Palette},
};
use ui::{
    AnyElement, BorderStyle, Context, Window, canvas, div, fill, point, prelude::*, px, quad,
};

use crate::PlaygroundView;

use super::geometry::inline_cell_font;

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
        laid_cache: Option<&super::inline::InlineLayoutCache>,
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
        let cache_key: super::inline::InlineLayoutCacheKey = (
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
    laid_cache: &super::inline::InlineLayoutCache,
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
        let Some((cell_rect, scrolls_x)) = self.flow.database_active_cell_rect(block_id) else {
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
        let title = matches!(
            session.target,
            super::inline::DatabaseInlineTarget::DatabaseTitle { .. }
        );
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

    /// Screen-space overlay elements for any open database popover (`ColumnMenu`, `SelectPicker`,
    /// `ToolbarPanel`) plus live `InlineBoxPaint` inside its text input field.
    pub(crate) fn database_popover_elements(
        &self,
        layout: &FlowLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if self.database_record_sheet.is_some() {
            return Vec::new();
        }
        let mut out = if self.mode == crate::PlaygroundMode::Edgeless {
            self.paint_edgeless_inline_box_elements(window, cx)
        } else {
            Vec::new()
        };
        out.extend(self.record_picker_elements(layout, window, cx));
        out
    }

    pub(crate) fn record_picker_elements(
        &self,
        layout: &FlowLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some((block_id, overlay)) = self.database_popover_overlay(layout, window) else {
            return Vec::new();
        };
        let bounds = overlay.bounds;
        let submenu_bounds = overlay.submenu_bounds;
        let move_to_scroll_limit = overlay.move_to_scroll_limit;
        let hover = match self.database_hover.target.as_ref() {
            Some(
                super::hover::DatabaseHoverTargetKind::PopoverItem { .. }
                | super::hover::DatabaseHoverTargetKind::PopoverBackground,
            ) => self
                .database_hover
                .last_pointer
                .and_then(|(x, y)| overlay.target_at(x, y)),
            _ => None,
        };
        let hovered_item = match hover {
            Some(database::PopoverTarget::Item(index)) => overlay.hits.get(index),
            _ => None,
        };
        let hovered_item_rect = hovered_item
            .filter(|hit| {
                !matches!(
                    hit.kind,
                    database::DatabaseAuthoringHitKind::SelectToggleOption { .. }
                        | database::DatabaseAuthoringHitKind::SelectCreateOption { .. }
                )
            })
            .map(|hit| hit.rect);
        let cursor = match hover {
            Some(database::PopoverTarget::Input) => Some(ui::CursorStyle::IBeam),
            Some(database::PopoverTarget::Background) => Some(ui::CursorStyle::Arrow),
            _ => hovered_item.map(|hit| {
                database::database_authoring_hit_cursor(
                    &hit.kind,
                    self.is_database_write_readonly(),
                )
            }),
        };
        let prims = overlay.prims;
        let overlay_snapshots = overlay.snapshots;
        let palette = self.theme.palette();
        let (dx, dy) = self.view_window_offset();
        let mut out = Vec::new();

        // Over a record peek, a press outside the popover closes only the popover, never the peek.
        if self.database_record_sheet.is_some() {
            out.push(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        ui::MouseButton::Left,
                        cx.listener(|this, _: &ui::MouseDownEvent, window, cx| {
                            if let Some(block) = this
                                .database_record_sheet
                                .as_ref()
                                .map(|s| s.block_id.clone())
                            {
                                this.flow
                                    .database_state
                                    .authoring_mut(&block)
                                    .dismiss_popovers();
                                this.sync_database_authoring_input(Some(window), cx);
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element(),
            );
        }

        // Snapshot anchor + pointer shield so clicks inside the popover (or its open submenu)
        // never fall through to underlying block horizontal scrollbars or page controls.
        for (idx, rect) in [Some(bounds), overlay.submenu_bounds]
            .into_iter()
            .flatten()
            .enumerate()
        {
            let scroll_block = block_id.clone();
            let mut shield = div()
                .absolute()
                .left(px(rect.x - dx))
                .top(px(rect.y - dy))
                .w(px(rect.w))
                .h(px(rect.h))
                .occlude()
                .when_some(cursor, |el, cursor| el.cursor(cursor))
                .on_mouse_move(cx.listener(|this, event: &ui::MouseMoveEvent, window, cx| {
                    let _ = this.database_authoring_mouse_move(event, window, cx);
                }))
                .on_mouse_up(
                    ui::MouseButton::Left,
                    cx.listener(|this, _: &ui::MouseUpEvent, window, cx| {
                        let _ = this.database_authoring_mouse_up(window, cx);
                    }),
                )
                .on_mouse_down(
                    ui::MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                        if this.try_click_database_popover(
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                            window,
                            cx,
                        ) {
                            cx.stop_propagation();
                        }
                    }),
                )
                .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, w, cx| {
                    if move_to_scroll_limit > 0.0 && (idx == 1 || submenu_bounds.is_none()) {
                        let (_, dy) = blocksuite_editor::scroll::wheel_delta(event, rect.h);
                        this.scroll_card_move_submenu(&scroll_block, dy, move_to_scroll_limit, cx);
                    } else {
                        this.try_scroll_database_popover(event, w, cx);
                    }
                    this.refresh_database_hover(w, cx);
                    cx.stop_propagation();
                }));
            if idx == 0 {
                shield = shield.snapshot(ui::snap_id!("overlay.database_popover"), None);
                if self.is_touch_host()
                    && self.database_record_sheet.is_none()
                    && self.has_open_select_popover()
                {
                    // Touch taps send a mouse press. Only the picker on screen can dismiss on that press.
                    shield = shield.on_mouse_down_out(cx.listener(
                        |this, event: &ui::MouseDownEvent, window, cx| {
                            if event.button == ui::MouseButton::Left
                                && this.has_open_select_popover()
                            {
                                this.finish_inline_targets(
                                    crate::overlays::InlineTargetEnd::CommitPreedit,
                                    Some(window),
                                    Some(cx),
                                );
                            }
                        },
                    ));
                }
            }
            out.push(shield.into_any_element());
        }
        let hover_fill_color = palette.hover;
        out.push(
            canvas(
                move |_, _, _| {},
                move |_, _, window, cx| {
                    let origin = point(px(0.0), px(0.0));
                    for (prim_idx, prim) in prims.iter().enumerate() {
                        if prim_idx == 1
                            && let Some(hr) = hovered_item_rect
                            && !submenu_bounds.is_some_and(|r| r.contains(hr.x, hr.y))
                        {
                            window.paint_quad(
                                fill(hr.bounds(origin), hover_fill_color).corner_radii(px(4.0)),
                            );
                        }
                        match prim {
                            DatabasePrim::Quad {
                                rect,
                                fill: bg,
                                border,
                                radius,
                                dashed,
                            } => {
                                let b = rect.bounds(origin);
                                if let Some(border_color) = border {
                                    window.paint_quad(quad(
                                        b,
                                        px(*radius),
                                        bg.unwrap_or(ui::transparent_black()),
                                        px(1.0),
                                        *border_color,
                                        if *dashed {
                                            BorderStyle::Dashed
                                        } else {
                                            BorderStyle::Solid
                                        },
                                    ));
                                } else if let Some(bg) = bg {
                                    window.paint_quad(fill(b, *bg).corner_radii(px(*radius)));
                                }
                                if Some(*rect) == submenu_bounds
                                    && let Some(hr) = hovered_item_rect
                                    && rect.contains(hr.x, hr.y)
                                {
                                    window.paint_quad(
                                        fill(hr.bounds(origin), hover_fill_color)
                                            .corner_radii(px(4.0)),
                                    );
                                }
                            }
                            DatabasePrim::Text { x, y, layout, clip } => {
                                let text_origin = point(px(*x), px(*y));
                                match clip {
                                    Some(clip) => window.with_local_paint_mask(
                                        ui::ContentMask {
                                            bounds: clip.bounds(origin),
                                        },
                                        |window| layout.paint(text_origin, window, cx),
                                    ),
                                    None => layout.paint(text_origin, window, cx),
                                }
                            }
                            DatabasePrim::Rich { x, y, layout, clip } => {
                                let text_origin = point(px(*x), px(*y));
                                match clip {
                                    Some(clip) => window.with_local_paint_mask(
                                        ui::ContentMask {
                                            bounds: clip.bounds(origin),
                                        },
                                        |window| {
                                            layout.paint_at(text_origin, &[], &[], None, window, cx)
                                        },
                                    ),
                                    None => {
                                        layout.paint_at(text_origin, &[], &[], None, window, cx)
                                    }
                                }
                            }
                            DatabasePrim::Icon { rect, icon, color } => {
                                icon.paint(rect.bounds(origin), *color, window, cx);
                            }
                            DatabasePrim::Chevron {
                                rect,
                                collapsed,
                                color,
                            } => {
                                let icon_name = if *collapsed {
                                    "ToggleRightIcon"
                                } else {
                                    "ToggleDownIcon"
                                };
                                let icon = blocksuite_editor::theme::IconPaint::named(icon_name);
                                icon.paint(rect.bounds(origin), *color, window, cx);
                            }
                        }
                    }
                },
            )
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(1.0))
            .h(px(1.0))
            .into_any_element(),
        );

        // Live InlineBoxPaint for the popover's text field (ColumnRename / SelectFilter / FilterValue).
        if let Some(input_rect) = overlay.text_input_rect
            && let Some(session) = self.database_input.as_ref()
            && session.target.is_popover_field()
        {
            let (font_size, font_weight) = self.popover_field_font(&session.target);
            let caret_alpha = self.caret_blink_alpha(self.now_ms(cx));
            out.extend(paint_inline_box_elements(
                &session.anchored.input,
                &session.scroll_x,
                &session.laid_cache,
                input_rect.translated(-dx, -dy),
                font_size,
                font_weight,
                &palette,
                caret_alpha,
                None,
                window,
            ));
        }

        if !overlay_snapshots.is_empty() {
            out.extend(ui::harness::snapshot_children(|markers| {
                for node in &overlay_snapshots {
                    let mut el = div()
                        .absolute()
                        .left(px(node.rect.x - dx))
                        .top(px(node.rect.y - dy))
                        .w(px(node.rect.w))
                        .h(px(node.rect.h))
                        .snapshot(
                            ui::snap_id!("overlay.database_popover.{}", node.suffix),
                            Some(ui::snap_id!("overlay.database_popover")),
                        );
                    if let Some(text) = &node.text {
                        el = el.snapshot_text(text.as_str());
                    }
                    if node.focused {
                        el = el.snapshot_focused(true);
                    }
                    markers.push(el.children(node.meta_marker()).into_any_element());
                }
            }));
        }

        out
    }
}

//! Desktop Page-mode thin viewport scrollbar (logical inline-end edge).
//!
//! Hidden in mobile mode (`FormFactor::Phone | FormFactor::Tablet`) to match native
//! mobile scrolling. On desktop Page viewports with `max_scroll > 0`, renders an `8px`
//! rounded translucent thumb along the logical end edge (right in LTR, left in RTL)
//! supporting direct thumb dragging and track page-jump clicks.

use ui::{AnyElement, Context, Direction, MouseButton, MouseDownEvent, div, prelude::*, px};

use crate::{
    block_flow::{FlowBlock, FlowKind, FormFactor, PAGE_SURFACE_ID},
    theme::Palette,
};

/// Interactive hit-target width of the scrollbar gutter in logical pixels (`>= 24px` hit target).
pub const SCROLLBAR_HIT_WIDTH: f32 = 24.0;
/// Visual width of the scrollbar thumb in logical pixels.
pub const SCROLLBAR_WIDTH: f32 = 8.0;
/// Inset of the visual thumb from the logical inline-end viewport edge in logical pixels.
pub const SCROLLBAR_EDGE_INSET: f32 = 2.0;
/// Top and bottom inset of the scrollbar track in logical pixels.
pub const SCROLLBAR_VERTICAL_INSET: f32 = 4.0;
/// Minimum thumb height in logical pixels so long documents stay easy to grab.
pub const SCROLLBAR_MIN_THUMB: f32 = 32.0;

/// Computed layout metrics for the desktop Page scrollbar in viewport-local coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarMetrics {
    /// Left edge of the `24px` interactive hit-target gutter.
    pub hit_x: f32,
    /// Width of the interactive hit-target gutter (`24px`).
    pub hit_w: f32,
    /// Left edge of the `8px` visual bar relative to `hit_x`.
    pub visual_offset_x: f32,
    /// Left edge of the `8px` visual bar in viewport-local coordinates.
    pub track_x: f32,
    pub track_y: f32,
    pub track_w: f32,
    pub track_h: f32,
    pub thumb_top: f32,
    pub thumb_height: f32,
    pub travel: f32,
}

impl ScrollbarMetrics {
    /// Compute scrollbar track and thumb geometry, returning `None` when hidden
    /// (mobile mode or non-scrollable content).
    pub fn compute(
        viewport_width: f32,
        viewport_height: f32,
        scroll_y: f32,
        max_scroll: f32,
        direction: Direction,
        mobile_mode: bool,
    ) -> Option<Self> {
        if mobile_mode
            || max_scroll <= 0.0
            || viewport_height <= 2.0 * SCROLLBAR_VERTICAL_INSET + 1.0
        {
            return None;
        }
        let track_h = (viewport_height - 2.0 * SCROLLBAR_VERTICAL_INSET).floor();
        let content_h = viewport_height + max_scroll;
        let min_thumb = SCROLLBAR_MIN_THUMB.min(track_h);
        let thumb_height = ((viewport_height / content_h) * track_h)
            .clamp(min_thumb, track_h)
            .round();
        let travel = (track_h - thumb_height).max(0.0);
        let ratio = (scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_top = (SCROLLBAR_VERTICAL_INSET + ratio * travel).round();
        let (hit_x, visual_offset_x, track_x) = match direction {
            Direction::Ltr => {
                let hx = (viewport_width - SCROLLBAR_HIT_WIDTH).round();
                let vo = (SCROLLBAR_HIT_WIDTH - SCROLLBAR_EDGE_INSET - SCROLLBAR_WIDTH).round();
                (hx, vo, hx + vo)
            }
            Direction::Rtl => {
                let vo = SCROLLBAR_EDGE_INSET.round();
                (0.0, vo, vo)
            }
        };
        Some(Self {
            hit_x,
            hit_w: SCROLLBAR_HIT_WIDTH,
            visual_offset_x,
            track_x,
            track_y: SCROLLBAR_VERTICAL_INSET,
            track_w: SCROLLBAR_WIDTH,
            track_h,
            thumb_top,
            thumb_height,
            travel,
        })
    }

    /// Map a viewport-local Y coordinate and grab offset within the thumb back to `scroll_y`.
    pub fn scroll_y_for_thumb_drag(
        &self,
        local_y: f32,
        grab_offset_y: f32,
        max_scroll: f32,
    ) -> f32 {
        if self.travel <= 0.0 || max_scroll <= 0.0 {
            return 0.0;
        }
        let top = (local_y - grab_offset_y - self.track_y).clamp(0.0, self.travel);
        ((top / self.travel) * max_scroll).clamp(0.0, max_scroll)
    }

    /// Compute the new `scroll_y` when clicking the track outside the thumb (page jump).
    pub fn scroll_y_for_track_click(
        &self,
        local_y: f32,
        current_scroll_y: f32,
        viewport_height: f32,
        max_scroll: f32,
    ) -> f32 {
        let step = (viewport_height * 0.9).max(32.0);
        let next = if local_y < self.thumb_top {
            current_scroll_y - step
        } else {
            current_scroll_y + step
        };
        next.clamp(0.0, max_scroll)
    }

    /// Whether `local_y` (relative to the page viewport top) hits the thumb.
    pub fn hits_thumb(&self, local_y: f32) -> bool {
        local_y >= self.thumb_top && local_y <= self.thumb_top + self.thumb_height
    }
}

/// Active scrollbar thumb drag session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarDrag {
    /// Distance from the thumb's top edge to the pointer grab point (logical px).
    pub grab_offset_y: f32,
}

/// Build the desktop Page-mode scrollbar element positioned at the viewport's logical end edge.
pub fn build_page_scrollbar<V: 'static>(
    metrics: ScrollbarMetrics,
    dragging: bool,
    palette: &Palette,
    on_down: impl Fn(&mut V, &MouseDownEvent, &mut ui::Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    let thumb_idle = palette
        .text_secondary
        .opacity(if dragging { 0.52 } else { 0.30 });
    let thumb_hover = palette.text_secondary.opacity(0.52);
    let track_hover = palette.hover.opacity(0.35);
    let thumb_offset = (metrics.thumb_top - metrics.track_y).max(0.0);

    div()
        .id("page-scrollbar")
        .group("page-scrollbar")
        .absolute()
        .left(px(metrics.hit_x))
        .top(px(metrics.track_y))
        .w(px(metrics.hit_w))
        .h(px(metrics.track_h))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, cx.listener(on_down))
        .snapshot(
            ui::snap_id!("overlay.page_scrollbar"),
            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
        )
        .child(
            div()
                .absolute()
                .left(px(metrics.visual_offset_x))
                .top(px(0.0))
                .w(px(metrics.track_w))
                .h(px(metrics.track_h))
                .rounded(px(SCROLLBAR_WIDTH * 0.5))
                .when(dragging, |el| el.bg(track_hover))
                .group_hover("page-scrollbar", move |s| s.bg(track_hover)),
        )
        .child(
            div()
                .absolute()
                .left(px(metrics.visual_offset_x))
                .top(px(thumb_offset))
                .w(px(metrics.track_w))
                .h(px(metrics.thumb_height))
                .rounded(px(SCROLLBAR_WIDTH * 0.5))
                .bg(thumb_idle)
                .group_hover("page-scrollbar", move |s| s.bg(thumb_hover))
                .snapshot(
                    ui::snap_id!("overlay.page_scrollbar.thumb"),
                    Some(ui::snap_id!("overlay.page_scrollbar")),
                ),
        )
        .into_any_element()
}

/// Active thumb drag state for a block's horizontal scrollbar (`affine:table`, `affine:database`,
/// or unwrapped `affine:code`).
#[derive(Clone, Debug, PartialEq)]
pub struct BlockHScrollDrag {
    pub block_id: String,
    pub start_pointer_x: f32,
    pub start_scroll_x: f32,
    pub track_travel: f32,
    pub max_scroll_x: f32,
}

/// Interactive hit-target height of a block's hover-revealed horizontal scrollbar gutter (`>= 24px`).
pub const HSCROLLBAR_HIT_HEIGHT: f32 = 24.0;
/// Idle visual height of a block's horizontal scrollbar thumb (expands to `8px` on hover).
pub const HSCROLLBAR_IDLE_HEIGHT: f32 = 4.0;
/// Hovered visual height of a block's horizontal scrollbar thumb.
pub const HSCROLLBAR_HOVER_HEIGHT: f32 = 8.0;
/// Minimum horizontal scrollbar thumb width in logical pixels.
pub const HSCROLLBAR_MIN_THUMB: f32 = 32.0;

/// Compute the world-space `24px` interactive hitbox rect and scroll metrics for the bottom
/// horizontal scrollbar of a wide `affine:table`, `affine:database`, or unwrapped `affine:code`
/// block.
pub(super) fn block_hscrollbar_world_rect(
    block: &crate::block_flow::FlowBlock,
) -> Option<(crate::block_flow::FlowRect, crate::block_flow::CodeScroll)> {
    if !matches!(
        block.body.kind,
        crate::block_flow::FlowKind::Table
            | crate::block_flow::FlowKind::Database
            | crate::block_flow::FlowKind::Code
    ) {
        return None;
    }
    let code = block.body.code_scroll?;
    if code.max_x <= 0.0 {
        return None;
    }
    let rect = block.rect();
    Some((
        crate::block_flow::FlowRect::new(
            rect.x + code.area.x,
            rect.y + code.area.bottom(),
            code.area.w,
            HSCROLLBAR_HIT_HEIGHT,
        ),
        code,
    ))
}

/// Build the horizontal scrollbar of a wide block. Only pointer hosts get a drag target.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_block_hscrollbar<V: super::OverlayHost>(
    block: &FlowBlock,
    local_rect: crate::block_flow::FlowRect,
    scroll_x: f32,
    max_x: f32,
    dragging: bool,
    interactive: bool,
    scale_factor: f32,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    if max_x <= 0.0 || local_rect.w <= 16.0 {
        return None;
    }
    let track_inset = 4.0_f32;
    let track_w = (local_rect.w - 2.0 * track_inset).max(8.0);
    let content_w = local_rect.w + max_x;
    let min_thumb = HSCROLLBAR_MIN_THUMB.min(track_w);
    let thumb_w = ((local_rect.w / content_w) * track_w).clamp(min_thumb, track_w);
    let travel = (track_w - thumb_w).max(0.0);
    let ratio = (scroll_x / max_x).clamp(0.0, 1.0);
    let thumb_pos = ratio * travel;
    let thumb_left = track_inset + crate::scroll::snap_device_pixel(thumb_pos, scale_factor);
    let thumb_idle = palette.text_secondary.opacity(0.35);
    let thumb_hover = palette.text_secondary.opacity(0.55);
    let initial_h = if dragging {
        HSCROLLBAR_HOVER_HEIGHT
    } else {
        HSCROLLBAR_IDLE_HEIGHT
    };
    let initial_bg = if dragging { thumb_hover } else { thumb_idle };
    let thumb = div()
        .absolute()
        .left(px(thumb_left))
        .top(px(2.0))
        .w(px(thumb_w))
        .h(px(initial_h))
        .rounded(px(initial_h * 0.5))
        .bg(initial_bg);
    let bar = div()
        .absolute()
        .left(px(local_rect.x))
        .top(px(local_rect.y))
        .w(px(local_rect.w));
    if !interactive {
        return Some(bar.h(px(initial_h + 2.0)).child(thumb).into_any_element());
    }
    let block_id = &block.block_id;
    let group_name: ui::SharedString = format!("hscroll-{block_id}").into();
    let bid = block_id.clone();
    let bar_left = local_rect.x;
    Some(
        bar.id(ui::SharedString::from(format!("hscrollbar-{block_id}")))
            .group(group_name.clone())
            .h(px(local_rect.h))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view: &mut V, ev: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    let pointer_x = f32::from(ev.position.x);
                    let click_x = pointer_x - bar_left - track_inset;
                    let on_thumb = click_x >= thumb_pos && click_x <= thumb_pos + thumb_w;
                    let start_scroll_x = if on_thumb {
                        scroll_x.clamp(0.0, max_x)
                    } else if travel > 0.0 {
                        (((click_x - thumb_w * 0.5) / travel).clamp(0.0, 1.0)) * max_x
                    } else {
                        0.0
                    };
                    view.dispatch_overlay(
                        super::OverlayEvent::StartBlockHScrollDrag {
                            block_id: bid.clone(),
                            pointer_x,
                            scroll_x: start_scroll_x,
                            track_travel: travel,
                            max_scroll_x: max_x,
                        },
                        w,
                        cx,
                    );
                }),
            )
            .snapshot(
                ui::snap_id!("{}.hscrollbar", block.snapshot_id()),
                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
            )
            .child(thumb.group_hover(group_name, move |s| {
                s.h(px(HSCROLLBAR_HOVER_HEIGHT))
                    .rounded(px(HSCROLLBAR_HOVER_HEIGHT * 0.5))
                    .bg(thumb_hover)
            }))
            .into_any_element(),
    )
}

/// Per-axis consumption outcome for horizontal block and docked-toolbar scroll routing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollCodeOutcome {
    /// Whether the horizontal delta was consumed by a code/table/database block or toolbar.
    pub consumed_x: bool,
    /// Whether the vertical delta was consumed by a contained overlay (e.g. docked keyboard panel).
    pub consumed_y: bool,
    /// Whether any visible scroll offset changed and requires a redraw.
    pub changed: bool,
}

impl super::Overlays {
    /// Show a code scrollbar in narrow panes and on touch hosts. Other scrollbars follow
    /// desktop pointer hover and drag.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_block_hscrollbar<V: super::OverlayHost>(
        &self,
        block: &FlowBlock,
        hovered: bool,
        scene: &super::OverlayScene<'_>,
        viewport: crate::block_flow::PageViewport,
        scale_factor: f32,
        palette: &Palette,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        let dragging = self
            .hscroll_drag
            .as_ref()
            .is_some_and(|d| d.block_id == block.block_id);
        let interactive = !scene.is_touch && scene.form_factor == FormFactor::Desktop;
        let show_at_rest =
            block.body.kind == FlowKind::Code && (!interactive || scene.window.0 < 600.0);
        let hovered_or_dragged =
            hovered || dragging || self.hscroll_hovered.as_deref() == Some(block.block_id.as_str());
        if !(show_at_rest || interactive && hovered_or_dragged) {
            return;
        }
        if let Some((bar_world, code)) = block_hscrollbar_world_rect(block)
            && viewport.intersects(&bar_world)
            && let Some(el) = build_block_hscrollbar(
                block,
                viewport.to_local(&bar_world),
                self.code_scroll_x_for(&block.block_id, code),
                code.max_x,
                interactive && dragging,
                interactive,
                scale_factor,
                palette,
                cx,
            )
        {
            elements.push(el);
        }
    }

    /// Whether a horizontal block scrollbar thumb drag is currently active.
    pub fn is_hscroll_dragging(&self) -> bool {
        self.hscroll_drag.is_some()
    }

    /// Begin dragging a block's horizontal scrollbar thumb (and apply any immediate track-click jump).
    pub(super) fn start_hscroll_drag(&mut self, drag: BlockHScrollDrag) {
        self.set_code_scroll_x(&drag.block_id, drag.start_scroll_x);
        self.hscroll_hovered = Some(drag.block_id.clone());
        self.hscroll_drag = Some(drag);
    }

    /// Update an active horizontal block scrollbar thumb drag on pointer move.
    /// Returns `Some(redraw)` when a drag was active (consuming the pointer move).
    pub(super) fn handle_hscroll_pointer_move(&mut self, x: f32, pressed: bool) -> Option<bool> {
        if !pressed {
            return self.hscroll_drag.take().map(|_| true);
        }
        let drag = self.hscroll_drag.as_ref()?;
        let next = if drag.track_travel > 0.0 {
            let dx = x - drag.start_pointer_x;
            (drag.start_scroll_x + (dx / drag.track_travel) * drag.max_scroll_x)
                .clamp(0.0, drag.max_scroll_x)
        } else {
            0.0
        };
        let block_id = drag.block_id.clone();
        self.set_code_scroll_x(&block_id, next);
        self.hscroll_hovered = Some(block_id);
        Some(true)
    }

    /// Finish any active horizontal block scrollbar thumb drag on pointer release.
    pub(super) fn end_hscroll_drag(&mut self) -> bool {
        self.hscroll_drag.take().is_some()
    }

    /// Resolve which wide block should keep its horizontal scrollbar revealed at `(world_x, world_y)`,
    /// covering both the block body and its full `24px` bottom scrollbar hitbox.
    pub(super) fn resolve_hscroll_hovered(
        &self,
        scene: &super::OverlayScene<'_>,
        world_x: f32,
        world_y: f32,
    ) -> Option<String> {
        if let Some(drag) = self.hscroll_drag.as_ref() {
            return Some(drag.block_id.clone());
        }
        crate::block_flow::FlowLayout::blocks_intersecting_y(
            scene.layout,
            world_y - HSCROLLBAR_HIT_HEIGHT,
            world_y,
        )
        .iter()
        .find(|b| {
            block_hscrollbar_world_rect(b).is_some_and(|(bar_world, _)| {
                b.rect().contains(world_x, world_y) || bar_world.contains(world_x, world_y)
            })
        })
        .map(|b| b.block_id.clone())
    }

    /// Set the horizontal scroll offset (clamped `>= 0.0`, unrounded subpixel `f32`) of a code,
    /// table, or database block directly.
    pub fn set_code_scroll_x(&mut self, block_id: &str, scroll_x: f32) {
        self.code_scroll
            .insert(block_id.to_string(), scroll_x.max(0.0));
    }

    /// Split-axis scroll router for docked keyboard toolbars and horizontally scrollable blocks
    /// (code, table, database).
    ///
    /// Horizontal deltas route to the block under `(x, y)` using subpixel [`crate::scroll::ScrollAxis`]
    /// without consuming `delta_y`, so diagonal gestures and edge overscroll still chain `delta_y`
    /// to the page.
    pub fn scroll_code_split(
        &mut self,
        scene: &super::OverlayScene<'_>,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
    ) -> ScrollCodeOutcome {
        if self.scroll_keyboard_toolbar_at(scene, x, y, delta_x, delta_y)
            || self.scroll_keyboard_tool_panel(scene, x, y, delta_y)
        {
            return ScrollCodeOutcome {
                consumed_x: true,
                consumed_y: true,
                changed: true,
            };
        }
        if delta_x == 0.0 {
            return ScrollCodeOutcome::default();
        }
        let (world_x, world_y) = scene.screen_to_world(x, y);
        for block in
            crate::block_flow::FlowLayout::blocks_intersecting_y(scene.layout, world_y, world_y)
        {
            let Some(code) = block.body.code_scroll else {
                continue;
            };
            if !block.rect().contains(world_x, world_y) {
                continue;
            }
            let current = self.code_scroll_x_for(&block.block_id, code);
            let mut axis = crate::scroll::ScrollAxis::new(current, code.max_x);
            let (consumed, _) = axis.scroll_by(delta_x);
            if consumed != 0.0 {
                self.code_scroll.insert(block.block_id.clone(), axis.offset);
                return ScrollCodeOutcome {
                    consumed_x: true,
                    consumed_y: false,
                    changed: true,
                };
            }
            return ScrollCodeOutcome::default();
        }
        ScrollCodeOutcome::default()
    }

    /// Scroll the unwrapped code, table, or database block under a screen-space point sideways.
    /// Returns whether any axis was consumed.
    pub fn scroll_code(
        &mut self,
        scene: &super::OverlayScene<'_>,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
    ) -> bool {
        let out = self.scroll_code_split(scene, x, y, delta_x, delta_y);
        out.consumed_x || out.consumed_y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollbar_visibility_and_logical_side() {
        // Hidden on mobile mode or when max_scroll == 0; visible on narrow desktop (e.g. 600px).
        let narrow_desktop =
            ScrollbarMetrics::compute(600.0, 748.0, 0.0, 1200.0, Direction::Ltr, false)
                .expect("600px desktop viewport must display scrollbar");
        assert_eq!(narrow_desktop.track_w, 8.0);
        assert_eq!(narrow_desktop.track_x, 590.0);
        assert_eq!(
            ScrollbarMetrics::compute(1280.0, 748.0, 0.0, 1200.0, Direction::Ltr, true),
            None
        );
        assert_eq!(
            ScrollbarMetrics::compute(1280.0, 748.0, 0.0, 0.0, Direction::Ltr, false),
            None
        );

        // LTR places the 8px bar at the right edge; RTL places it at the left edge.
        let ltr = ScrollbarMetrics::compute(1280.0, 748.0, 0.0, 1496.0, Direction::Ltr, false)
            .expect("desktop LTR scrollbar");
        assert_eq!(ltr.track_w, 8.0);
        assert_eq!(ltr.track_x, 1270.0);
        assert_eq!(ltr.thumb_top, SCROLLBAR_VERTICAL_INSET);
        assert!(ltr.thumb_height >= SCROLLBAR_MIN_THUMB);

        let rtl = ScrollbarMetrics::compute(1280.0, 748.0, 0.0, 1496.0, Direction::Rtl, false)
            .expect("desktop RTL scrollbar");
        assert_eq!(rtl.track_x, SCROLLBAR_EDGE_INSET);
        assert_eq!(rtl.thumb_height, ltr.thumb_height);
    }

    #[test]
    fn scrollbar_min_thumb_drag_and_track_jump() {
        let m = ScrollbarMetrics::compute(1280.0, 748.0, 0.0, 50_000.0, Direction::Ltr, false)
            .expect("very long page scrollbar");
        assert_eq!(m.thumb_height, SCROLLBAR_MIN_THUMB);

        // Dragging thumb to bottom reaches max_scroll.
        let at_bottom = m.scroll_y_for_thumb_drag(m.track_y + m.travel + 10.0, 10.0, 50_000.0);
        assert_eq!(at_bottom, 50_000.0);

        // Dragging thumb to top returns 0.
        let at_top = m.scroll_y_for_thumb_drag(m.track_y + 10.0, 10.0, 50_000.0);
        assert_eq!(at_top, 0.0);

        // Track click below thumb pages down; above thumb pages up.
        let paged_down = m.scroll_y_for_track_click(m.thumb_top + 200.0, 0.0, 748.0, 50_000.0);
        assert!((paged_down - (748.0_f32 * 0.9).round()).abs() <= 1.0);
        let m_mid =
            ScrollbarMetrics::compute(1280.0, 748.0, 10_000.0, 50_000.0, Direction::Ltr, false)
                .expect("mid-scroll scrollbar");
        let paged_up = m_mid.scroll_y_for_track_click(m_mid.track_y, 10_000.0, 748.0, 50_000.0);
        assert!((paged_up - (10_000.0_f32 - 748.0 * 0.9).round()).abs() <= 1.0);
    }

    #[test]
    fn scroll_code_split_and_hscroll_hover_match_full_scan_in_large_document() {
        use std::collections::BTreeSet;
        use std::rc::Rc;

        use blocksuite_playground_doc::read::PageSnapshot;
        use ui::{point, px};

        use crate::block_flow::{
            BlockBody, CodeScroll, FlowLayout, FlowRect, FlowStats, PageGeometry,
        };
        use crate::overlays::{OverlayScene, Overlays};

        let mut blocks = Vec::with_capacity(2000);
        for i in 0..2000 {
            let mut body = BlockBody::test_paragraph(752.0, 80.0);
            if i == 1000 {
                body.kind = FlowKind::Code;
                body.code_scroll = Some(CodeScroll {
                    area: FlowRect::new(20.0, 16.0, 712.0, 48.0),
                    max_x: 300.0,
                    initial_x: 0.0,
                });
            }
            blocks.push(FlowBlock {
                block_id: format!("b{i}"),
                is_title_block: false,
                x: 0.0,
                y: i as f32 * 100.0,
                has_gutter_chevron: false,
                args: Default::default(),
                body: Rc::new(body),
            });
        }
        let layout = Rc::new(FlowLayout {
            blocks,
            width: 752.0,
            height: 200_000.0,
            direction: Direction::Ltr,
            stats: FlowStats::default(),
            lookup: Default::default(),
        });
        let snapshot = PageSnapshot {
            doc_id: "scroll-doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let local_collapsed = BTreeSet::new();
        // Code block b1000 sits at world y 100_000..100_080; its code area bottom is at 100_064.
        let scroll_y = 99_900.0;
        let scene = OverlayScene {
            snapshot: &snapshot,
            surface_ref_owner: None,
            layout: &layout,
            geometry: PageGeometry {
                viewport_width: 1280.0,
                side_padding: 96.0,
                column_x: 100.0,
                column_width: 752.0,
            },
            window: (1280.0, 800.0),
            pane_origin: point(px(0.0), px(0.0)),
            bottom_inset: 0.0,
            bottom_toolbar_inset: 0.0,
            scroll_y,
            direction: Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            is_touch: false,
            focused_code_block: None,
            selected_code_block: None,
            selected_image_block: None,
            can_download_blobs: false,
            can_reload_attachment: false,
            selected_attachment_block: None,
            selected_bookmark_block: None,
            selected_embed_block: None,
            selected_callout_block: None,
            selected_latex_block: None,
            selection: None,
            selection_inside_callout: false,
            screen_transform: None,
            suppress_floating_format_buttons: false,
            page_readonly: false,
            local_collapsed: &local_collapsed,
            topbar_height: 52.0,
            audio_ui: None,
        };

        let mut overlays = Overlays::default();
        for (label, wx, wy, expected_hover, expected_consumed) in [
            ("inside code block", 100.0, 100_030.0, Some("b1000"), true),
            (
                "bottom 24px hscrollbar hitbox below block",
                100.0,
                100_084.0,
                Some("b1000"),
                false,
            ),
            (
                "below block and hitbox misses",
                100.0,
                100_089.0,
                None,
                false,
            ),
            ("neighboring paragraph misses", 100.0, 99_940.0, None, false),
        ] {
            assert_eq!(
                overlays.resolve_hscroll_hovered(&scene, wx, wy).as_deref(),
                expected_hover,
                "{label} hover"
            );
            let outcome =
                overlays.scroll_code_split(&scene, 100.0 + wx, 52.0 + wy - scroll_y, -20.0, 0.0);
            assert_eq!(outcome.consumed_x, expected_consumed, "{label} scroll");
        }
        assert_eq!(overlays.code_scroll_x("b1000"), 20.0);
    }
}

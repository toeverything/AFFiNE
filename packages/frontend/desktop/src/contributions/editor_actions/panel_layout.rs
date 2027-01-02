use std::{cell::Cell, rc::Rc};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use playground::{HostActionSurface, PlaygroundView};
use ui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Context, Display, Edges, Element,
    ElementId, FlexDirection, GlobalElementId, InspectorElementId, KeyDownEvent, LayoutId,
    Overflow, Pixels, Position, Style, WeakEntity, Window, div, point, prelude::*, px,
};

use super::{dismiss_anchored_panel_outside, focus_editor};
use crate::{
    DesktopShellView,
    workbench::{APP_TABS_HEIGHT, HEADER_HEIGHT},
};

/// The gap between the anchor and the panel, and the least distance of the panel from the
/// window edges for page and block surfaces.
const PANEL_GAP: f32 = 8.0;
const PANEL_MARGIN: f32 = 16.0;
/// Spacing and viewport insets for `HostActionSurface::EdgelessSelection`, aligned with
/// `right-start` / `left-start` placement and the bottom Edgeless creation toolbar reserve.
const EDGELESS_PANEL_OFFSET: f32 = 16.0;
const EDGELESS_PANEL_PADDING: f32 = 20.0;
const EDGELESS_TOOLBAR_RESERVE: f32 = 100.0;
const EDGELESS_MIN_COMFORT_HEIGHT: f32 = 60.0;
const EDGELESS_MIN_PANEL_HEIGHT: f32 = 24.0;
const EDGELESS_MIN_PANEL_WIDTH: f32 = 48.0;

fn panel_chrome_top(shell: &DesktopShellView) -> f32 {
    if shell.state.web_chrome {
        HEADER_HEIGHT
    } else {
        APP_TABS_HEIGHT + HEADER_HEIGHT
    }
}

/// The anchored panel of an editor action.
///
/// For `HostActionSurface::EdgelessSelection`, placement prefers `right-start` with a `16px`
/// offset from the selection anchor, flips to `left-start` when the right side overflows and
/// the left side has more room, reserves `100px` above the bottom edge for the Edgeless
/// creation toolbar with `20px` viewport padding, and shifts upward or scrolls inside
/// [`AnchoredPanelViewport`] when vertical space is tight.
///
/// Other surfaces place the panel below the anchor or above it when the window has less room
/// below than above, and toward the start edge when the anchor is in the end half of the
/// window. Outer shadows remain unclipped when the panel fits; when clamped,
/// [`AnchoredPanelViewport`] clips only the scrolling vertical bounds and wheel input scrolls
/// the panel without propagating to the editor below.
pub(crate) fn render_anchored_panel(
    shell: &mut DesktopShellView,
    (vp_w, vp_h): (f32, f32),
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    if let Some(pane) = shell.contributions.refocus.take()
        && let Some(editor) = shell.editor_host.pane_entity(pane)
    {
        focus_editor(&editor, window, cx);
    }
    let panel = shell.contributions.panel.as_ref()?;
    let id = panel.id;
    let surface = panel.surface;
    let pane_id = panel.target.pane_id;
    let shell_weak = cx.weak_entity();
    let pane_rendered = if vp_w < f32::from(crate::open_mode::SPLIT_BREAKPOINT) {
        shell
            .state
            .split
            .panes
            .get(shell.state.split.active_pane)
            .is_some_and(|pane| pane.id == pane_id)
    } else {
        shell
            .state
            .split
            .panes
            .iter()
            .any(|pane| pane.id == pane_id)
    };
    if !pane_rendered {
        let defer_shell = shell_weak.clone();
        cx.defer(move |cx| {
            let _ = defer_shell.update(cx, |shell, cx| {
                shell.close_anchored_panel(id, cx);
            });
        });
        return None;
    }
    let is_edgeless = surface == HostActionSurface::EdgelessSelection;
    let wheel_scroll = panel.scroll.clone();
    let max_width_cell = Rc::new(Cell::new(None));
    let max_height_cell = Rc::new(Cell::new(px(0.0)));
    let viewport = AnchoredPanelViewport {
        content: panel.view.clone().into_any_element(),
        scroll: panel.scroll.clone(),
        max_width: max_width_cell.clone(),
        max_height: max_height_cell.clone(),
    };
    let dismiss_shell = shell_weak.clone();
    let el = div()
        .id("anchored-panel")
        .flex()
        .flex_col()
        .occlude()
        .snapshot(
            ui::snap_id!("desktop.anchored_panel"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .track_focus(&panel.focus)
        .on_mouse_down_out(move |_, _, cx| {
            dismiss_anchored_panel_outside(&dismiss_shell, id, cx);
        })
        // Scroll events bubble after any inner view listener; if unhandled inside the panel,
        // drive the clamped viewport scroll and stop propagation so the editor stays still.
        .on_scroll(move |event, window, cx| {
            let mut current = wheel_scroll.get();
            if current.apply(wheel_delta(event, 0.0).1) {
                wheel_scroll.set(current);
                window.refresh();
            }
            cx.stop_propagation();
        })
        // An `Escape` that no view inside the panel took closes it.
        .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
            if shell.has_contributed_confirm() {
                return;
            }
            let keystroke = &event.keystroke;
            if keystroke.key == "escape" && keystroke.modifiers.number_of_modifiers() == 0 {
                shell.close_panel_to_editor(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(viewport);
    if is_edgeless {
        let mut el = el;
        el.style().max_size.height = Some(ui::relative(1.0).into());
        return Some(
            LiveEdgelessAnchoredPanel {
                child: Some(el.into_any_element()),
                editor: panel.editor.clone(),
                shell_weak,
                panel_id: id,
                max_width: max_width_cell,
                max_height: max_height_cell,
                placed_child: None,
            }
            .into_any_element(),
        );
    }
    let anchor = panel.anchor;
    let anchor_top = f32::from(anchor.origin.y);
    let anchor_bottom = anchor_top + f32::from(anchor.size.height);
    let anchor_start = f32::from(anchor.origin.x);
    let anchor_end = anchor_start + f32::from(anchor.size.width);
    let chrome_top = panel_chrome_top(shell);
    let safe_top = (chrome_top + PANEL_MARGIN).min((vp_h - PANEL_MARGIN).max(0.0));
    let safe_bottom = (vp_h - PANEL_MARGIN).max(safe_top);
    let space_below = (safe_bottom - (anchor_bottom + PANEL_GAP)).max(0.0);
    let space_above = (anchor_top - PANEL_GAP - safe_top).max(0.0);
    let (max_h, (place_below, edge_offset)) = if space_below >= space_above {
        let top = (anchor_bottom + PANEL_GAP).clamp(safe_top, safe_bottom);
        ((safe_bottom - top).max(0.0), (true, top))
    } else {
        let bottom = (anchor_top - PANEL_GAP).clamp(safe_top, safe_bottom);
        (
            (bottom - safe_top).max(0.0),
            (false, (vp_h - bottom).max(PANEL_MARGIN)),
        )
    };
    max_height_cell.set(px(max_h));
    let clamp =
        |value: f32, size: f32| value.clamp(PANEL_MARGIN, (size - PANEL_MARGIN).max(PANEL_MARGIN));
    let el = el.absolute();
    let el = if anchor_start <= vp_w / 2.0 {
        el.left(px(clamp(anchor_start, vp_w)))
    } else {
        el.right(px(clamp(vp_w - anchor_end, vp_w)))
    };
    let mut el = if place_below {
        el.top(px(edge_offset))
    } else {
        el.bottom(px(edge_offset))
    };
    el.style().max_size.height = Some(px(max_h).into());
    Some(el.into_any_element())
}

#[derive(Clone, Copy, Debug)]
struct EdgelessSafeBox {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct EdgelessPanelPlacement {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    max_height: f32,
}

/// Compute screen-space placement for an Edgeless selection anchored panel.
///
/// - When at least one horizontal side fits `panel_w`, docks to the inline-end side (`right-start`
///   in LTR, `left-start` in RTL) and flips to the opposite side if needed.
/// - When neither side fits `panel_w` (wide selection), falls back to vertical placement outside
///   the selection (`bottom-start`, then `top-start`) aligned to the selection's logical start edge
///   and clamped horizontally to `[safe.left, safe.right]`.
/// - When neither vertical side fits `panel_h` either (oversized selection covering both width and
///   height), clamps height and `max_height` into the larger vertical side (if at least
///   `EDGELESS_MIN_PANEL_HEIGHT`) or falls back inside the safe box while preserving vertical
///   scrollability inside [`AnchoredPanelViewport`].
fn compute_edgeless_panel_placement(
    safe: EdgelessSafeBox,
    anchor: Bounds<Pixels>,
    (measured_w, measured_h): (f32, f32),
    is_rtl: bool,
) -> EdgelessPanelPlacement {
    let max_w = (safe.right - safe.left).max(0.0);
    let max_h = (safe.bottom - safe.top).max(0.0);
    let panel_w = measured_w.min(max_w);
    let panel_h = measured_h.min(max_h);

    let anchor_top = f32::from(anchor.origin.y);
    let anchor_bottom = anchor_top + f32::from(anchor.size.height);
    let anchor_start = f32::from(anchor.origin.x);
    let anchor_end = anchor_start + f32::from(anchor.size.width);

    let right_x = anchor_end + EDGELESS_PANEL_OFFSET;
    let left_x = anchor_start - EDGELESS_PANEL_OFFSET - panel_w;
    let space_right = (safe.right - right_x).max(0.0);
    let space_left = (anchor_start - EDGELESS_PANEL_OFFSET - safe.left).max(0.0);
    let fits_right = space_right >= panel_w;
    let fits_left = space_left >= panel_w;

    if fits_right || fits_left {
        let raw_x = if is_rtl {
            if fits_left { left_x } else { right_x }
        } else if fits_right {
            right_x
        } else {
            left_x
        };
        let x = raw_x.clamp(safe.left, (safe.right - panel_w).max(safe.left));
        let y = if anchor_top + panel_h <= safe.bottom {
            anchor_top.clamp(safe.top, (safe.bottom - panel_h).max(safe.top))
        } else if anchor_bottom - panel_h >= safe.top {
            (anchor_bottom - panel_h).clamp(safe.top, (safe.bottom - panel_h).max(safe.top))
        } else {
            anchor_top.clamp(safe.top, (safe.bottom - panel_h).max(safe.top))
        };
        return EdgelessPanelPlacement {
            x,
            y,
            width: panel_w,
            height: panel_h,
            max_height: max_h,
        };
    }

    // Wide selection: neither horizontal side fits `panel_w`, so fall back to vertical edges.
    let raw_x = if is_rtl {
        anchor_end - panel_w
    } else {
        anchor_start
    };
    let x = raw_x.clamp(safe.left, (safe.right - panel_w).max(safe.left));
    let below_y = anchor_bottom + EDGELESS_PANEL_OFFSET;
    let space_below = (safe.bottom - below_y).max(0.0);
    let space_above = (anchor_top - EDGELESS_PANEL_OFFSET - safe.top).max(0.0);

    if below_y + panel_h <= safe.bottom {
        let y = below_y.clamp(safe.top, (safe.bottom - panel_h).max(safe.top));
        return EdgelessPanelPlacement {
            x,
            y,
            width: panel_w,
            height: panel_h,
            max_height: max_h,
        };
    }
    if anchor_top - EDGELESS_PANEL_OFFSET - panel_h >= safe.top {
        let y = (anchor_top - EDGELESS_PANEL_OFFSET - panel_h)
            .clamp(safe.top, (safe.bottom - panel_h).max(safe.top));
        return EdgelessPanelPlacement {
            x,
            y,
            width: panel_w,
            height: panel_h,
            max_height: max_h,
        };
    }

    // Oversized selection: neither vertical side fits the full panel height.
    let best_vertical = space_below.max(space_above).floor();
    if best_vertical >= EDGELESS_MIN_PANEL_HEIGHT {
        let clamped_h = best_vertical.min(max_h);
        let y = if space_below >= space_above {
            below_y.clamp(safe.top, (safe.bottom - clamped_h).max(safe.top))
        } else {
            (anchor_top - EDGELESS_PANEL_OFFSET - clamped_h)
                .clamp(safe.top, (safe.bottom - clamped_h).max(safe.top))
        };
        return EdgelessPanelPlacement {
            x,
            y,
            width: panel_w,
            height: clamped_h,
            max_height: clamped_h,
        };
    }

    // Safe-box fallback when the selection fills almost the entire viewport vertically too.
    let y = if space_below >= space_above {
        (safe.bottom - panel_h).max(safe.top)
    } else {
        safe.top
    };
    EdgelessPanelPlacement {
        x,
        y,
        width: panel_w,
        height: panel_h,
        max_height: max_h,
    }
}

/// Defers `HostActionSurface::EdgelessSelection` bounds lookup and popover layout to `prepaint`
/// so the target pane's `embedded_rect_probe` has already updated its live canvas rectangle on
/// the same frame (e.g. when sidebars toggle, split dividers drag, or the window resizes).
struct LiveEdgelessAnchoredPanel {
    child: Option<AnyElement>,
    editor: WeakEntity<PlaygroundView>,
    shell_weak: WeakEntity<DesktopShellView>,
    panel_id: u64,
    max_width: Rc<Cell<Option<Pixels>>>,
    max_height: Rc<Cell<Pixels>>,
    placed_child: Option<AnyElement>,
}

impl Element for LiveEdgelessAnchoredPanel {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: Position::Absolute,
            display: Display::Flex,
            inset: Edges::all(px(0.0).into()),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((canvas_rect, live_anchor, bottom_bar_top)) = self
            .editor
            .upgrade()
            .and_then(|ed| ed.read(cx).edgeless_selection_panel_bounds(window))
        else {
            let defer_shell = self.shell_weak.clone();
            let id = self.panel_id;
            cx.defer(move |cx| {
                let _ = defer_shell.update(cx, |shell, cx| {
                    shell.close_anchored_panel(id, cx);
                });
            });
            return;
        };
        let Some(child) = self.child.take() else {
            return;
        };
        let canvas_left = f32::from(canvas_rect.origin.x);
        let canvas_top = f32::from(canvas_rect.origin.y);
        let canvas_right = canvas_left + f32::from(canvas_rect.size.width);
        let canvas_bottom = canvas_top + f32::from(canvas_rect.size.height);
        let toolbar_ceiling = bottom_bar_top
            .map_or(canvas_bottom - EDGELESS_TOOLBAR_RESERVE, |bar_top| {
                (bar_top - PANEL_GAP).min(canvas_bottom - EDGELESS_TOOLBAR_RESERVE)
            })
            .max(canvas_top);
        let mut safe_top = (canvas_top + EDGELESS_PANEL_PADDING).min(toolbar_ceiling);
        let mut safe_bottom = (toolbar_ceiling - EDGELESS_PANEL_PADDING).max(safe_top);
        if safe_bottom - safe_top < EDGELESS_MIN_COMFORT_HEIGHT {
            let tight_ceiling = bottom_bar_top
                .map_or(canvas_bottom, |bar_top| bar_top - PANEL_GAP)
                .max(canvas_top);
            safe_top = (canvas_top + PANEL_GAP).min(tight_ceiling);
            safe_bottom = tight_ceiling.max(safe_top);
        }
        let safe_left = (canvas_left + EDGELESS_PANEL_PADDING).min(canvas_right);
        let safe_right = (canvas_right - EDGELESS_PANEL_PADDING).max(safe_left);
        let max_w = (safe_right - safe_left).max(0.0).floor();
        let max_h = (safe_bottom - safe_top).max(0.0).floor();
        if max_h < EDGELESS_MIN_PANEL_HEIGHT || max_w < EDGELESS_MIN_PANEL_WIDTH {
            let defer_shell = self.shell_weak.clone();
            let id = self.panel_id;
            cx.defer(move |cx| {
                let _ = defer_shell.update(cx, |shell, cx| {
                    shell.close_anchored_panel(id, cx);
                });
            });
            return;
        }
        self.max_width.set(Some(px(max_w)));
        self.max_height.set(px(max_h));

        let mut child = child;
        let mut measured = child.layout_as_root(
            ui::size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
            window,
            cx,
        );
        let clamped_w = f32::from(measured.width).ceil().min(max_w);
        let clamped_h = f32::from(measured.height).ceil().min(max_h);
        if (clamped_w - f32::from(measured.width)).abs() > 0.01
            || (clamped_h - f32::from(measured.height)).abs() > 0.01
        {
            let avail_h = if f32::from(measured.height).ceil() > max_h {
                AvailableSpace::Definite(px(clamped_h))
            } else {
                AvailableSpace::MaxContent
            };
            measured = child.layout_as_root(
                ui::size(AvailableSpace::Definite(px(clamped_w)), avail_h),
                window,
                cx,
            );
        }

        let panel_w = f32::from(measured.width).ceil().min(max_w);
        let panel_h = f32::from(measured.height).ceil().min(max_h);
        let placement = compute_edgeless_panel_placement(
            EdgelessSafeBox {
                left: safe_left,
                right: safe_right,
                top: safe_top,
                bottom: safe_bottom,
            },
            live_anchor,
            (panel_w, panel_h),
            window.layout_direction().is_rtl(),
        );
        if (placement.max_height - max_h).abs() > 0.01 {
            self.max_height.set(px(placement.max_height));
        }
        if (placement.width - f32::from(measured.width)).abs() > 0.01
            || (placement.height - f32::from(measured.height)).abs() > 0.01
            || (placement.max_height - max_h).abs() > 0.01
        {
            child.layout_as_root(
                ui::size(
                    AvailableSpace::Definite(px(placement.width)),
                    AvailableSpace::Definite(px(placement.height)),
                ),
                window,
                cx,
            );
        }
        let window_origin = point(
            (bounds.origin.x + px(placement.x)).round(),
            (bounds.origin.y + px(placement.y)).round(),
        );
        child.prepaint_at(window_origin, window, cx);
        self.placed_child = Some(child);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = self.placed_child.as_mut() {
            child.paint(window, cx);
        }
    }
}

/// Measures a contributed anchored panel at its natural vertical height while capping the shell
/// box at `max_height`. Leaves painting unclipped when the panel fits (so outer shadows render
/// intact) and applies a vertical scroll mask only when content exceeds `max_height`.
struct AnchoredPanelViewport {
    content: AnyElement,
    scroll: Rc<Cell<ScrollAxis>>,
    max_width: Rc<Cell<Option<Pixels>>>,
    max_height: Rc<Cell<Pixels>>,
}

impl Element for AnchoredPanelViewport {
    type RequestLayoutState = LayoutId;
    type PrepaintState = Option<ContentMask<Pixels>>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutId) {
        let child_layout = self.content.request_layout(window, cx);
        let mut style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            flex_shrink: 1.0,
            ..Default::default()
        };
        if let Some(max_w) = self.max_width.get() {
            style.min_size.width = px(0.0).into();
            style.max_size.width = max_w.into();
        }
        style.min_size.height = px(0.0).into();
        style.max_size.height = self.max_height.get().into();
        style.overflow.y = Overflow::Scroll;
        let layout_id = window.request_layout(style, [child_layout], cx);
        (layout_id, child_layout)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child_layout: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<ContentMask<Pixels>> {
        let content_bounds = window.layout_bounds(*child_layout);
        let max_scroll = f32::from(content_bounds.size.height - bounds.size.height).max(0.0);
        let overflows_x = f32::from(content_bounds.size.width - bounds.size.width) > 0.5;
        let axis = ScrollAxis::new(self.scroll.get().offset, max_scroll);
        self.scroll.set(axis);
        if max_scroll <= 0.5 && !overflows_x {
            self.content.prepaint(window, cx);
            return None;
        }
        let parent_mask = window.content_mask().bounds;
        let left = if overflows_x {
            parent_mask.origin.x.max(bounds.origin.x)
        } else {
            parent_mask.origin.x
        };
        let right = if overflows_x {
            parent_mask.bottom_right().x.min(bounds.right())
        } else {
            parent_mask.bottom_right().x
        };
        let top = if max_scroll > 0.5 {
            parent_mask.origin.y.max(bounds.origin.y)
        } else {
            parent_mask.origin.y
        };
        let bottom = if max_scroll > 0.5 {
            parent_mask.bottom_right().y.min(bounds.bottom())
        } else {
            parent_mask.bottom_right().y
        };
        let clip = ContentMask {
            bounds: Bounds::from_corners(point(left, top), point(right.max(left), bottom.max(top))),
        };
        window.with_content_mask(Some(clip), |window| {
            window.with_element_offset(point(px(0.0), px(-axis.offset)), |window| {
                self.content.prepaint(window, cx);
            });
        });
        Some(clip)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut LayoutId,
        clip: &mut Option<ContentMask<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(mask) = *clip {
            window.with_content_mask(Some(mask), |window| {
                self.content.paint(window, cx);
            });
        } else {
            self.content.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), ui::size(px(w), px(h)))
    }

    #[test]
    fn edgeless_panel_placement_handles_side_dock_wide_vertical_fallback_and_oversized_clamp() {
        let safe = EdgelessSafeBox {
            left: 20.0,
            right: 980.0,
            top: 80.0,
            bottom: 680.0,
        };
        let panel = (300.0, 200.0);

        struct Case {
            name: &'static str,
            anchor: Bounds<Pixels>,
            panel: (f32, f32),
            is_rtl: bool,
            expected_x: f32,
            expected_y: f32,
            expected_h: f32,
            expect_scroll_clamp: bool,
        }

        let cases = [
            Case {
                name: "ltr_side_right_start",
                anchor: rect(200.0, 180.0, 180.0, 100.0),
                panel,
                is_rtl: false,
                expected_x: 380.0 + EDGELESS_PANEL_OFFSET,
                expected_y: 180.0,
                expected_h: 200.0,
                expect_scroll_clamp: false,
            },
            Case {
                name: "ltr_side_flip_left_start",
                anchor: rect(680.0, 180.0, 220.0, 100.0),
                panel,
                is_rtl: false,
                expected_x: 680.0 - EDGELESS_PANEL_OFFSET - 300.0,
                expected_y: 180.0,
                expected_h: 200.0,
                expect_scroll_clamp: false,
            },
            Case {
                name: "rtl_side_left_start",
                anchor: rect(520.0, 180.0, 180.0, 100.0),
                panel,
                is_rtl: true,
                expected_x: 520.0 - EDGELESS_PANEL_OFFSET - 300.0,
                expected_y: 180.0,
                expected_h: 200.0,
                expect_scroll_clamp: false,
            },
            Case {
                name: "ltr_wide_selection_bottom_start",
                anchor: rect(120.0, 140.0, 760.0, 120.0),
                panel,
                is_rtl: false,
                expected_x: 120.0,
                expected_y: 260.0 + EDGELESS_PANEL_OFFSET,
                expected_h: 200.0,
                expect_scroll_clamp: false,
            },
            Case {
                name: "rtl_wide_selection_bottom_start",
                anchor: rect(120.0, 140.0, 760.0, 120.0),
                panel,
                is_rtl: true,
                expected_x: 880.0 - 300.0,
                expected_y: 260.0 + EDGELESS_PANEL_OFFSET,
                expected_h: 200.0,
                expect_scroll_clamp: false,
            },
            Case {
                name: "ltr_wide_bottom_hugging_top_start",
                anchor: rect(120.0, 500.0, 760.0, 140.0),
                panel,
                is_rtl: false,
                expected_x: 120.0,
                expected_y: 500.0 - EDGELESS_PANEL_OFFSET - 200.0,
                expected_h: 200.0,
                expect_scroll_clamp: false,
            },
            Case {
                name: "oversized_four_sides_tight_clamps_to_larger_vertical_side",
                anchor: rect(120.0, 160.0, 760.0, 360.0),
                panel: (300.0, 260.0),
                is_rtl: false,
                expected_x: 120.0,
                expected_y: 520.0 + EDGELESS_PANEL_OFFSET,
                expected_h: 680.0 - (520.0 + EDGELESS_PANEL_OFFSET),
                expect_scroll_clamp: true,
            },
            Case {
                name: "oversized_full_viewport_falls_back_inside_safe_box",
                anchor: rect(10.0, 75.0, 980.0, 610.0),
                panel: (300.0, 260.0),
                is_rtl: false,
                expected_x: safe.left,
                expected_y: safe.bottom - 260.0,
                expected_h: 260.0,
                expect_scroll_clamp: false,
            },
        ];

        for case in cases {
            let p = compute_edgeless_panel_placement(safe, case.anchor, case.panel, case.is_rtl);
            assert!(
                (p.x - case.expected_x).abs() <= 0.5,
                "{}: expected x={}, got {:?}",
                case.name,
                case.expected_x,
                p
            );
            assert!(
                (p.y - case.expected_y).abs() <= 0.5,
                "{}: expected y={}, got {:?}",
                case.name,
                case.expected_y,
                p
            );
            assert!(
                (p.height - case.expected_h).abs() <= 0.5,
                "{}: expected height={}, got {:?}",
                case.name,
                case.expected_h,
                p
            );
            assert!(
                p.x >= safe.left - 0.5 && p.x + p.width <= safe.right + 0.5,
                "{}: x out of safe [{}, {}]: {:?}",
                case.name,
                safe.left,
                safe.right,
                p
            );
            assert!(
                p.y >= safe.top - 0.5 && p.y + p.height <= safe.bottom + 0.5,
                "{}: y out of safe [{}, {}]: {:?}",
                case.name,
                safe.top,
                safe.bottom,
                p
            );
            if case.expect_scroll_clamp {
                assert!(
                    p.max_height < case.panel.1 && p.max_height >= EDGELESS_MIN_PANEL_HEIGHT,
                    "{}: expected clamped scrollable max_height < {}, got {:?}",
                    case.name,
                    case.panel.1,
                    p
                );
            }
        }
    }
}

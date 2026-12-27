use std::{cell::Cell, rc::Rc};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use playground::{HostActionSurface, PlaygroundView};
use ui::{
    AnyElement, App, Bounds, ContentMask, Context, Display, Edges, Element, ElementId,
    FlexDirection, GlobalElementId, InspectorElementId, KeyDownEvent, LayoutId, Overflow, Pixels,
    Position, Style, WeakEntity, Window, div, point, prelude::*, px,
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
        return Some(
            LiveEdgelessAnchoredPanel {
                child: Some(el.into_any_element()),
                editor: panel.editor.clone(),
                shell_weak,
                panel_id: id,
                max_width: max_width_cell,
                max_height: max_height_cell,
                popover: None,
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
    popover: Option<AnyElement>,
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
        let max_w = (safe_right - safe_left).max(0.0);
        let max_h = (safe_bottom - safe_top).max(0.0);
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

        let anchor_top = f32::from(live_anchor.origin.y);
        let anchor_bottom = anchor_top + f32::from(live_anchor.size.height);
        let anchor_start = f32::from(live_anchor.origin.x);
        let anchor_end = anchor_start + f32::from(live_anchor.size.width);
        let space_right = (safe_right - (anchor_end + EDGELESS_PANEL_OFFSET)).max(0.0);
        let space_left = (anchor_start - EDGELESS_PANEL_OFFSET - safe_left).max(0.0);
        let mut popover = ui_kit::measured_popover(child, move |measured| {
            let panel_w = f32::from(measured.width).min(max_w);
            let panel_h = f32::from(measured.height).min(max_h);
            let right_x = anchor_end + EDGELESS_PANEL_OFFSET;
            let left_x = anchor_start - EDGELESS_PANEL_OFFSET - panel_w;
            let raw_x = if right_x + panel_w <= safe_right || space_right >= space_left {
                right_x
            } else {
                left_x
            };
            let x = raw_x.clamp(safe_left, (safe_right - panel_w).max(safe_left));
            let y = if anchor_top + panel_h <= safe_bottom {
                anchor_top.clamp(safe_top, (safe_bottom - panel_h).max(safe_top))
            } else if anchor_bottom - panel_h >= safe_top {
                (anchor_bottom - panel_h).clamp(safe_top, (safe_bottom - panel_h).max(safe_top))
            } else {
                anchor_top.clamp(safe_top, (safe_bottom - panel_h).max(safe_top))
            };
            Some(Bounds::new(
                point(px(x), px(y)),
                ui::size(px(panel_w), px(panel_h)),
            ))
        })
        .max_width(px(max_w))
        .max_height(px(max_h))
        .into_any_element();
        popover.layout_as_root(bounds.size.into(), window, cx);
        popover.prepaint_at(bounds.origin, window, cx);
        self.popover = Some(popover);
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
        if let Some(popover) = self.popover.as_mut() {
            popover.paint(window, cx);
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
            ..Default::default()
        };
        if let Some(max_w) = self.max_width.get() {
            style.min_size.width = px(0.0).into();
            style.max_size.width = max_w.into();
        }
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

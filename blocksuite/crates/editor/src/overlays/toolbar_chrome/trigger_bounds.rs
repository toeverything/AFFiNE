//! Frame-scoped prepaint trigger bounds probes (`TriggerBounds`) and measured popover
//! hit-shield state (`MeasuredOverlayRect`).
//!
//! Each trigger button wrapped via [`TriggerBounds::probe`] registers an identity-isolated
//! `Rc<Cell<Option<FlowRect>>>` for the current frame. During `prepaint`—before sibling
//! `ui_kit::MeasuredPopover` elements run later in the same frame—the probe writes the exact
//! laid-out, optionally clipped pane-local trigger rectangle into the cell.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use ui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Point, Window, div, prelude::*,
};

use crate::block_flow::FlowRect;

type ToolbarValue<T> = Rc<Cell<Option<T>>>;

/// Button bounds and scroll positions belong to the mounted editor.
#[derive(Default)]
pub(in crate::overlays) struct ToolbarBounds {
    elements: HashMap<&'static str, ToolbarValue<FlowRect>>,
    pub(in crate::overlays) scroll: RefCell<HashMap<&'static str, ToolbarValue<f32>>>,
}

impl ToolbarBounds {
    pub(in crate::overlays) fn measure(&mut self, id: &'static str, open: bool) -> AnyElement {
        let slot = self.elements.entry(id).or_default().clone();
        ui::canvas(
            move |bounds, window, _| {
                let rect = FlowRect::new(
                    bounds.origin.x.into(),
                    bounds.origin.y.into(),
                    bounds.size.width.into(),
                    bounds.size.height.into(),
                );
                if slot.replace(Some(rect)) != Some(rect) && open {
                    window.refresh();
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    pub(in crate::overlays) fn button(
        &mut self,
        id: &'static str,
        open: bool,
        button: AnyElement,
    ) -> AnyElement {
        div()
            .relative()
            .flex_none()
            .child(button)
            .child(self.measure(id, open))
            .into_any_element()
    }

    pub(in crate::overlays) fn anchor(
        &self,
        bar: &'static str,
        button: &'static str,
        rect: FlowRect,
    ) -> FlowRect {
        let measured = self
            .elements
            .get(bar)
            .and_then(|b| b.get())
            .zip(self.elements.get(button).and_then(|b| b.get()));
        measured.map_or(rect, |(root, child)| {
            // The probe fills the inside of the toolbar's symmetric border.
            // Its center coincides with the center of the placed outer box.
            child.translated(
                (rect.x - root.x) + (rect.w - root.w) * 0.5,
                (rect.y - root.y) + (rect.h - root.h) * 0.5,
            )
        })
    }
}

/// Identity of a live trigger button whose pane-local bounds are reported during `prepaint`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TriggerKey {
    /// Active Note code block `⋮` More trigger button for `block_id`.
    ActiveNoteCodeMore(String),
    /// Block or inline floating toolbar trigger button `(toolbar_id, button_id)`.
    ToolbarButton(&'static str, &'static str),
}

/// Frame-scoped prepaint measurement state for a `ui_kit::MeasuredPopover`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum MeasuredOverlayRect {
    /// Popover is open before frame 1 `prepaint` has run (`shields_point` fails closed).
    Pending,
    /// Popover rendered at an exact pane-local rectangle (`shields_point` shields only this box).
    Visible(FlowRect),
    /// Closed, or suppressed during `prepaint` because its trigger was clipped out (zero shield).
    #[default]
    Hidden,
}

impl MeasuredOverlayRect {
    pub(crate) fn rect(self) -> Option<FlowRect> {
        match self {
            Self::Visible(rect) => Some(rect),
            Self::Pending | Self::Hidden => None,
        }
    }

    pub(crate) fn shields_point(self, x: f32, y: f32) -> bool {
        match self {
            Self::Pending => true,
            Self::Visible(rect) => rect.contains(x, y),
            Self::Hidden => false,
        }
    }

    pub(crate) fn is_hidden(self) -> bool {
        matches!(self, Self::Hidden)
    }
}

/// Intersection of two pane-local rectangles, or `None` when disjoint or empty.
pub(crate) fn intersect_flow_rect(a: FlowRect, b: FlowRect) -> Option<FlowRect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    (x1 > x0 && y1 > y0).then(|| FlowRect::new(x0, y0, x1 - x0, y1 - y0))
}

/// True when two rectangles have positive-area overlap.
pub(crate) fn rect_intersects(a: FlowRect, b: FlowRect) -> bool {
    a.bottom() > b.y && a.y < b.bottom() && a.right() > b.x && a.x < b.right()
}

/// Identity-keyed frame-scoped registry of live trigger bounds probes.
#[derive(Default)]
pub(crate) struct TriggerBounds {
    slots: RefCell<HashMap<TriggerKey, Rc<Cell<Option<FlowRect>>>>>,
}

impl TriggerBounds {
    /// Wrap `child` in a transparent prepaint bounds probe registered under `key` for this frame.
    ///
    /// Replaces any prior slot for `key` with a fresh `None` cell so unmounted or skipped frames
    /// never leave stale rectangles behind.
    pub(crate) fn probe(
        &self,
        key: TriggerKey,
        pane_origin: Point<Pixels>,
        clip_pane: Option<FlowRect>,
        child: AnyElement,
    ) -> AnyElement {
        let slot = Rc::new(Cell::new(None));
        self.slots.borrow_mut().insert(key, Rc::clone(&slot));
        TriggerBoundsProbe {
            child,
            pane_origin: (f32::from(pane_origin.x), f32::from(pane_origin.y)),
            clip_pane,
            slot,
        }
        .into_any_element()
    }

    /// Take the current frame's probe slot for `key`, removing it from the frame registry.
    pub(crate) fn take(&self, key: &TriggerKey) -> Option<Rc<Cell<Option<FlowRect>>>> {
        self.slots.borrow_mut().remove(key)
    }

    /// Drop every unconsumed trigger slot at the end of a frame or on overlay reset.
    pub(crate) fn clear(&self) {
        self.slots.borrow_mut().clear();
    }
}

struct TriggerBoundsProbe {
    child: AnyElement,
    pane_origin: (f32, f32),
    clip_pane: Option<FlowRect>,
    slot: Rc<Cell<Option<FlowRect>>>,
}

impl Element for TriggerBoundsProbe {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let visible = bounds.intersect(&window.content_mask().bounds);
        let raw = FlowRect::new(
            f32::from(visible.origin.x) - self.pane_origin.0,
            f32::from(visible.origin.y) - self.pane_origin.1,
            f32::from(visible.size.width),
            f32::from(visible.size.height),
        );
        let clipped = if raw.w <= 0.0 || raw.h <= 0.0 {
            None
        } else {
            match self.clip_pane {
                Some(clip) => intersect_flow_rect(raw, clip),
                None => Some(raw),
            }
        };
        self.slot.set(clipped);
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use ui::{IntoElement, div, point, px};

    use super::*;

    #[test]
    fn trigger_bounds_isolates_distinct_keys_and_clears_unmounted_slots() {
        let bounds = TriggerBounds::default();
        let key_a = TriggerKey::ActiveNoteCodeMore("code-a".into());
        let key_b = TriggerKey::ToolbarButton("bookmark", "bm-tb-more");
        let _ = bounds.probe(
            key_a.clone(),
            point(px(0.0), px(0.0)),
            None,
            div().into_any_element(),
        );
        let _ = bounds.probe(
            key_b.clone(),
            point(px(0.0), px(0.0)),
            None,
            div().into_any_element(),
        );
        let slot_a = bounds.take(&key_a).expect("slot a");
        let slot_b = bounds.take(&key_b).expect("slot b");
        slot_a.set(Some(FlowRect::new(10.0, 20.0, 24.0, 24.0)));
        slot_b.set(Some(FlowRect::new(100.0, 200.0, 28.0, 28.0)));
        assert_eq!(slot_a.get(), Some(FlowRect::new(10.0, 20.0, 24.0, 24.0)));
        assert_eq!(slot_b.get(), Some(FlowRect::new(100.0, 200.0, 28.0, 28.0)));
        assert!(bounds.take(&key_a).is_none());

        let _ = bounds.probe(
            key_a.clone(),
            point(px(0.0), px(0.0)),
            None,
            div().into_any_element(),
        );
        bounds.clear();
        assert!(bounds.take(&key_a).is_none());
    }

    #[test]
    fn measured_overlay_rect_fails_closed_when_pending_and_never_shields_when_hidden() {
        assert!(MeasuredOverlayRect::Pending.shields_point(0.0, 0.0));
        assert!(MeasuredOverlayRect::Pending.shields_point(9999.0, 9999.0));
        assert!(!MeasuredOverlayRect::Hidden.shields_point(0.0, 0.0));
        assert!(!MeasuredOverlayRect::Hidden.shields_point(15.0, 15.0));
        assert!(MeasuredOverlayRect::Hidden.is_hidden());
        let visible = MeasuredOverlayRect::Visible(FlowRect::new(10.0, 20.0, 100.0, 40.0));
        assert!(visible.shields_point(50.0, 30.0));
        assert!(!visible.shields_point(5.0, 30.0));
    }

    #[test]
    fn trigger_bounds_probe_clips_against_window_content_mask_in_rtl() {
        use ui::{Application, HeadlessPlatform, Render, WindowOptions, prelude::*, size};

        struct ProbeHarness {
            bounds: TriggerBounds,
            key_inside: TriggerKey,
            key_outside: TriggerKey,
            inside_slot: Cell<Option<Rc<Cell<Option<FlowRect>>>>>,
            outside_slot: Cell<Option<Rc<Cell<Option<FlowRect>>>>>,
        }

        impl Render for ProbeHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut ui::Context<Self>,
            ) -> impl IntoElement {
                let inside = self.bounds.probe(
                    self.key_inside.clone(),
                    point(px(0.0), px(0.0)),
                    None,
                    div().flex_none().w(px(60.0)).h(px(24.0)).into_any_element(),
                );
                let outside = self.bounds.probe(
                    self.key_outside.clone(),
                    point(px(0.0), px(0.0)),
                    None,
                    div().flex_none().w(px(60.0)).h(px(24.0)).into_any_element(),
                );
                self.inside_slot.set(self.bounds.take(&self.key_inside));
                self.outside_slot.set(self.bounds.take(&self.key_outside));
                // RTL bar: pinned 36px button on start (right) + 80px clipped strip to its left.
                // Inside button fits in the strip (partially clipped on left), outside overflows past clip.
                div()
                    .w(px(240.0))
                    .h(px(60.0))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .w(px(80.0))
                            .h(px(28.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .child(inside)
                            .child(outside),
                    )
                    .child(div().flex_none().w(px(36.0)).h(px(28.0)))
            }
        }

        let platform = HeadlessPlatform::new(240, 60, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let key_inside = TriggerKey::ToolbarButton("rtl", "inside");
        let key_outside = TriggerKey::ToolbarButton("rtl", "outside");
        let (window, view) = app.update(|cx| {
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(ui::WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(240.0), px(60.0)),
                        ))),
                        ..Default::default()
                    },
                    |window, cx| {
                        window.set_root_layout_direction(ui::Direction::Rtl);
                        cx.new(|_| ProbeHarness {
                            bounds: TriggerBounds::default(),
                            key_inside: key_inside.clone(),
                            key_outside: key_outside.clone(),
                            inside_slot: Cell::new(None),
                            outside_slot: Cell::new(None),
                        })
                    },
                )
                .expect("open probe window");
            let view = window.entity(cx).expect("view entity");
            (window, view)
        });
        let hw = platform.windows().into_iter().next().expect("window");
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();
        let _ = window;
        let (inside_rect, outside_rect) = app.update(|cx| {
            let h = view.read(cx);
            (
                h.inside_slot.take().and_then(|c| c.get()),
                h.outside_slot.take().and_then(|c| c.get()),
            )
        });
        let inside = inside_rect.expect("RTL trigger inside overflow_hidden strip must be visible");
        assert!(
            (inside.w - 60.0).abs() <= 1.0 && inside.x >= 160.0,
            "RTL first trigger should sit on the right side of the clipped strip without LTR bias: {inside:?}"
        );
        // Second 60px item inside an 80px RTL strip is clipped to the remaining 20px width.
        let outside =
            outside_rect.expect("partially visible second trigger must clip to strip mask");
        assert!(
            (outside.w - 20.0).abs() <= 1.0,
            "second RTL trigger must be clipped by window.content_mask() to ~20px, got {outside:?}"
        );
    }

    #[test]
    fn toolbar_bounds_anchor_does_not_double_flip_with_place_popover_in_rtl() {
        let mut tb = ToolbarBounds::default();
        let bar_rect = FlowRect::new(300.0, 200.0, 240.0, 36.0);
        let btn_rect = FlowRect::new(480.0, 204.0, 44.0, 28.0);
        tb.elements
            .insert("format", Rc::new(Cell::new(Some(bar_rect))));
        tb.elements
            .insert("more", Rc::new(Cell::new(Some(btn_rect))));
        let anchor = tb.anchor("format", "more", bar_rect);
        assert_eq!(anchor, btn_rect);

        let viewport = FlowRect::new(0.0, 0.0, 1280.0, 800.0);
        let menu_w = 180.0;
        for (dir, expected_x) in [
            (ui::Direction::Ltr, btn_rect.x),
            (ui::Direction::Rtl, btn_rect.right() - menu_w),
        ] {
            let placed = crate::overlays::place_popover(
                anchor,
                (menu_w, 120.0),
                viewport,
                crate::overlays::Placement::BelowStart,
                dir,
                4.0,
                8.0,
            );
            assert_eq!(
                placed.rect.x, expected_x,
                "{dir:?}: ToolbarBounds::anchor + place_popover must align once without double flip"
            );
        }
    }
}

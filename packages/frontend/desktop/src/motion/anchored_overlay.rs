//! Deferred geometry-anchored overlay primitive delegating motion to [`OverlayPresenceStyle`].

use std::{cell::Cell, rc::Rc};

use ui::{
    AbsoluteLength, AnyElement, App, AvailableSpace, Bounds, DefiniteLength, Div, Element,
    ElementId, GlobalElementId, InspectorElementId, InteractiveElement, IntoElement, LayoutId,
    Length, Pixels, Point, Position, Size, Stateful, Style, Styled, Window, canvas, point, px,
    size,
};
use ui_kit::motion::POPOVER_SLIDE_FADE;

use super::{OverlayPresenceStyle, OverlayTransform};

pub(crate) type TriggerBounds = Rc<Cell<Option<Bounds<Pixels>>>>;
type Callback = Rc<dyn Fn(&mut Window, &mut App)>;

/// A canvas that fills its parent and writes the part of the parent that shows to `bounds`. A
/// trigger that a scroll container clips away writes nothing, so its overlay finds no trigger.
pub(crate) fn trigger_probe(bounds: TriggerBounds) -> impl IntoElement {
    canvas(
        move |area, window, _| {
            let visible = window.content_mask().bounds.intersect(&area);
            if visible.size.width > px(0.0) && visible.size.height > px(0.0) {
                bounds.set(Some(visible));
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

#[derive(Clone)]
pub(crate) enum OverlayAnchor {
    Trigger(TriggerBounds),
    Point(Point<Pixels>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayPlacement {
    Start,
    End,
    ScrollableEnd,
    RightEnd,
    Submenu,
    AtPoint,
}

pub(crate) fn overlay_origin(
    anchor: &OverlayAnchor,
    placement: OverlayPlacement,
    (gap, margin): (Pixels, Pixels),
    panel: Size<Pixels>,
    vp: Size<Pixels>,
    direction: ui::Direction,
) -> Point<Pixels> {
    let h = panel.height.min(vp.height.max(px(0.0)));
    let fit_margin = |len, cap| {
        if len + margin * 2.0 <= cap {
            margin
        } else {
            px(0.0)
        }
    };
    let (vm, hm) = (fit_margin(h, vp.height), fit_margin(panel.width, vp.width));
    let rtl = direction.is_rtl();
    let pos = match anchor {
        OverlayAnchor::Trigger(b) => b.get().map_or_else(Point::default, |t| {
            if matches!(
                placement,
                OverlayPlacement::RightEnd | OverlayPlacement::Submenu
            ) {
                let right = t.right() + gap;
                let left = t.left() - panel.width - gap;
                let x = if rtl {
                    if left < hm && right + panel.width <= vp.width - hm {
                        right
                    } else {
                        left
                    }
                } else if right + panel.width > vp.width - hm && left >= hm {
                    left
                } else {
                    right
                };
                let y = if placement == OverlayPlacement::Submenu {
                    t.top()
                } else {
                    t.bottom() - h
                };
                return point(x, y);
            }
            let (above, below) = (t.top() - gap - vm, vp.height - vm - t.bottom() - gap);
            let end = matches!(
                placement,
                OverlayPlacement::End | OverlayPlacement::ScrollableEnd
            );
            let align_right = end ^ rtl;
            let x = if align_right {
                t.right() - panel.width
            } else {
                t.left()
            };
            let y = if h > below && above > below {
                t.top() - h - gap
            } else {
                t.bottom() + gap
            };
            point(x, y)
        }),
        OverlayAnchor::Point(pos) => *pos,
    };
    let x = f32::from(pos.x.clamp(hm, (vp.width - panel.width - hm).max(hm))).round();
    let y = f32::from(pos.y.clamp(vm, (vp.height - h - vm).max(vm))).round();
    point(px(x), px(y))
}

pub(crate) struct AnchoredOverlay {
    anchor: OverlayAnchor,
    placement: OverlayPlacement,
    gap: Pixels,
    margin: Pixels,
    priority: usize,
    presence: OverlayPresenceStyle,
    enter_key: Option<ElementId>,
    panel: Option<Stateful<Div>>,
    bounds_out: Option<TriggerBounds>,
    ignore_bounds: Option<TriggerBounds>,
    on_dismiss: Option<Callback>,
    on_missing_trigger: Option<Callback>,
    layer: Option<(ElementId, Callback)>,
}

impl AnchoredOverlay {
    fn new(anchor: OverlayAnchor, placement: OverlayPlacement, panel: Stateful<Div>) -> Self {
        let gap = if placement == OverlayPlacement::Submenu {
            px(0.0)
        } else {
            px(4.0)
        };
        Self {
            anchor,
            placement,
            gap,
            margin: px(8.0),
            priority: 0,
            presence: OverlayPresenceStyle::STATIC,
            enter_key: None,
            panel: Some(panel),
            bounds_out: None,
            ignore_bounds: None,
            on_dismiss: None,
            on_missing_trigger: None,
            layer: None,
        }
    }
    pub(crate) fn for_trigger(b: TriggerBounds, p: OverlayPlacement, panel: Stateful<Div>) -> Self {
        Self::new(OverlayAnchor::Trigger(b), p, panel)
    }
    pub(crate) fn at_point(pos: Point<Pixels>, panel: Stateful<Div>) -> Self {
        Self::new(OverlayAnchor::Point(pos), OverlayPlacement::AtPoint, panel)
    }
    pub(crate) fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }
    pub(crate) fn margin(mut self, margin: Pixels) -> Self {
        self.margin = margin;
        self
    }
    pub(crate) fn priority(mut self, priority: usize) -> Self {
        self.priority = priority;
        self
    }
    pub(crate) fn bounds_out(mut self, bounds: TriggerBounds) -> Self {
        self.bounds_out = Some(bounds);
        self
    }
    pub(crate) fn ignore_bounds(mut self, bounds: TriggerBounds) -> Self {
        self.ignore_bounds = Some(bounds);
        self
    }
    #[cfg(test)]
    pub(crate) fn presence(mut self, s: OverlayPresenceStyle) -> Self {
        self.presence = s;
        self
    }
    pub(crate) fn enter_key(mut self, key: impl Into<ElementId>) -> Self {
        self.enter_key = Some(key.into());
        self
    }
    pub(crate) fn on_dismiss(mut self, cb: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(cb));
        self
    }
    /// Registers the overlay as the layer `id` of the dismiss stack, so `Escape` runs
    /// `on_escape` while no layer above it is open.
    pub(crate) fn dismiss_layer(
        mut self,
        id: impl Into<ElementId>,
        on_escape: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.layer = Some((id.into(), Rc::new(on_escape)));
        self
    }
    pub(crate) fn on_missing_trigger(
        mut self,
        cb: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_missing_trigger = Some(Rc::new(cb));
        self
    }
}

impl IntoElement for AnchoredOverlay {
    type Element = ui::Deferred;
    fn into_element(mut self) -> Self::Element {
        let priority = self.priority;
        match self.layer.take() {
            Some((id, on_escape)) => ui::deferred(ui_kit::dismiss_layer(
                id,
                PlacedOverlay(self),
                move |window, app| on_escape(window, app),
            )),
            None => ui::deferred(PlacedOverlay(self)),
        }
        .priority(priority)
    }
}

struct PlacedOverlay(AnchoredOverlay);

impl Element for PlacedOverlay {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        app: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.position = Position::Absolute;
        (w.request_layout(style, [], app), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        app: &mut App,
    ) -> Self::PrepaintState {
        let this = &mut self.0;
        if let OverlayAnchor::Trigger(b) = &this.anchor
            && b.get().is_none()
        {
            if let Some(out) = &this.bounds_out {
                out.set(None);
            }
            if let Some(cb) = this.on_missing_trigger.take() {
                cb(w, app);
            }
            return None;
        }
        let mut panel = this.panel.take()?;
        let vp = w.viewport_size();
        let max_width = (vp.width - this.margin * 2.0).max(px(0.0));
        let style = panel.style();
        style.max_size.width = Some(max_width.into());
        // A minimum width wins over the maximum width in the layout, so a panel narrower than
        // its minimum width keeps the window margins only with a smaller minimum.
        if let Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(min)))) =
            style.min_size.width
            && min > max_width
        {
            style.min_size.width = Some(max_width.into());
        }
        if matches!(this.placement, OverlayPlacement::ScrollableEnd) {
            let (min_h, max_h) = (px(180.0), (vp.height - this.margin * 2.0).max(px(0.0)));
            let (above, below) = match &this.anchor {
                OverlayAnchor::Trigger(b) => b.get().map_or((px(0.0), max_h), |t| {
                    let g = this.gap + this.margin;
                    (t.top() - g, vp.height - t.bottom() - g)
                }),
                OverlayAnchor::Point(pos) => (px(0.0), vp.height - pos.y - this.margin),
            };
            let h = below.max(if below >= min_h { below } else { above });
            panel.style().max_size.height = Some(h.max(min_h).min(max_h).into());
        } else if matches!(this.placement, OverlayPlacement::Submenu) {
            // A panel with a smaller maximum height of its own keeps it.
            let room = (vp.height - this.margin * 2.0).max(px(0.0));
            let height = &mut panel.style().max_size.height;
            *height =
                match *height {
                    Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(
                        own,
                    )))) if own < room => *height,
                    _ => Some(room.into()),
                };
        }
        let presence = this.enter_key.take().map_or(this.presence, |k| {
            super::overlay_presence(k, Some(()), POPOVER_SLIDE_FADE, w, app)
                .map_or(OverlayPresenceStyle::STATIC, |f| f.style)
        });
        if presence.accepts_input
            && let Some(cb) = this.on_dismiss.take()
        {
            let trig = match &this.anchor {
                OverlayAnchor::Trigger(b) => Some(b.clone()),
                _ => None,
            };
            let ignored = this.ignore_bounds.take();
            panel.interactivity().on_mouse_down_out(move |ev, w, app| {
                let inside = trig
                    .as_ref()
                    .and_then(|b| b.get())
                    .is_some_and(|r| r.contains(&ev.position))
                    || ignored
                        .as_ref()
                        .and_then(|b| b.get())
                        .is_some_and(|r| r.contains(&ev.position));
                if !inside {
                    cb(w, app);
                }
            });
        }
        let xform = OverlayTransform::POPOVER_SLIDE_FADE;
        let mut el = presence.wrap(panel.into_any_element(), xform);
        let max = AvailableSpace::MaxContent;
        let measured = el.layout_as_root(size(max, max), w, app);
        let gm = (this.gap, this.margin);
        let pos = overlay_origin(
            &this.anchor,
            this.placement,
            gm,
            measured,
            vp,
            w.layout_direction(),
        );
        if let Some(out) = &this.bounds_out {
            let rect = Bounds::new(
                pos,
                size(
                    measured.width.min(vp.width.max(px(0.0))),
                    measured.height.min(vp.height.max(px(0.0))),
                ),
            );
            out.set(Some(rect));
        }
        el.prepaint_at(pos, w, app);
        Some(el)
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        el: &mut Self::PrepaintState,
        w: &mut Window,
        app: &mut App,
    ) {
        if let Some(el) = el {
            el.paint(w, app);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{
        AppContext as _, Application, Context, HeadlessPlatform, InteractiveElement, ParentElement,
        Render, StatefulInteractiveElement, WindowBounds, WindowOptions, div,
    };

    #[test]
    fn anchored_overlay_geometry_handles_flips_gaps_and_short_or_narrow_viewports() {
        let trigger_cases = [
            // Below trigger, Start alignment, 4px vs 8px gap.
            (
                OverlayPlacement::Start,
                4.0,
                size(px(800.0), px(600.0)),
                Bounds::new(point(px(20.0), px(40.0)), size(px(100.0), px(30.0))),
                size(px(180.0), px(120.0)),
                point(px(20.0), px(74.0)),
            ),
            (
                OverlayPlacement::Start,
                8.0,
                size(px(800.0), px(600.0)),
                Bounds::new(point(px(20.0), px(40.0)), size(px(100.0), px(30.0))),
                size(px(180.0), px(120.0)),
                point(px(20.0), px(78.0)),
            ),
            // Flip above trigger when below overflows and above has more room.
            (
                OverlayPlacement::End,
                4.0,
                size(px(800.0), px(600.0)),
                Bounds::new(point(px(680.0), px(520.0)), size(px(40.0), px(30.0))),
                size(px(200.0), px(160.0)),
                point(px(520.0), px(356.0)),
            ),
            // Right-edge clamp for Start placement.
            (
                OverlayPlacement::Start,
                4.0,
                size(px(800.0), px(600.0)),
                Bounds::new(point(px(720.0), px(40.0)), size(px(40.0), px(30.0))),
                size(px(200.0), px(100.0)),
                point(px(592.0), px(74.0)),
            ),
            // Short viewport (<204px): falls back to 0px vertical margin when menu + 16 > viewport.
            (
                OverlayPlacement::End,
                8.0,
                size(px(640.0), px(200.0)),
                Bounds::new(point(px(600.0), px(130.0)), size(px(28.0), px(28.0))),
                size(px(240.0), px(196.0)),
                point(px(388.0), px(0.0)),
            ),
            // Narrow viewport (<260px): clamps inside 8px horizontal margin.
            (
                OverlayPlacement::Start,
                4.0,
                size(px(240.0), px(400.0)),
                Bounds::new(point(px(160.0), px(40.0)), size(px(40.0), px(28.0))),
                size(px(224.0), px(100.0)),
                point(px(8.0), px(72.0)),
            ),
        ];

        for (placement, gap, viewport, trigger, panel, expected) in trigger_cases {
            let anchor = OverlayAnchor::Trigger(Rc::new(Cell::new(Some(trigger))));
            let origin = overlay_origin(
                &anchor,
                placement,
                (px(gap), px(8.0)),
                panel,
                viewport,
                ui::Direction::Ltr,
            );
            assert_eq!(origin, expected);
        }

        // AtPoint near bottom-right clamps strictly inside viewport margins.
        let origin = overlay_origin(
            &OverlayAnchor::Point(point(px(750.0), px(560.0))),
            OverlayPlacement::AtPoint,
            (px(4.0), px(8.0)),
            size(px(214.0), px(260.0)),
            size(px(800.0), px(600.0)),
            ui::Direction::Ltr,
        );
        assert_eq!(origin, point(px(578.0), px(332.0)));
        assert!(origin.y + px(260.0) <= px(592.0));

        // Direction-aware mirroring across every trigger placement in LTR vs RTL.
        let rtl_cases = [
            // Start: LTR aligns left edges (300); RTL aligns right edges (300 + 80 - 200 = 180).
            (
                OverlayPlacement::Start,
                Bounds::new(point(px(300.0), px(40.0)), size(px(80.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(300.0), px(74.0)),
                point(px(180.0), px(74.0)),
            ),
            // End: LTR aligns right edges (180); RTL aligns left edges (300).
            (
                OverlayPlacement::End,
                Bounds::new(point(px(300.0), px(40.0)), size(px(80.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(180.0), px(74.0)),
                point(px(300.0), px(74.0)),
            ),
            // ScrollableEnd mirrors identically to End.
            (
                OverlayPlacement::ScrollableEnd,
                Bounds::new(point(px(300.0), px(40.0)), size(px(80.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(180.0), px(74.0)),
                point(px(300.0), px(74.0)),
            ),
            // RightEnd: LTR prefers right (384); RTL prefers left (300 - 200 - 4 = 96).
            (
                OverlayPlacement::RightEnd,
                Bounds::new(point(px(300.0), px(200.0)), size(px(80.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(384.0), px(110.0)),
                point(px(96.0), px(110.0)),
            ),
            // RightEnd near left edge: RTL flips to right when left overflows.
            (
                OverlayPlacement::RightEnd,
                Bounds::new(point(px(40.0), px(200.0)), size(px(80.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(124.0), px(110.0)),
                point(px(124.0), px(110.0)),
            ),
            // Submenu: LTR prefers right (384); RTL prefers left (96).
            (
                OverlayPlacement::Submenu,
                Bounds::new(point(px(300.0), px(80.0)), size(px(80.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(384.0), px(80.0)),
                point(px(96.0), px(80.0)),
            ),
            // Submenu near left edge: RTL flips to right when left overflows.
            (
                OverlayPlacement::Submenu,
                Bounds::new(point(px(40.0), px(80.0)), size(px(80.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(124.0), px(80.0)),
                point(px(124.0), px(80.0)),
            ),
            // Start near left edge in RTL clamps inside 8px left margin.
            (
                OverlayPlacement::Start,
                Bounds::new(point(px(40.0), px(40.0)), size(px(80.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(40.0), px(74.0)),
                point(px(8.0), px(74.0)),
            ),
        ];
        let vp = size(px(800.0), px(600.0));
        for (placement, trigger, panel, expected_ltr, expected_rtl) in rtl_cases {
            let anchor = OverlayAnchor::Trigger(Rc::new(Cell::new(Some(trigger))));
            assert_eq!(
                overlay_origin(
                    &anchor,
                    placement,
                    (px(4.0), px(8.0)),
                    panel,
                    vp,
                    ui::Direction::Ltr,
                ),
                expected_ltr,
                "LTR {placement:?}"
            );
            assert_eq!(
                overlay_origin(
                    &anchor,
                    placement,
                    (px(4.0), px(8.0)),
                    panel,
                    vp,
                    ui::Direction::Rtl,
                ),
                expected_rtl,
                "RTL {placement:?}"
            );
        }
    }

    #[test]
    fn anchored_overlay_clamps_narrow_short_window_exempts_trigger_and_shields_exit() {
        struct Probe {
            trigger_bounds: TriggerBounds,
            presence: Rc<Cell<OverlayPresenceStyle>>,
            dismisses: Rc<Cell<u32>>,
            overlay_clicks: Rc<Cell<u32>>,
            under_clicks: Rc<Cell<u32>>,
        }

        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let dismisses = self.dismisses.clone();
                let overlay_clicks = self.overlay_clicks.clone();
                let under_clicks = self.under_clicks.clone();
                let panel = div()
                    .id("probe.overlay")
                    .snapshot(ui::snap_id!("probe.overlay"), None)
                    .occlude()
                    .w(px(320.0))
                    .h(px(120.0))
                    .on_click(move |_, _, _| {
                        overlay_clicks.set(overlay_clicks.get() + 1);
                    });
                div()
                    .relative()
                    .size_full()
                    .child(
                        div()
                            .id("probe.under")
                            .absolute()
                            .inset_0()
                            .on_click(move |_, _, _| {
                                under_clicks.set(under_clicks.get() + 1);
                            }),
                    )
                    .child(
                        AnchoredOverlay::for_trigger(
                            self.trigger_bounds.clone(),
                            OverlayPlacement::Start,
                            panel,
                        )
                        .gap(px(4.0))
                        .margin(px(8.0))
                        .presence(self.presence.get())
                        .on_dismiss(move |_, _| {
                            dismisses.set(dismisses.get() + 1);
                        }),
                    )
            }
        }

        // Narrow (<260px) and short (<204px) viewport.
        let platform = HeadlessPlatform::new(240, 180, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let trigger_rect = Bounds::new(point(px(12.0), px(10.0)), size(px(40.0), px(24.0)));
        let trigger_bounds = Rc::new(Cell::new(Some(trigger_rect)));
        let presence = Rc::new(Cell::new(OverlayPresenceStyle::STATIC));
        let dismisses = Rc::new(Cell::new(0));
        let overlay_clicks = Rc::new(Cell::new(0));
        let under_clicks = Rc::new(Cell::new(0));
        let window_handle = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(240.0), px(180.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|_| Probe {
                        trigger_bounds: trigger_bounds.clone(),
                        presence: presence.clone(),
                        dismisses: dismisses.clone(),
                        overlay_clicks: overlay_clicks.clone(),
                        under_clicks: under_clicks.clone(),
                    })
                },
            )
            .expect("open overlay probe")
        });
        let headless = platform.windows().pop().expect("headless window");
        let draw = || {
            app.update(App::refresh_windows);
            headless.request_frame();
        };

        draw();
        let snap = app.update(|cx| {
            window_handle
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        let bounds = snap.elements["probe.overlay"].bounds;
        assert!(
            bounds.width <= 224.0 + 0.5,
            "narrow viewport must clamp width to <= 224px, got {}",
            bounds.width
        );
        assert_eq!(bounds.y, 38.0, "y = trigger.bottom(34) + gap(4)");

        // Click inside trigger bounds: exempt from on_mouse_down_out dismissal.
        headless.simulate_click(point(px(20.0), px(20.0)));
        assert_eq!(
            dismisses.get(),
            0,
            "click inside trigger bounds must not dismiss"
        );

        // Click outside both overlay and trigger: fires on_dismiss.
        headless.simulate_click(point(px(200.0), px(165.0)));
        assert_eq!(dismisses.get(), 1, "outside click must fire on_dismiss");

        // Click inside overlay while active: hits overlay, not under.
        let overlay_center = point(
            px(bounds.x + bounds.width * 0.5),
            px(bounds.y + bounds.height * 0.5),
        );
        headless.simulate_click(overlay_center);
        assert_eq!(overlay_clicks.get(), 1);

        // Exiting state (accepts_input == false): clicks pass straight through to under.
        let under_before = under_clicks.get();
        presence.set(OverlayPresenceStyle {
            progress: 0.5,
            accepts_input: false,
            is_active: true,
        });
        draw();
        headless.simulate_click(overlay_center);
        assert_eq!(
            overlay_clicks.get(),
            1,
            "exiting overlay must not capture clicks"
        );
        assert_eq!(
            under_clicks.get(),
            under_before + 1,
            "clicks during exit must pass through to underlying content"
        );
        headless.simulate_click(point(px(200.0), px(165.0)));
        assert_eq!(
            dismisses.get(),
            1,
            "exiting overlay must not fire on_dismiss again"
        );
    }

    #[test]
    fn sidebar_tree_menu_clamps_inside_bottom_viewport_edge() {
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, register_desktop_fonts,
            sidebar::{Popup, TreeMenu, TreeTarget},
            workbench::DesktopShellView,
        };

        let platform = HeadlessPlatform::new(1024, 520, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_desktop_fonts(cx).expect("fonts");
        });
        let window = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1024.0), px(520.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
                        DesktopShellView::new(state, cx)
                    })
                },
            )
            .expect("open desktop shell")
        });
        let headless = platform.windows().pop().expect("headless window");
        headless.request_frame();

        let doc_id = app.update(|cx| {
            window
                .read(cx)
                .unwrap()
                .state()
                .store
                .docs
                .keys()
                .next()
                .expect("seeded doc")
                .clone()
        });

        // Right-click near bottom edge of 520px viewport for TreeMenu.
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    let target = TreeTarget::Doc {
                        id: doc_id.clone(),
                        folder_id: None,
                        path: None,
                    };
                    let menu = TreeMenu::new(target, point(px(120.0), px(495.0)), &view.state);
                    view.state.sidebar.popup = Some(Popup::Tree(menu));
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        let tree_bounds = app.update(|cx| {
            window
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
                .elements["desktop.sidebar.tree_menu"]
                .bounds
        });
        assert!(
            tree_bounds.y >= 0.0 && tree_bounds.y + tree_bounds.height <= 520.0,
            "tree_menu overflowed viewport bottom: y={} h={}",
            tree_bounds.y,
            tree_bounds.height
        );
    }

    #[test]
    fn submenu_placement_flips_left_clamps_height_and_exempts_parent_dismiss() {
        let submenu_cases = [
            // Fits on the right. It touches the trigger and starts at its top.
            (
                size(px(800.0), px(600.0)),
                Bounds::new(point(px(100.0), px(80.0)), size(px(200.0), px(30.0))),
                size(px(180.0), px(120.0)),
                point(px(300.0), px(80.0)),
            ),
            // Overflows right edge -> flips to the left of trigger.
            (
                size(px(800.0), px(600.0)),
                Bounds::new(point(px(560.0), px(80.0)), size(px(220.0), px(30.0))),
                size(px(200.0), px(120.0)),
                point(px(360.0), px(80.0)),
            ),
            // Near bottom edge -> clamps vertically inside 8px margin.
            (
                size(px(800.0), px(400.0)),
                Bounds::new(point(px(100.0), px(340.0)), size(px(200.0), px(30.0))),
                size(px(180.0), px(160.0)),
                point(px(300.0), px(232.0)),
            ),
        ];
        for (viewport, trigger, panel, expected) in submenu_cases {
            let anchor = OverlayAnchor::Trigger(Rc::new(Cell::new(Some(trigger))));
            let origin = overlay_origin(
                &anchor,
                OverlayPlacement::Submenu,
                (px(0.0), px(8.0)),
                panel,
                viewport,
                ui::Direction::Ltr,
            );
            assert_eq!(origin, expected);
        }

        // Same-frame priority(0) parent + priority(1) submenu with bounds_out/ignore_bounds:
        // clicks inside submenu must not dismiss parent, clicks outside both must dismiss parent.
        struct SubmenuProbe {
            parent_trigger: TriggerBounds,
            submenu_trigger: TriggerBounds,
            submenu_bounds: TriggerBounds,
            dismisses: Rc<Cell<u32>>,
            submenu_clicks: Rc<Cell<u32>>,
        }

        impl Render for SubmenuProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let dismisses = self.dismisses.clone();
                let submenu_clicks = self.submenu_clicks.clone();
                let sub_trigger = self.submenu_trigger.clone();
                let parent_panel = div()
                    .id("probe.parent")
                    .snapshot(ui::snap_id!("probe.parent"), None)
                    .occlude()
                    .w(px(220.0))
                    .p(px(6.0))
                    .child(
                        div()
                            .id("probe.sub_trigger")
                            .h(px(30.0))
                            .w_full()
                            .relative()
                            .child(
                                ui::canvas(
                                    move |bounds, _, _| {
                                        sub_trigger.set(Some(bounds));
                                    },
                                    |_, (), _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            ),
                    );
                let submenu_panel = div()
                    .id("probe.submenu")
                    .snapshot(ui::snap_id!("probe.submenu"), None)
                    .occlude()
                    .w(px(180.0))
                    .h(px(90.0))
                    .on_click(move |_, _, _| {
                        submenu_clicks.set(submenu_clicks.get() + 1);
                    });
                div()
                    .relative()
                    .size_full()
                    .child(
                        AnchoredOverlay::for_trigger(
                            self.parent_trigger.clone(),
                            OverlayPlacement::End,
                            parent_panel,
                        )
                        .gap(px(8.0))
                        .margin(px(8.0))
                        .ignore_bounds(self.submenu_bounds.clone())
                        .on_dismiss(move |_, _| {
                            dismisses.set(dismisses.get() + 1);
                        }),
                    )
                    .child(
                        AnchoredOverlay::for_trigger(
                            self.submenu_trigger.clone(),
                            OverlayPlacement::Submenu,
                            submenu_panel,
                        )
                        .priority(1)
                        .bounds_out(self.submenu_bounds.clone()),
                    )
            }
        }

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let parent_trigger = Rc::new(Cell::new(Some(Bounds::new(
            point(px(680.0), px(20.0)),
            size(px(80.0), px(28.0)),
        ))));
        let submenu_trigger = Rc::new(Cell::new(None));
        let submenu_bounds = Rc::new(Cell::new(None));
        let dismisses = Rc::new(Cell::new(0));
        let submenu_clicks = Rc::new(Cell::new(0));
        let window_handle = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|_| SubmenuProbe {
                        parent_trigger: parent_trigger.clone(),
                        submenu_trigger: submenu_trigger.clone(),
                        submenu_bounds: submenu_bounds.clone(),
                        dismisses: dismisses.clone(),
                        submenu_clicks: submenu_clicks.clone(),
                    })
                },
            )
            .expect("open submenu probe")
        });
        let headless = platform.windows().pop().expect("headless window");
        headless.request_frame();

        let (parent, sub) = app.update(|cx| {
            let snap = window_handle
                .update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap();
            (
                snap.elements["probe.parent"].bounds,
                snap.elements["probe.submenu"].bounds,
            )
        });
        assert!(
            sub.right() < parent.right() && sub.x < parent.x,
            "submenu near right edge must flip left: parent={parent:?}, sub={sub:?}"
        );
        assert!(submenu_bounds.get().is_some());

        // Click inside submenu: hits submenu and does NOT dismiss parent.
        headless.simulate_click(point(px(sub.x + sub.width / 2.0), px(sub.center_y())));
        assert_eq!(submenu_clicks.get(), 1);
        assert_eq!(dismisses.get(), 0);

        // Click outside both parent and submenu: dismisses parent.
        headless.simulate_click(point(px(20.0), px(20.0)));
        assert_eq!(dismisses.get(), 1);
    }
}

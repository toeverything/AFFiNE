//! Generic content-measured popover element (`MeasuredPopover`).
//!
//! This primitive intentionally does not use `ui::anchored()` for three reasons:
//! 1. It must fit within the active container pane bounds rather than the full window bounds.
//! 2. It must publish the measured, placed container-local rectangle back to its caller during
//!    `prepaint` so hit shielding uses the exact rendered box on frame 1.
//! 3. It needs a caller-supplied placement closure for custom flip and edge-clamping policies
//!    rather than `ui::anchored()`'s built-in window-snapping rules.

use ui::{
    AnyElement, App, AvailableSpace, Bounds, Display, Edges, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Position, Size, Style, Window, point, px,
    size,
};

type PlaceFn = Box<dyn FnMut(Size<Pixels>) -> Option<Bounds<Pixels>>>;
type OnPlacedFn = Box<dyn FnMut(Option<Bounds<Pixels>>)>;

/// Effective minimum width when `max_width` may be narrower than `min_width`.
///
/// Under Taffy/CSS flex layout rules, an explicit `min-width` overrides `max-width` when
/// `min-width > max-width`. Clamping `min_width` by `max_width` guarantees narrow viewports
/// never overflow their container.
pub fn effective_min_width(min_width: f32, max_width: f32) -> f32 {
    let max_width = max_width.max(0.0);
    min_width.max(0.0).min(max_width)
}

/// Content-measured popover element that lays out its child before placing it in container-local
/// coordinates, reports the final container-local rectangle during `prepaint`, and translates to
/// window coordinates once via `bounds.origin`.
pub struct MeasuredPopover {
    child: AnyElement,
    min_width: Option<Pixels>,
    max_width: Option<Pixels>,
    max_height: Option<Pixels>,
    place: PlaceFn,
    on_placed: Option<OnPlacedFn>,
}

/// Build a [`MeasuredPopover`] wrapping `child` and positioned in container-local coordinates by
/// `place`. Returning `None` from `place` suppresses prepaint and paint for this frame.
pub fn measured_popover(
    child: impl IntoElement,
    place: impl FnMut(Size<Pixels>) -> Option<Bounds<Pixels>> + 'static,
) -> MeasuredPopover {
    MeasuredPopover {
        child: child.into_any_element(),
        min_width: None,
        max_width: None,
        max_height: None,
        place: Box::new(place),
        on_placed: None,
    }
}

impl MeasuredPopover {
    /// Minimum popover width before clamping to `max_width`.
    pub fn min_width(mut self, min_width: Pixels) -> Self {
        self.min_width = Some(min_width);
        self
    }

    /// Maximum popover width (takes precedence over `min_width`).
    pub fn max_width(mut self, max_width: Pixels) -> Self {
        self.max_width = Some(max_width);
        self
    }

    /// Maximum popover height.
    pub fn max_height(mut self, max_height: Pixels) -> Self {
        self.max_height = Some(max_height);
        self
    }

    /// Callback invoked during `prepaint` with the final container-local popover bounds, or `None`
    /// when `place` suppressed rendering for this frame.
    pub fn on_placed(mut self, on_placed: impl FnMut(Option<Bounds<Pixels>>) + 'static) -> Self {
        self.on_placed = Some(Box::new(on_placed));
        self
    }
}

impl Element for MeasuredPopover {
    type RequestLayoutState = ();
    type PrepaintState = bool;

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
        let style = Style {
            position: Position::Absolute,
            display: Display::Flex,
            inset: Edges::all(px(0.0).into()),
            ..Style::default()
        };
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let max_w = self.max_width.map(|w| px(f32::from(w).max(0.0).floor()));
        let max_h = self.max_height.map(|h| px(f32::from(h).max(0.0).floor()));
        let effective_min_w = self.min_width.map(|min_w| {
            let min_w = f32::from(min_w).max(0.0).ceil();
            match max_w {
                Some(max_w) => px(effective_min_width(min_w, f32::from(max_w))),
                None => px(min_w),
            }
        });
        let clamp_w = |raw: Pixels| {
            let mut w = px(f32::from(raw).ceil());
            if let Some(min_w) = effective_min_w {
                w = w.max(min_w);
            }
            if let Some(max_w) = max_w {
                w = w.min(max_w);
            }
            w
        };
        let clamp_h = |raw: Pixels| {
            let h = px(f32::from(raw).ceil());
            match max_h {
                Some(mh) => h.min(mh),
                None => h,
            }
        };

        // Pass 1: measure intrinsic content dimensions.
        let mut measured = self.child.layout_as_root(
            size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
            window,
            cx,
        );
        let final_w = clamp_w(measured.width);
        let final_h = clamp_h(measured.height);
        let needs_definite = (f32::from(final_w) - f32::from(measured.width)).abs() > 0.01
            || (f32::from(final_h) - f32::from(measured.height)).abs() > 0.01;

        // Pass 2: whenever clamping, lower-bound expansion, or pixel-grid snapping applies,
        // re-run layout under definite constraints so truncation, wrapping, placement,
        // painting, and hitboxes share one final layout on frame 1.
        if needs_definite {
            let avail_h = if max_h.is_some_and(|mh| measured.height > mh) {
                AvailableSpace::Definite(final_h)
            } else {
                AvailableSpace::MaxContent
            };
            measured = self.child.layout_as_root(
                size(AvailableSpace::Definite(final_w), avail_h),
                window,
                cx,
            );
            let post_w = clamp_w(measured.width);
            let post_h = clamp_h(measured.height);
            if (f32::from(post_w) - f32::from(measured.width)).abs() > 0.01
                || (f32::from(post_h) - f32::from(measured.height)).abs() > 0.01
            {
                measured = self.child.layout_as_root(
                    size(
                        AvailableSpace::Definite(post_w),
                        AvailableSpace::Definite(post_h),
                    ),
                    window,
                    cx,
                );
            }
        }

        let Some(placed) = (self.place)(measured) else {
            if let Some(on_placed) = self.on_placed.as_mut() {
                on_placed(None);
            }
            return false;
        };
        if let Some(on_placed) = self.on_placed.as_mut() {
            on_placed(Some(placed));
        }

        let window_origin = point(
            (bounds.origin.x + placed.origin.x).round(),
            (bounds.origin.y + placed.origin.y).round(),
        );
        self.child.prepaint_at(window_origin, window, cx);
        true
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        painted: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *painted {
            self.child.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, cell::Cell, rc::Rc};

    use ui::{
        App, AppContext, Application, Bounds, Context, Direction, HeadlessPlatform, Length,
        Overflow, Pixels, Render, Window, WindowBounds, WindowOptions, div, point, prelude::*, px,
        size,
    };

    use crate::LogicalStyled;

    use super::{effective_min_width, measured_popover};

    fn register_test_fonts(cx: &mut App) {
        let fonts: Vec<Cow<'static, [u8]>> = ui_tokens::bundled_font_bytes()
            .into_iter()
            .map(Cow::Borrowed)
            .collect();
        cx.text_system().add_fonts(fonts).expect("register fonts");
    }

    #[test]
    fn effective_min_width_lets_max_width_win_on_narrow_viewports() {
        for (min_w, max_w, expected) in [
            (192.0, 400.0, 192.0),
            (192.0, 192.0, 192.0),
            (192.0, 150.0, 150.0),
            (192.0, 0.0, 0.0),
            (192.0, -20.0, 0.0),
        ] {
            assert_eq!(effective_min_width(min_w, max_w), expected);
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum PlacedSlot {
        Pending,
        Visible(Bounds<Pixels>),
        Hidden,
    }

    struct PopoverHost {
        pane_origin: (f32, f32),
        pane_size: (f32, f32),
        min_w: f32,
        max_w: f32,
        label: &'static str,
        suppress: bool,
        placed: Rc<Cell<PlacedSlot>>,
    }

    impl Render for PopoverHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let eff_min = effective_min_width(self.min_w, self.max_w);
            let label_box = div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(Length::Auto)
                .min_w(px(0.0))
                .whitespace_nowrap()
                .truncate()
                .child(self.label);
            let toggle = div().flex_none().w(px(28.0)).h(px(16.0)).snapshot(
                ui::snap_id!("test.popover.toggle"),
                Some(ui::snap_id!("test.popover")),
            );
            let row = div()
                .h(px(30.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(13.0))
                .child(div().flex_none().w(px(16.0)).h(px(16.0)))
                .child(label_box)
                .child(toggle);
            let mut panel = div()
                .min_w(px(eff_min))
                .p(px(8.0))
                .border_1()
                .flex()
                .flex_col()
                .snapshot(ui::snap_id!("test.popover"), None)
                .child(row);
            panel.style().max_size.width = Some(px(self.max_w).into());
            panel.style().overflow.x = Some(Overflow::Hidden);

            let pane_w = self.pane_size.0;
            let suppress = self.suppress;
            let placed_cell = self.placed.clone();
            let popover = measured_popover(panel, move |measured| {
                if suppress {
                    return None;
                }
                let w = f32::from(measured.width);
                let h = f32::from(measured.height);
                let x = (pane_w - 8.0 - w).max(8.0).round();
                Some(Bounds::new(point(px(x), px(40.0)), size(px(w), px(h))))
            })
            .min_width(px(self.min_w))
            .max_width(px(self.max_w))
            .on_placed(move |rect| {
                placed_cell.set(match rect {
                    Some(bounds) => PlacedSlot::Visible(bounds),
                    None => PlacedSlot::Hidden,
                });
            });

            let pane = div()
                .absolute()
                .inset_s(px(self.pane_origin.0), Direction::Ltr)
                .top(px(self.pane_origin.1))
                .w(px(self.pane_size.0))
                .h(px(self.pane_size.1))
                .child(popover);

            div().relative().size_full().child(pane)
        }
    }

    #[test]
    fn measured_popover_grows_clamps_narrow_and_translates_container_origin_once() {
        let cases = [
            (
                "wide_long_label",
                (0.0, 0.0),
                (960.0, 400.0),
                192.0,
                944.0,
                "Zeilennummerierung abbrechen",
            ),
            (
                "narrow_below_min_width",
                (0.0, 0.0),
                (176.0, 400.0),
                192.0,
                160.0,
                "Cancel line number",
            ),
            (
                "nonzero_container_origin",
                (850.0, 84.0),
                (400.0, 400.0),
                192.0,
                384.0,
                "Cancel line number",
            ),
        ];

        for (name, pane_origin, pane_size, min_w, max_w, label) in cases {
            let platform = HeadlessPlatform::new(1400, 600, 1.0);
            let app =
                Application::with_platform(platform.clone()).run_embedded(register_test_fonts);
            let placed = Rc::new(Cell::new(PlacedSlot::Pending));
            let placed_for_view = placed.clone();
            let win = app
                .update(|cx| {
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(1400.0), px(600.0)),
                            ))),
                            ..Default::default()
                        },
                        |_, cx| {
                            cx.new(|_| PopoverHost {
                                pane_origin,
                                pane_size,
                                min_w,
                                max_w,
                                label,
                                suppress: false,
                                placed: placed_for_view,
                            })
                        },
                    )
                })
                .expect("open window");
            let hw = platform.windows().into_iter().next().expect("window");
            platform.run_until_parked();
            hw.request_frame();
            platform.run_until_parked();

            let (panel_bounds, toggle_bounds) = app.update(|cx| {
                win.update(cx, |_, w, _| {
                    let snap = w.frame_snapshot();
                    (
                        snap.elements["test.popover"].bounds,
                        snap.elements["test.popover.toggle"].bounds,
                    )
                })
                .expect("snapshot")
            });
            let PlacedSlot::Visible(pane_local) = placed.get() else {
                panic!("{name}: on_placed must populate Visible on frame 1");
            };
            assert!(
                (panel_bounds.x - (pane_origin.0 + f32::from(pane_local.origin.x))).abs() <= 1.0,
                "{name}: window x {} != pane_origin {} + local {}",
                panel_bounds.x,
                pane_origin.0,
                f32::from(pane_local.origin.x),
            );
            assert!(
                (panel_bounds.y - (pane_origin.1 + f32::from(pane_local.origin.y))).abs() <= 1.0,
                "{name}: window y {} != pane_origin {} + local {}",
                panel_bounds.y,
                pane_origin.1,
                f32::from(pane_local.origin.y),
            );
            assert!(
                panel_bounds.width <= max_w + 0.5,
                "{name}: panel width {} exceeded max_w {max_w}",
                panel_bounds.width,
            );
            assert!(
                toggle_bounds.width >= 27.5 && toggle_bounds.width <= 28.5,
                "{name}: toggle width must stay 28px, got {}",
                toggle_bounds.width,
            );
            assert!(
                toggle_bounds.x + toggle_bounds.width <= panel_bounds.x + panel_bounds.width - 8.5,
                "{name}: toggle right {} overflowed panel inner right {}",
                toggle_bounds.x + toggle_bounds.width,
                panel_bounds.x + panel_bounds.width - 9.0,
            );
            if name == "wide_long_label" {
                assert!(
                    panel_bounds.width > min_w + 20.0,
                    "{name}: wide popover should expand past {min_w}px for long label, got {}",
                    panel_bounds.width,
                );
            }
        }
    }

    #[test]
    fn measured_popover_is_pending_before_first_prepaint_and_suppresses_when_unplaced() {
        let platform = HeadlessPlatform::new(800, 400, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(register_test_fonts);
        let placed = Rc::new(Cell::new(PlacedSlot::Pending));
        // Before any frame runs, callers see Pending so hit shielding can fail closed.
        assert_eq!(placed.get(), PlacedSlot::Pending);
        let placed_for_view = placed.clone();
        let win = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(800.0), px(400.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| PopoverHost {
                            pane_origin: (0.0, 0.0),
                            pane_size: (800.0, 400.0),
                            min_w: 192.0,
                            max_w: 784.0,
                            label: "Hidden when anchor clipped",
                            suppress: true,
                            placed: placed_for_view,
                        })
                    },
                )
            })
            .expect("open window");
        let hw = platform.windows().into_iter().next().expect("window");
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();

        assert_eq!(placed.get(), PlacedSlot::Hidden);
        let has_popover = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot().elements.contains_key("test.popover")
            })
            .expect("snapshot")
        });
        assert!(
            !has_popover,
            "suppressed MeasuredPopover must not prepaint or paint its child"
        );
    }

    #[test]
    fn measured_popover_resolves_physical_origin_in_rtl_and_offset_parent() {
        let placed = Rc::new(Cell::new(PlacedSlot::Pending));
        let placed_for_view = placed.clone();
        let platform = HeadlessPlatform::new(1280, 400, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(register_test_fonts);
        let win = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(400.0)),
                        ))),
                        ..Default::default()
                    },
                    |window, cx| {
                        window.set_root_layout_direction(Direction::Rtl);
                        cx.new(|_| PopoverHost {
                            pane_origin: (120.0, 40.0),
                            pane_size: (800.0, 320.0),
                            min_w: 176.0,
                            max_w: 784.0,
                            label: "Short",
                            suppress: false,
                            placed: placed_for_view,
                        })
                    },
                )
            })
            .expect("open window");
        let hw = platform.windows().into_iter().next().expect("window");
        platform.run_until_parked();
        hw.request_frame();
        platform.run_until_parked();

        let PlacedSlot::Visible(reported) = placed.get() else {
            panic!("expected Visible RTL bounds, got {:?}", placed.get());
        };
        let panel = app.update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot().elements["test.popover"].bounds
            })
            .expect("snapshot")
        });
        assert!(
            (panel.x - (120.0 + f32::from(reported.origin.x))).abs() <= 0.5,
            "RTL MeasuredPopover must translate from physical parent origin 120.0, not right edge: panel={panel:?} reported={reported:?}",
        );
        assert!(
            (panel.y - (40.0 + f32::from(reported.origin.y))).abs() <= 0.5,
            "RTL MeasuredPopover y mismatch: panel={panel:?} reported={reported:?}",
        );
    }
}

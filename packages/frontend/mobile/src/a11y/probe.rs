//! Zero-style prepaint element that records layout bounds for accessibility nodes.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use affine_client::AccessibilityBounds;
use ui::{
    AbsoluteLength, App, Bounds, DefiniteLength, Edges, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Length, Pixels, Position, SharedString, Style,
    Window, px,
};

/// Shared per-frame map from accessibility node ID to real post-layout painted bounds.
pub type A11yBoundsMap = Rc<RefCell<HashMap<SharedString, AccessibilityBounds>>>;

/// Zero-style prepaint probe that records its parent container's layout bounds.
struct A11yBoundsProbe {
    id: SharedString,
    map: A11yBoundsMap,
    border: f32,
    clipped: bool,
}

impl Element for A11yBoundsProbe {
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
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(Length::Definite(DefiniteLength::Absolute(
                AbsoluteLength::Pixels(Pixels::ZERO),
            ))),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let bounds = bounds.dilate(px(self.border));
        let bounds = if self.clipped {
            bounds.intersect(&window.content_mask().bounds)
        } else {
            bounds
        };
        let x: f32 = bounds.origin.x.into();
        let y: f32 = bounds.origin.y.into();
        let w: f32 = bounds.size.width.into();
        let h: f32 = bounds.size.height.into();
        self.map.borrow_mut().insert(
            self.id.clone(),
            AccessibilityBounds {
                x,
                y,
                width: w.max(0.0),
                height: h.max(0.0),
            },
        );
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

/// Zero-paint prepaint probe that records its parent container's real bounds for `id`.
pub fn a11y_bounds_probe(id: impl Into<SharedString>, map: A11yBoundsMap) -> impl IntoElement {
    a11y_bounds_probe_border(id, map, 0.0)
}

/// Zero-paint prepaint probe expanding recorded bounds by `border` pixels on each edge.
pub fn a11y_bounds_probe_border(
    id: impl Into<SharedString>,
    map: A11yBoundsMap,
    border: f32,
) -> impl IntoElement {
    bounds_probe(id, map, border, false)
}

/// Record the part of a control that the scroll viewport exposes.
pub(crate) fn a11y_bounds_probe_clipped(
    id: impl Into<SharedString>,
    map: A11yBoundsMap,
) -> impl IntoElement {
    bounds_probe(id, map, 0.0, true)
}

pub(crate) fn a11y_bounds_probe_clipped_border(
    id: impl Into<SharedString>,
    map: A11yBoundsMap,
    border: f32,
) -> impl IntoElement {
    bounds_probe(id, map, border, true)
}

fn bounds_probe(
    id: impl Into<SharedString>,
    map: A11yBoundsMap,
    border: f32,
    clipped: bool,
) -> A11yBoundsProbe {
    A11yBoundsProbe {
        id: id.into(),
        map,
        border,
        clipped,
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::HashMap, rc::Rc};

    use affine_client::AccessibilityBounds;
    use ui::{
        AppContext, Application, Bounds, Context, HeadlessPlatform, IntoElement, ParentElement,
        Render, Styled, Window, WindowBounds, WindowOptions, div, point, px, size,
    };

    use super::{
        A11yBoundsMap, a11y_bounds_probe, a11y_bounds_probe_border, a11y_bounds_probe_clipped,
        a11y_bounds_probe_clipped_border,
    };

    struct ProbeTestView {
        map: A11yBoundsMap,
    }

    impl Render for ProbeTestView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.map.borrow_mut().clear();
            div()
                .w(px(200.0))
                .h(px(120.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .relative()
                        .w(px(100.0))
                        .h(px(40.0))
                        .child(a11y_bounds_probe("probe.plain", self.map.clone()))
                        .child(a11y_bounds_probe_border(
                            "probe.border",
                            self.map.clone(),
                            2.0,
                        )),
                )
                .child(
                    div().w(px(100.0)).h(px(50.0)).overflow_hidden().child(
                        div()
                            .relative()
                            .mt(px(30.0))
                            .w(px(100.0))
                            .h(px(40.0))
                            .child(a11y_bounds_probe_clipped("probe.clipped", self.map.clone()))
                            .child(a11y_bounds_probe_clipped_border(
                                "probe.clipped_border",
                                self.map.clone(),
                                1.0,
                            )),
                    ),
                )
        }
    }

    #[test]
    fn probe_records_expected_bounds_without_affecting_flex_gap_layout() {
        let map: A11yBoundsMap = Rc::new(RefCell::new(HashMap::new()));
        let platform = HeadlessPlatform::new(200, 120, 1.0);
        let shared = map.clone();
        let _app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(200.0), px(120.0)),
                    ))),
                    ..WindowOptions::default()
                },
                move |_, cx| cx.new(|_| ProbeTestView { map: shared }),
            )
            .unwrap();
        });
        platform.windows()[0].request_frame();
        platform.run_until_parked();

        let recorded = map.borrow();
        let cases = [
            (
                "probe.plain",
                AccessibilityBounds {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 40.0,
                },
            ),
            (
                "probe.border",
                AccessibilityBounds {
                    x: -2.0,
                    y: -2.0,
                    width: 104.0,
                    height: 44.0,
                },
            ),
            (
                "probe.clipped",
                AccessibilityBounds {
                    x: 0.0,
                    y: 76.0,
                    width: 100.0,
                    height: 20.0,
                },
            ),
            (
                "probe.clipped_border",
                AccessibilityBounds {
                    x: 0.0,
                    y: 75.0,
                    width: 100.0,
                    height: 21.0,
                },
            ),
        ];
        for (id, expected) in cases {
            assert_eq!(recorded.get(id), Some(&expected), "mismatch for {id}");
        }
    }
}

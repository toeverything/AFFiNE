//! Paint an element turned around its center.
//!
//! A turn changes only the paint transformation, so layout, hit testing, and the bounds of the
//! element stay as they are. Drive the angle from a [`crate::ScalarTransition`] with a
//! [`crate::motion::MotionPreset`], for example a disclosure arrow that turns over 200 ms:
//!
//! ```ignore
//! use ui_kit::{MotionPolicy, ScalarTransition, motion::ROW_CHEVRON_ROTATE, rotated};
//!
//! // On toggle: 0 is collapsed, 1 is expanded.
//! turn.set_target(if expanded { 1.0 } else { 0.0 }, now_ms, ROW_CHEVRON_ROTATE, policy);
//! // While rendering: CSS `rotate(-90deg)` when collapsed, `none` when expanded.
//! let angle = (turn.sample(now_ms) - 1.0) * std::f32::consts::FRAC_PI_2;
//! if turn.is_active(now_ms) {
//!     window.request_animation_frame();
//! }
//! rotated(svg().data(icons::ARROW_DOWN_SMALL.svg.as_bytes()).size(px(16.0)), angle)
//! ```

use ui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, ScaledPixels, TransformationMatrix, Window, point, radians,
};

/// An element that paints its child turned by an angle around the center of the child.
pub struct Rotated {
    child: AnyElement,
    angle: f32,
}

/// Paint `child` turned by `angle` radians around its center. A positive angle turns clockwise on
/// the screen, as a CSS `rotate()` does.
pub fn rotated(child: impl IntoElement, angle: f32) -> Rotated {
    Rotated {
        child: child.into_any_element(),
        angle,
    }
}

impl Element for Rotated {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.child.prepaint(window, app);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        let center = bounds.center();
        let (x, y) = (f32::from(center.x), f32::from(center.y));
        let transform = TransformationMatrix::unit()
            .translate(point(ScaledPixels(x), ScaledPixels(y)))
            .rotate(radians(self.angle))
            .translate(point(ScaledPixels(-x), ScaledPixels(-y)));
        window.with_paint_transformation(transform, |window| self.child.paint(window, app));
    }
}

#[cfg(test)]
mod tests {
    use ui::{
        AnyElement, App, AppContext, Application, Bounds, Context, Element, ElementId,
        GlobalElementId, HeadlessPlatform, InspectorElementId, IntoElement, LayoutId, Pixels,
        Render, ScaledPixels, TransformationMatrix, Window, WindowBounds, WindowOptions, div,
        point, prelude::*, px, rgb, size,
    };

    use super::rotated;
    use crate::TransformOpacityLayer;

    /// Paints its child through a [`TransformOpacityLayer`].
    struct Layer(TransformOpacityLayer, AnyElement);

    impl Element for Layer {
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
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            window: &mut Window,
            app: &mut App,
        ) -> (LayoutId, ()) {
            (self.1.request_layout(window, app), ())
        }

        fn prepaint(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            _: Bounds<Pixels>,
            _: &mut (),
            window: &mut Window,
            app: &mut App,
        ) {
            self.1.prepaint(window, app);
        }

        fn paint(
            &mut self,
            _: Option<&GlobalElementId>,
            _: Option<&InspectorElementId>,
            _: Bounds<Pixels>,
            _: &mut (),
            _: &mut (),
            window: &mut Window,
            app: &mut App,
        ) {
            let child = &mut self.1;
            self.0.paint(window, |window| child.paint(window, app));
        }
    }

    struct Painted;

    impl Render for Painted {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let layer = TransformOpacityLayer {
                transform: TransformationMatrix::unit()
                    .translate(point(ScaledPixels(100.0), ScaledPixels(50.0))),
                opacity: 0.5,
                is_active: true,
            };
            div()
                .flex()
                .flex_col()
                .child(rotated(
                    div()
                        .w(px(40.0))
                        .h(px(20.0))
                        .snapshot(ui::snap_id!("turned"), None),
                    std::f32::consts::FRAC_PI_2,
                ))
                .child(Layer(
                    layer,
                    div()
                        .size(px(30.0))
                        .bg(rgb(0x336699))
                        .snapshot(ui::snap_id!("layer"), None)
                        .into_any_element(),
                ))
        }
    }

    #[test]
    fn rotated_and_transform_opacity_layer_snapshots_paint_through_the_transform() {
        let platform = HeadlessPlatform::new(300, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let window = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(300.0), px(200.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Painted),
                )
            })
            .expect("open window");
        platform.run_until_parked();
        platform.windows()[0].request_frame();
        platform.run_until_parked();
        let frame = app
            .update(|cx| window.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .expect("snapshot");
        // (id, layout box, paint box, opacity, transformed, solid background)
        let cases = [
            (
                "turned",
                [0.0, 0.0, 40.0, 20.0],
                [10.0, -10.0, 20.0, 40.0],
                1.0,
                true,
                None,
            ),
            (
                "layer",
                [0.0, 20.0, 30.0, 30.0],
                [100.0, 70.0, 30.0, 30.0],
                0.5,
                true,
                Some([0x33, 0x66, 0x99, 0xff]),
            ),
        ];
        for (id, layout, painted, opacity, transformed, bg) in cases {
            let el = &frame.elements[id];
            let paint = el.paint.as_ref().expect("paint");
            let close = |r: ui::SnapshotRect, e: [f32; 4]| {
                [r.x - e[0], r.y - e[1], r.width - e[2], r.height - e[3]]
                    .iter()
                    .all(|d| d.abs() < 1e-3)
            };
            assert!(close(el.bounds, layout), "{id} layout {:?}", el.bounds);
            assert!(
                close(paint.bounds, painted),
                "{id} paint {:?}",
                paint.bounds
            );
            assert_eq!(
                (paint.opacity, paint.transform.is_some(), paint.bg_rgba),
                (opacity, transformed, bg),
                "{id}"
            );
            assert_eq!(
                (
                    paint.padding,
                    paint.corner_radii,
                    paint.font_size,
                    paint.has_shadow
                ),
                (None, None, None, None),
                "{id}: unset style values stay None"
            );
        }
    }
}

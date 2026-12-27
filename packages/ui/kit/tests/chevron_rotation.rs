//! Disclosure arrows: the angle of each rotation preset at each 50 ms frame against the CSS curve
//! of the source, and the paint transformation of a turned element in a headless window.

use std::{cell::RefCell, f32::consts::PI, rc::Rc};

use ui::{
    Application, Bounds, Context, HeadlessPlatform, IntoElement, Render, Window, WindowBounds,
    WindowHandle, WindowOptions, div, hsla, point, prelude::*, px, size,
};
use ui_kit::{
    MotionPolicy, ScalarTransition,
    motion::{CHEVRON_ROTATE, MotionPreset, ROW_CHEVRON_ROTATE},
    rotated,
};

/// Progress of the CSS curves at 0, 50, 100, 150, and 200 ms of a 200 ms transition, from an
/// exact solution of `cubic-bezier()`.
const EASE: [f32; 5] = [0.0, 0.408_511, 0.802_403, 0.960_459, 1.0];
const EASE_IN_OUT: [f32; 5] = [0.0, 0.129_162, 0.5, 0.870_838, 1.0];

#[test]
fn chevron_presets_turn_like_the_source_curves_at_each_50ms_frame() {
    // `tree/node.css.ts`: a row arrow is `rotate(-90deg)` when collapsed, 0.2s `ease-in-out`.
    // `layouts/collapsible-section.css.ts`: a section triangle is `rotate(90deg)` when expanded,
    // 0.2s with the default `ease`.
    let cases: [(&str, MotionPreset, f32, f32, [f32; 5]); 4] = [
        ("row expands", ROW_CHEVRON_ROTATE, -90.0, 0.0, EASE_IN_OUT),
        ("row collapses", ROW_CHEVRON_ROTATE, 0.0, -90.0, EASE_IN_OUT),
        ("section expands", CHEVRON_ROTATE, 0.0, 90.0, EASE),
        ("section collapses", CHEVRON_ROTATE, 90.0, 0.0, EASE),
    ];
    for (case, preset, from, to, progress) in cases {
        let start_ms = 1_000.0;
        let mut turn = ScalarTransition::default();
        turn.set_target(from, 0.0, preset, MotionPolicy::LIVE);
        turn.set_target(to, start_ms, preset, MotionPolicy::LIVE);
        for (frame, expected) in progress.iter().enumerate() {
            let now_ms = start_ms + 50.0 * frame as f64;
            let degrees = turn.sample(now_ms);
            let expected = from + (to - from) * expected;
            assert!(
                (degrees - expected).abs() < 1e-3,
                "{case} at {} ms: {degrees} != {expected}",
                50 * frame
            );
            assert_eq!(
                turn.is_active(now_ms),
                frame < 4,
                "{case} at {} ms",
                50 * frame
            );
        }
    }
}

#[test]
fn chevron_presets_snap_without_motion() {
    for preset in [ROW_CHEVRON_ROTATE, CHEVRON_ROTATE] {
        for policy in [MotionPolicy::INSTANT, MotionPolicy::REDUCED] {
            let mut turn = ScalarTransition::default();
            turn.set_target(-90.0, 0.0, preset, policy);
            turn.set_target(0.0, 10.0, preset, policy);
            assert_eq!(turn.sample(10.0), 0.0);
            assert!(!turn.is_active(10.0));
        }
    }
}

struct TurnView(f32);

impl Render for TurnView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p(px(10.0)).child(rotated(
            div().size(px(20.0)).bg(hsla(0.0, 1.0, 0.5, 1.0)),
            self.0,
        ))
    }
}

const SCALE: f32 = 2.0;

/// Paints one turned square and returns its device-pixel bounds and paint transformation.
fn painted_square(angle: f32) -> (Bounds<f32>, [[f32; 2]; 2], [f32; 2]) {
    let platform = HeadlessPlatform::new(64, 64, SCALE);
    let handle: Rc<RefCell<Option<WindowHandle<TurnView>>>> = Rc::default();
    let handle_out = handle.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(64.0), px(64.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|_| TurnView(angle)),
            )
            .expect("open headless window");
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle.borrow_mut().take().expect("window handle");
    platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window")
        .request_frame();
    app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                let quads = &window.rendered_scene().quads;
                assert_eq!(quads.len(), 1, "one painted square");
                let quad = &quads[0];
                let bounds = Bounds::new(
                    point(quad.bounds.origin.x.as_f32(), quad.bounds.origin.y.as_f32()),
                    size(
                        quad.bounds.size.width.as_f32(),
                        quad.bounds.size.height.as_f32(),
                    ),
                );
                (
                    bounds,
                    quad.transformation.rotation_scale,
                    quad.transformation.translation,
                )
            })
            .expect("window")
    })
}

#[test]
fn rotated_turns_its_child_around_its_center_and_keeps_its_layout() {
    for degrees in [0.0_f32, 90.0, -90.0, 45.0, 180.0] {
        let angle = degrees * PI / 180.0;
        let (bounds, m, t) = painted_square(angle);
        assert_eq!(
            (
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width,
                bounds.size.height
            ),
            (20.0, 20.0, 40.0, 40.0),
            "{degrees}°: layout bounds in device pixels"
        );
        let (sin, cos) = angle.sin_cos();
        let expected = [[cos, -sin], [sin, cos]];
        for (row, expected_row) in m.iter().zip(expected) {
            for (value, expected) in row.iter().zip(expected_row) {
                assert!((value - expected).abs() < 1e-5, "{degrees}°: {m:?}");
            }
        }
        let center = [40.0_f32, 40.0];
        for axis in 0..2 {
            let mapped = m[axis][0] * center[0] + m[axis][1] * center[1] + t[axis];
            assert!(
                (mapped - center[axis]).abs() < 1e-3,
                "{degrees}°: the center moves to {mapped} on axis {axis}"
            );
        }
    }
}

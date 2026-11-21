//! Resize handles: the width that a drag resolves, the hit area that each dock places, and the
//! presses, hover lines, mirroring, and snapshots of two handles in a headless window.

use std::{cell::RefCell, rc::Rc};

use ui::{
    Application, Bounds, Context, Direction, HeadlessPlatform, HeadlessWindow, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, PlatformInput, Render, Window, WindowBounds,
    WindowHandle, WindowOptions, div, hsla, point, prelude::*, px, size,
};
use ui_kit::{HitDock, ResizeEdge, ResizeHitSpan, hit_span, resize_handle, resolve_width};

use ResizeEdge::{InlineEnd, InlineStart};

#[test]
fn resolve_width_follows_edge_and_direction_and_clamps_to_range() {
    let cases = [
        // (edge, direction, start_x, pointer_x, min, max, expected)
        (InlineEnd, Direction::Ltr, 300.0, 340.0, 248.0, 480.0, 340.0),
        (InlineEnd, Direction::Ltr, 300.0, 260.0, 248.0, 480.0, 260.0),
        (
            InlineStart,
            Direction::Ltr,
            600.0,
            560.0,
            320.0,
            1400.0,
            340.0,
        ),
        (
            InlineStart,
            Direction::Ltr,
            600.0,
            640.0,
            320.0,
            1400.0,
            320.0,
        ),
        (InlineEnd, Direction::Rtl, 500.0, 460.0, 248.0, 480.0, 340.0),
        (
            InlineStart,
            Direction::Rtl,
            200.0,
            160.0,
            248.0,
            480.0,
            260.0,
        ),
        (InlineEnd, Direction::Ltr, 300.0, 900.0, 248.0, 480.0, 480.0),
        (InlineEnd, Direction::Ltr, 300.0, 0.0, 248.0, 480.0, 248.0),
        // A narrow window can give a maximum below the minimum.
        (InlineStart, Direction::Ltr, 600.0, 0.0, 320.0, 200.0, 320.0),
        (InlineEnd, Direction::Rtl, 600.0, 0.0, 320.0, 200.0, 320.0),
    ];
    for (edge, direction, start_x, pointer_x, min, max, expected) in cases {
        let width = resolve_width(300.0, start_x, pointer_x, edge, direction, min, max);
        assert_eq!(
            width, expected,
            "{edge:?} {direction:?} {start_x} -> {pointer_x} in {min}..={max}"
        );
    }
}

#[test]
fn hit_span_places_hit_area_and_seam_line_for_each_dock() {
    let span = |hit_start, line_offset| ResizeHitSpan {
        hit_start,
        hit_width: 8.0,
        line_offset,
    };
    let inside = |outside_bleed| HitDock::Inside { outside_bleed };
    let cases = [
        // (seam, line, edge, dock, expected)
        (960.0, 2.0, InlineStart, HitDock::Centered, span(956.0, 3.0)),
        (960.0, 4.0, InlineStart, HitDock::Centered, span(956.0, 2.0)),
        (960.0, 2.0, InlineStart, inside(2.0), span(958.0, 1.0)),
        (960.0, 4.0, InlineStart, inside(2.0), span(958.0, 0.0)),
        (960.0, 2.0, InlineStart, inside(0.0), span(960.0, 0.0)),
        (960.0, 4.0, InlineStart, inside(0.0), span(960.0, 0.0)),
        (240.0, 2.0, InlineEnd, HitDock::Centered, span(236.0, 3.0)),
        (240.0, 4.0, InlineEnd, inside(2.0), span(234.0, 4.0)),
        (240.0, 2.0, InlineEnd, inside(0.0), span(232.0, 6.0)),
        // A bleed past half the hit area clamps to the centered placement.
        (960.0, 2.0, InlineStart, inside(9.0), span(956.0, 3.0)),
        (960.0, 2.0, InlineStart, inside(-3.0), span(960.0, 0.0)),
        // A seam at the container start keeps the hit area inside the container.
        (0.0, 2.0, InlineStart, HitDock::Centered, span(0.0, 0.0)),
        (0.0, 4.0, InlineEnd, HitDock::Centered, span(0.0, 0.0)),
    ];
    for (seam, line, edge, dock, expected) in cases {
        assert_eq!(
            hit_span(seam, 8.0, line, edge, dock),
            expected,
            "{edge:?} {dock:?} seam {seam} line {line}"
        );
    }
}

const WIDTH: f32 = 800.0;
const START_SEAM: f32 = 200.0;
const END_SEAM: f32 = 600.0;

#[derive(Clone, Copy)]
struct Setup {
    direction: Direction,
    end_dock: HitDock,
    active: bool,
}

const LTR: Setup = Setup {
    direction: Direction::Ltr,
    end_dock: HitDock::Centered,
    active: false,
};

/// A pane under two handles: one on the inline end of a start panel, one on the inline start of
/// an end panel. Each press records the name of the element that took it.
struct HandlesView {
    setup: Setup,
    presses: Rc<RefCell<Vec<&'static str>>>,
}

impl Render for HandlesView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let Setup {
            direction,
            end_dock,
            active,
        } = self.setup;
        let record = |name: &'static str| {
            let presses = self.presses.clone();
            move |_: &MouseDownEvent, _: &mut Window, _: &mut ui::App| {
                presses.borrow_mut().push(name)
            }
        };
        let accent = hsla(0.6, 0.8, 0.5, 1.0);
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("pane")
                    .absolute()
                    .size_full()
                    .on_mouse_down(MouseButton::Left, record("pane"))
                    .on_mouse_down(MouseButton::Right, record("pane")),
            )
            .child(
                resize_handle("start", InlineEnd, px(START_SEAM), active)
                    .direction(direction)
                    .vertical_inset(px(10.0), px(20.0))
                    .accent(accent)
                    .snapshot(ui::snap_id!("test.start"), None)
                    .on_start(record("start")),
            )
            .child(
                resize_handle("end", InlineStart, px(END_SEAM), false)
                    .direction(direction)
                    .dock(end_dock)
                    .accent(accent)
                    .snapshot(ui::snap_id!("test.end"), None)
                    .on_start(record("end")),
            )
    }
}

struct Harness {
    app: ui::ApplicationHandle,
    handle: WindowHandle<HandlesView>,
    window: HeadlessWindow,
    presses: Rc<RefCell<Vec<&'static str>>>,
}

impl Harness {
    fn new(setup: Setup) -> Self {
        let platform = HeadlessPlatform::new(WIDTH as u32, 200, 1.0);
        let presses: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let handle_out: Rc<RefCell<Option<WindowHandle<HandlesView>>>> = Rc::default();
        let (out, view_presses) = (handle_out.clone(), presses.clone());
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(WIDTH), px(200.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|_| HandlesView {
                            setup,
                            presses: view_presses,
                        })
                    },
                )
                .expect("open headless window");
            *out.borrow_mut() = Some(window);
        });
        let handle = handle_out.borrow_mut().take().expect("window handle");
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();
        Self {
            app,
            handle,
            window,
            presses,
        }
    }

    fn press(&self, x: f32, button: MouseButton) -> Vec<&'static str> {
        self.presses.borrow_mut().clear();
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                position: point(px(x), px(100.0)),
                button,
                click_count: 1,
                ..Default::default()
            }));
        self.presses.borrow().clone()
    }

    /// Moves the pointer to `x` and returns the inline starts and widths of the painted lines.
    fn hover_lines(&self, x: f32) -> Vec<(f32, f32)> {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(100.0)),
                ..Default::default()
            }));
        self.window.request_frame();
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| {
                    window
                        .rendered_scene()
                        .quads
                        .iter()
                        .map(|q| (q.bounds.origin.x.as_f32(), q.bounds.size.width.as_f32()))
                        .collect()
                })
                .expect("window")
        })
    }

    fn bounds(&self, id: &str) -> (f32, f32, f32, f32) {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| {
                    let b = window.frame_snapshot().elements[id].bounds;
                    (b.x, b.y, b.width, b.height)
                })
                .expect("window")
        })
    }
}

#[test]
fn handles_take_left_presses_in_their_hit_areas_and_pass_the_rest_to_the_pane() {
    let inside = |outside_bleed| Setup {
        end_dock: HitDock::Inside { outside_bleed },
        ..LTR
    };
    let cases = [
        // (setup, x, button, presses)
        (LTR, START_SEAM, MouseButton::Left, vec!["start"]),
        (LTR, START_SEAM - 4.0, MouseButton::Left, vec!["start"]),
        (LTR, START_SEAM + 3.5, MouseButton::Left, vec!["start"]),
        (LTR, START_SEAM - 5.0, MouseButton::Left, vec!["pane"]),
        (LTR, START_SEAM, MouseButton::Right, vec![]),
        (LTR, END_SEAM - 3.0, MouseButton::Left, vec!["end"]),
        (inside(2.0), END_SEAM - 3.0, MouseButton::Left, vec!["pane"]),
        (inside(2.0), END_SEAM - 1.0, MouseButton::Left, vec!["end"]),
        (inside(0.0), END_SEAM - 3.0, MouseButton::Left, vec!["pane"]),
        (inside(0.0), END_SEAM - 1.0, MouseButton::Left, vec!["pane"]),
        (inside(0.0), END_SEAM + 0.5, MouseButton::Left, vec!["end"]),
    ];
    for (setup, x, button, expected) in cases {
        let harness = Harness::new(setup);
        assert_eq!(
            harness.press(x, button),
            expected,
            "{:?} press {button:?} at {x}",
            setup.end_dock
        );
    }
}

#[test]
fn hovering_one_handle_lights_only_its_own_seam_line() {
    let harness = Harness::new(LTR);
    let cases = [
        (100.0, vec![]),
        (START_SEAM, vec![(START_SEAM - 1.0, 2.0)]),
        (END_SEAM, vec![(END_SEAM - 1.0, 2.0)]),
        (400.0, vec![]),
    ];
    for (x, expected) in cases {
        assert_eq!(harness.hover_lines(x), expected, "hover at {x}");
    }
    let active = Harness::new(Setup {
        active: true,
        ..LTR
    });
    assert_eq!(
        active.hover_lines(400.0),
        vec![(START_SEAM - 2.0, 4.0)],
        "an active handle paints its wide line without hover"
    );
}

#[test]
fn handle_snapshots_report_hit_areas_mirrored_for_rtl_with_vertical_insets() {
    let cases = [
        (Direction::Ltr, START_SEAM - 4.0, END_SEAM - 4.0),
        (
            Direction::Rtl,
            WIDTH - START_SEAM - 4.0,
            WIDTH - END_SEAM - 4.0,
        ),
    ];
    for (direction, start_x, end_x) in cases {
        let harness = Harness::new(Setup { direction, ..LTR });
        assert_eq!(
            harness.bounds("test.start"),
            (start_x, 10.0, 8.0, 170.0),
            "{direction:?}"
        );
        assert_eq!(
            harness.bounds("test.end"),
            (end_x, 0.0, 8.0, 200.0),
            "{direction:?}"
        );
    }
}

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use ui::{
    Application, Bounds, Context, HeadlessPlatform, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Render, ScrollDelta, ScrollEvent,
    ScrollSource, TouchEvent, TouchGesture, TouchId, TouchPhase, Window, WindowBounds,
    WindowHandle, WindowOptions, div, point, prelude::*, px, rgb, size,
};

struct TouchProbeView {
    downs: Rc<RefCell<Vec<usize>>>,
    ups: Rc<RefCell<Vec<usize>>>,
}

const PRESS_TARGETS: [(f32, u32); 2] = [(43.0, 0x0000ff), (195.0, 0xff0000)];

#[derive(Default)]
struct PressProbe {
    frames: Cell<usize>,
    clicks: Cell<usize>,
    gestures: Cell<usize>,
    mouse_down: Cell<bool>,
}

struct PressView {
    probe: Rc<PressProbe>,
    panning: bool,
}

impl Render for PressView {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.probe.frames.set(self.probe.frames.get() + 1);
        let touching = window.active_touch_count() > 0;
        let gestures = window.take_touch_gestures();
        self.probe.gestures.set(gestures.len());
        self.panning = touching
            && (self.panning
                || gestures
                    .iter()
                    .any(|gesture| matches!(gesture, TouchGesture::PanStart { .. })));
        let pressed = if window.last_input_was_touch() {
            touching && !self.panning
        } else {
            self.probe.mouse_down.get()
        };
        let position = window.mouse_position();
        div()
            .size_full()
            .bg(rgb(0xeeeeee))
            .children(
                PRESS_TARGETS
                    .into_iter()
                    .enumerate()
                    .map(|(index, (x, color))| {
                        let bounds =
                            Bounds::new(point(px(x), px(168.0)), size(px(152.0), px(64.0)));
                        let down = self.probe.clone();
                        let up = self.probe.clone();
                        let click = self.probe.clone();
                        div()
                            .id(("press-target", index))
                            .absolute()
                            .left(bounds.origin.x)
                            .top(bounds.origin.y)
                            .w(bounds.size.width)
                            .h(bounds.size.height)
                            .rounded(px(12.0))
                            .bg(rgb(if pressed && bounds.contains(&position) {
                                color
                            } else {
                                0xffffff
                            }))
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                down.mouse_down.set(true)
                            })
                            .on_mouse_up(MouseButton::Left, move |_, _, _| up.mouse_down.set(false))
                            .on_click(move |_, _, _| click.clicks.set(click.clicks.get() + 1))
                    }),
            )
    }
}

#[test]
fn press_frames_follow_touch_and_mouse_lifecycles_and_settle_when_idle() {
    let platform = HeadlessPlatform::new(390, 844, 2.0);
    let probe = Rc::new(PressProbe::default());
    let handle = Rc::new(Cell::new(None));
    let app = Application::with_platform(platform.clone()).run_embedded({
        let handle = handle.clone();
        let probe = probe.clone();
        move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(390.0), px(844.0)),
                ))),
                ..WindowOptions::default()
            };
            handle.set(Some(
                cx.open_window(options, |window, cx| {
                    window.set_touch_gestures_enabled(true);
                    cx.new(|_| PressView {
                        probe,
                        panning: false,
                    })
                })
                .expect("open headless window"),
            ));
        }
    });
    let window = handle.take().expect("window handle");
    let headless = platform.windows().pop().expect("headless window");
    headless.request_frame();

    let check = |step, frames, contacts, pressed: Option<usize>| {
        let before = probe.frames.get();
        headless.request_frame();
        let (active, markers, image) = app
            .update(|cx| {
                window.update(cx, |_, window, _| {
                    let markers = PRESS_TARGETS.map(|(_, color)| {
                        window
                            .rendered_scene()
                            .quads
                            .iter()
                            .any(|quad| quad.background == rgb(color).into())
                    });
                    let image = matches!(
                        step,
                        "second down" | "second up" | "scroll starts within target"
                    )
                    .then(|| window.render_to_image().expect("render the current scene"));
                    (window.active_touch_count(), markers, image)
                })
            })
            .expect("read window");
        assert_eq!(active, contacts, "{step}: active contacts");
        assert_eq!(probe.frames.get() - before, frames, "{step}: new frames");
        assert_eq!(markers, [pressed == Some(0), pressed == Some(1)], "{step}");
        if let Some(image) = image {
            assert_eq!(image.dimensions(), (780, 1688), "{step}");
            for (index, x, color) in [(0, 238, [0, 0, 255, 255]), (1, 542, [255, 0, 0, 255])] {
                let expected = if pressed == Some(index) {
                    color
                } else {
                    [255; 4]
                };
                assert_eq!(
                    image.get_pixel(x, 400).0,
                    expected,
                    "{step}: target {index}"
                );
            }
        }
    };

    let at = |x| point(px(x), px(200.0));
    headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: at(119.0),
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    headless.request_frame();
    headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: at(119.0),
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    }));
    check("mouse down", 1, 0, Some(0));
    headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: at(119.0),
        modifiers: Modifiers::default(),
        click_count: 1,
    }));
    check("mouse up", 1, 0, None);

    let touch = |id, phase, position| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase,
            position,
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
    };
    for (id, start, end, x, target) in [
        (1, "first down", "first up", 119.0, 0),
        (2, "second down", "second up", 119.0, 0),
        (3, "third down", "third up", 119.0, 0),
        (4, "right down", "right up", 271.0, 1),
        (5, "left down", "left up", 119.0, 0),
        (6, "right down again", "right up again", 271.0, 1),
    ] {
        touch(id, TouchPhase::Started, at(x));
        check(start, 1, 1, Some(target));
        check("stationary touch", 0, 1, Some(target));
        touch(id, TouchPhase::Ended, at(x));
        check(end, 1, 0, None);
    }
    assert_eq!(probe.clicks.get(), 7, "one click per release");

    touch(7, TouchPhase::Started, at(192.0));
    check("down beside target boundary", 1, 1, Some(0));
    for i in 1..=10 {
        touch(7, TouchPhase::Moved, at(192.0 + i as f32 / 10.0));
        check("move within target", 0, 1, Some(0));
    }
    headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: at(197.0),
        delta: ScrollDelta::Lines(point(0.0, 1.0)),
        source: ScrollSource::Pointer,
        ..ScrollEvent::default()
    }));
    check("pointer wheel during a touch", 0, 1, Some(0));
    // A move within tap slop does not redraw even across a target boundary.
    // The previous target remains visible until the next invalidation.
    touch(7, TouchPhase::Moved, at(197.0));
    check("cross target boundary without a gesture", 0, 1, Some(0));
    touch(7, TouchPhase::Cancelled, at(197.0));
    check("cancel after pointer wheel", 1, 0, None);

    touch(8, TouchPhase::Started, at(119.0));
    check("down before scroll", 1, 1, Some(0));
    touch(8, TouchPhase::Moved, point(px(119.0), px(214.0)));
    check("scroll starts within target", 1, 1, None);
    touch(8, TouchPhase::Ended, point(px(119.0), px(214.0)));
    check("scroll ends", 1, 0, None);

    touch(9, TouchPhase::Started, at(119.0));
    check("down before release beyond tap slop", 1, 1, Some(0));
    touch(9, TouchPhase::Ended, at(135.0));
    check("release beyond tap slop without a move", 1, 0, None);
    assert_eq!(probe.gestures.get(), 0, "release outside tap slop");

    for (id, phase, contacts, pressed) in [
        (10, TouchPhase::Started, 1, Some(0)),
        (11, TouchPhase::Started, 2, Some(0)),
        (12, TouchPhase::Started, 3, Some(0)),
        (12, TouchPhase::Ended, 2, Some(0)),
        (10, TouchPhase::Cancelled, 1, Some(0)),
        (11, TouchPhase::Ended, 0, None),
    ] {
        touch(id, phase, at(119.0));
        check("multitouch transition", 1, contacts, pressed);
        if phase == TouchPhase::Ended {
            assert_eq!(probe.gestures.get(), 0, "release of contact {id}");
        }
    }
    assert_eq!(probe.clicks.get(), 7, "only taps and the mouse click");

    platform.advance_clock(Duration::from_secs(1));
    platform.run_until_parked();
    for _ in 0..3 {
        check("idle", 0, 0, None);
    }
}

impl Render for TouchProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let downs = self.downs.clone();
        let ups = self.ups.clone();
        div()
            .size_full()
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, _| {
                downs.borrow_mut().push(ev.click_count);
            })
            .on_mouse_up(MouseButton::Left, move |ev: &MouseUpEvent, _, _| {
                ups.borrow_mut().push(ev.click_count);
            })
    }
}

#[test]
fn touch_gestures_opt_in_off_wasm_and_double_tap_dispatches_two_clicks_not_three() {
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let downs = Rc::new(RefCell::new(Vec::new()));
    let ups = Rc::new(RefCell::new(Vec::new()));
    let handle_cell: Rc<RefCell<Option<WindowHandle<TouchProbeView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let d = downs.clone();
    let u = ups.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|_| TouchProbeView { downs: d, ups: u }),
            )
            .expect("open headless window");
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle_cell.borrow_mut().take().expect("window handle");
    let headless = platform.windows().into_iter().next().expect("headless win");
    headless.request_frame();

    let tap_pos = point(px(120.0), px(200.0));
    let send_tap = |id: u64| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase: TouchPhase::Started,
            position: tap_pos,
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase: TouchPhase::Ended,
            position: tap_pos,
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
    };

    // Non-wasm windows disable touch gesture bridging by default.
    send_tap(1);
    assert!(
        downs.borrow().is_empty() && ups.borrow().is_empty(),
        "non-wasm window must not bridge touch taps until opted in"
    );

    // After enabling touch gestures, two physical taps must emit click_count [1, 2] (not [1, 2, 2]).
    app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                window.set_touch_gestures_enabled(true);
            })
            .expect("enable touch gestures");
    });

    send_tap(2);
    send_tap(3);

    assert_eq!(*downs.borrow(), vec![1, 2]);
    assert_eq!(*ups.borrow(), vec![1, 2]);
}

#[test]
fn touch_event_timestamp_keeps_tap_across_scheduler_stall_and_anchors_long_press_tick() {
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let downs = Rc::new(RefCell::new(Vec::new()));
    let ups = Rc::new(RefCell::new(Vec::new()));
    let handle_cell: Rc<RefCell<Option<WindowHandle<TouchProbeView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let d = downs.clone();
    let u = ups.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|_| TouchProbeView { downs: d, ups: u }),
            )
            .expect("open headless window");
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle_cell.borrow_mut().take().expect("window handle");
    let headless = platform.windows().into_iter().next().expect("headless win");
    headless.request_frame();
    app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                window.set_touch_gestures_enabled(true);
            })
            .expect("enable touch gestures");
    });

    let tap_pos = point(px(120.0), px(200.0));
    let send_at = |id: u64, phase: TouchPhase, position, ts: u64| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase,
            position,
            predicted_position: None,
            force: None,
            timestamp_ms: Some(ts),
        }));
    };

    // 1. A 16 ms tap with explicit event timestamps stays a Tap even if the scheduler clock
    //    advances past the 500 ms long-press threshold before Ended arrives (without running
    //    intermediate timers).
    send_at(1, TouchPhase::Started, tap_pos, 10_000);
    platform
        .scheduler()
        .clock()
        .advance(Duration::from_millis(600));
    send_at(1, TouchPhase::Ended, tap_pos, 10_016);
    assert_eq!(*downs.borrow(), vec![1]);
    assert_eq!(*ups.borrow(), vec![1]);

    // 2. Holding still with a large hardware timestamp anchors tick_touch_gestures so 500 ms on
    //    the scheduler clock fires LongPress accurately.
    send_at(2, TouchPhase::Started, tap_pos, 10_100);
    platform
        .scheduler()
        .clock()
        .advance(Duration::from_millis(500));
    let ticked = app.update(|cx| {
        window
            .update(cx, |_, window, cx| window.tick_touch_gestures(cx))
            .expect("tick touch gestures")
    });
    assert!(
        matches!(ticked.as_slice(), [ui::TouchGesture::LongPress { position }] if *position == tap_pos),
        "expected anchored LongPress after 500 ms hold, got {ticked:?}"
    );
    send_at(2, TouchPhase::Ended, tap_pos, 10_600);

    // 3. Sub-slop Moved jitter with extra delivery lag (20 ms scheduler vs 16 ms event delta)
    //    must not push back the Started anchor, so the single 500 ms timer still fires LongPress.
    let jitter_pos = point(px(122.0), px(200.0));
    send_at(3, TouchPhase::Started, tap_pos, 11_000);
    platform
        .scheduler()
        .clock()
        .advance(Duration::from_millis(20));
    send_at(3, TouchPhase::Moved, jitter_pos, 11_016);
    platform
        .scheduler()
        .clock()
        .advance(Duration::from_millis(480));
    let jitter_ticked = app.update(|cx| {
        window
            .update(cx, |_, window, cx| window.tick_touch_gestures(cx))
            .expect("tick touch gestures after jitter")
    });
    assert!(
        matches!(jitter_ticked.as_slice(), [ui::TouchGesture::LongPress { position }] if *position == jitter_pos),
        "sub-slop Moved lag must not swallow LongPress, got {jitter_ticked:?}"
    );
}

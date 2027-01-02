use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use ui::{
    Application, Bounds, Context, HeadlessPlatform, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Render, ScrollDelta, ScrollEvent,
    ScrollSource, TouchEvent, TouchGesture, TouchId, TouchPhase, TouchStrokeId, Window,
    WindowBounds, WindowHandle, WindowOptions, div, point, prelude::*, px, rgb, size,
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

#[derive(Default)]
struct StartProbe {
    /// For each dispatched touch event: its contact, its phase, and whether the lower and the
    /// upper box were the topmost one.
    events: RefCell<Vec<(u64, TouchPhase, [bool; 2])>>,
}

struct StartView(Rc<StartProbe>);

const HOVER_COLOR: u32 = 0x00ff00;

impl Render for StartView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let events = self.0.clone();
        let target = div()
            .id("hover-target")
            .size_full()
            .cursor_pointer()
            .hover(|style| style.bg(rgb(HOVER_COLOR)));
        div().size_full().child(target).child(
            ui::canvas(
                |bounds, window, _| {
                    let upper = Bounds::new(bounds.origin, size(px(100.0), px(100.0)));
                    [bounds, upper]
                        .map(|bounds| window.insert_hitbox(bounds, ui::HitboxBehavior::Normal).id)
                },
                move |_, boxes, window, _| {
                    window.on_mouse_event(move |event: &TouchEvent, phase, window, _| {
                        if phase == ui::DispatchPhase::Capture {
                            events.events.borrow_mut().push((
                                event.id.0,
                                event.phase,
                                boxes.map(|id| id.is_topmost(window)),
                            ));
                        }
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    }
}

#[test]
fn listeners_get_only_the_first_touch_start_and_no_hover_style() {
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let probe = Rc::new(StartProbe::default());
    let handle = Rc::new(Cell::new(None));
    let app = Application::with_platform(platform.clone()).run_embedded({
        let (handle, probe) = (handle.clone(), probe.clone());
        move |cx| {
            let window = cx.open_window(WindowOptions::default(), |window, cx| {
                window.set_touch_gestures_enabled(true);
                cx.new(|_| StartView(probe))
            });
            handle.set(Some(window.expect("open headless window")));
        }
    });
    let window: WindowHandle<StartView> = handle.take().expect("window handle");
    let headless = platform.windows().pop().expect("headless window");
    headless.request_frame();
    let touch = |id, phase, x, y| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase,
            position: point(px(x), px(y)),
            ..TouchEvent::default()
        }));
        headless.request_frame();
    };
    for (id, x, topmost) in [(1, 50.0, [false, true]), (3, 200.0, [true, false])] {
        touch(id, TouchPhase::Started, x, 50.0);
        touch(id + 1, TouchPhase::Started, 300.0, 300.0);
        touch(id, TouchPhase::Moved, x + 60.0, 50.0);
        touch(id + 1, TouchPhase::Ended, 300.0, 300.0);
        touch(id, TouchPhase::Ended, x + 60.0, 50.0);
        assert_eq!(
            probe.events.take(),
            [(id, TouchPhase::Started, topmost)],
            "touch at {x}"
        );
    }
    touch(5, TouchPhase::Started, 200.0, 50.0);
    let hover_color = app
        .update(|cx| {
            window.update(cx, |_, window, _| {
                let quads = &window.rendered_scene().quads;
                (quads.iter()).any(|q| q.background == rgb(HOVER_COLOR).into())
            })
        })
        .expect("read window");
    assert!(!hover_color, "a finger gives no hover style");
}

#[derive(Default)]
struct SplitStrokeProbe {
    left_taken: RefCell<Vec<TouchGesture>>,
    right_taken: RefCell<Vec<TouchGesture>>,
    renders: Cell<usize>,
}

struct SplitStrokePane {
    side: usize,
    owned: Vec<TouchStrokeId>,
    probe: Rc<SplitStrokeProbe>,
}

impl Render for SplitStrokePane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let gestures = window.take_touch_gestures_where(|id| self.owned.contains(&id));
        if self.side == 0 {
            self.probe.left_taken.borrow_mut().extend(gestures);
        } else {
            self.probe.right_taken.borrow_mut().extend(gestures);
        }
        let view = cx.entity();
        ui::canvas(
            |bounds, window, _| window.insert_hitbox(bounds, ui::HitboxBehavior::Normal).id,
            move |_, box_id, window, _| {
                let view = view.clone();
                window.on_mouse_event(move |_: &TouchEvent, phase, window, cx| {
                    if phase == ui::DispatchPhase::Capture && box_id.is_topmost(window) {
                        let stroke = window.touch_stroke();
                        view.update(cx, |this, _| this.owned.push(stroke));
                    }
                });
            },
        )
        .size_full()
    }
}

struct SplitStrokeRoot {
    left: ui::Entity<SplitStrokePane>,
    right: ui::Entity<SplitStrokePane>,
    probe: Rc<SplitStrokeProbe>,
}

impl Render for SplitStrokeRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.probe.renders.set(self.probe.renders.get() + 1);
        div()
            .flex()
            .flex_row()
            .size_full()
            .child(div().w(px(200.0)).h(px(400.0)).child(self.left.clone()))
            .child(div().w(px(200.0)).h(px(400.0)).child(self.right.clone()))
    }
}

#[test]
fn touch_stroke_routing_preserves_second_view_and_raf_outside_render_refreshes_window() {
    let platform = HeadlessPlatform::new(400, 400, 1.0);
    let probe = Rc::new(SplitStrokeProbe::default());
    let handle = Rc::new(Cell::new(None));
    let app = Application::with_platform(platform.clone()).run_embedded({
        let (handle, probe) = (handle.clone(), probe.clone());
        move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(400.0), px(400.0)),
                ))),
                ..WindowOptions::default()
            };
            let window = cx.open_window(options, |window, cx| {
                window.set_touch_gestures_enabled(true);
                let left = cx.new(|_| SplitStrokePane {
                    side: 0,
                    owned: Vec::new(),
                    probe: probe.clone(),
                });
                let right = cx.new(|_| SplitStrokePane {
                    side: 1,
                    owned: Vec::new(),
                    probe: probe.clone(),
                });
                cx.new(|_| SplitStrokeRoot { left, right, probe })
            });
            handle.set(Some(window.expect("open headless window")));
        }
    });
    let window: WindowHandle<SplitStrokeRoot> = handle.take().expect("window handle");
    let headless = platform.windows().pop().expect("headless window");
    headless.request_frame();

    let touch = |id, phase, x, y| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase,
            position: point(px(x), px(y)),
            ..TouchEvent::default()
        }));
    };
    // Tap right pane (x=300) while left pane renders first: right must receive the full stroke.
    touch(1, TouchPhase::Started, 300.0, 120.0);
    touch(1, TouchPhase::Ended, 300.0, 120.0);
    // Two strokes before a frame: stroke 1 on left, stroke 2 on right.
    touch(2, TouchPhase::Started, 80.0, 120.0);
    touch(2, TouchPhase::Ended, 80.0, 120.0);
    touch(3, TouchPhase::Started, 310.0, 140.0);
    touch(3, TouchPhase::Ended, 310.0, 140.0);
    headless.request_frame();

    assert_eq!(probe.left_taken.borrow().len(), 1, "left owns only its tap");
    assert_eq!(
        probe.right_taken.borrow().len(),
        2,
        "right owns both of its taps even though left rendered first"
    );

    // An unclaimed stroke (outside both panes) is discarded at the end of the frame.
    touch(4, TouchPhase::Started, 500.0, 120.0);
    touch(4, TouchPhase::Ended, 500.0, 120.0);
    headless.request_frame();
    let leftover = app
        .update(|cx| window.update(cx, |_, window, _| window.take_touch_gestures()))
        .expect("read leftover gestures");
    assert!(
        leftover.is_empty(),
        "unclaimed touch gestures must be cleared at the end of draw, got {leftover:?}"
    );

    // Idle frame must not re-render; calling request_animation_frame outside render must refresh.
    let idle_before = probe.renders.get();
    headless.request_frame();
    assert_eq!(
        probe.renders.get(),
        idle_before,
        "idle request_frame must not re-render root"
    );
    app.update(|cx| {
        window
            .update(cx, |_, window, _| window.request_animation_frame())
            .expect("update window");
    });
    headless.request_frame();
    assert_eq!(
        probe.renders.get(),
        idle_before + 1,
        "request_animation_frame outside render must schedule a window refresh"
    );
    headless.request_frame();
    assert_eq!(
        probe.renders.get(),
        idle_before + 1,
        "window must settle after the scheduled refresh"
    );
}

#[test]
fn cancelled_multitouch_isolates_residual_finger_unknown_ids_and_stale_long_press() {
    let platform = HeadlessPlatform::new(400, 400, 1.0);
    let probe = Rc::new(SplitStrokeProbe::default());
    let handle = Rc::new(Cell::new(None));
    let app = Application::with_platform(platform.clone()).run_embedded({
        let (handle, probe) = (handle.clone(), probe.clone());
        move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(400.0), px(400.0)),
                ))),
                ..WindowOptions::default()
            };
            let window = cx.open_window(options, |window, cx| {
                window.set_touch_gestures_enabled(true);
                let left = cx.new(|_| SplitStrokePane {
                    side: 0,
                    owned: Vec::new(),
                    probe: probe.clone(),
                });
                let right = cx.new(|_| SplitStrokePane {
                    side: 1,
                    owned: Vec::new(),
                    probe: probe.clone(),
                });
                cx.new(|_| SplitStrokeRoot { left, right, probe })
            });
            handle.set(Some(window.expect("open headless window")));
        }
    });
    let window: WindowHandle<SplitStrokeRoot> = handle.take().expect("window handle");
    let headless = platform.windows().pop().expect("headless window");
    headless.request_frame();

    let touch_at = |id, phase, x, y, ts| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase,
            position: point(px(x), px(y)),
            predicted_position: None,
            force: None,
            timestamp_ms: ts,
        }));
    };

    // 1. Unknown ID Cancelled, Moved, and Ended must not pollute modality, position, or frames.
    headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(15.0), px(25.0)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    }));
    headless.request_frame();
    let renders_before = probe.renders.get();
    let stroke_before = app
        .update(|cx| window.update(cx, |_, window, _| window.touch_stroke()))
        .expect("read initial touch stroke");
    for phase in [TouchPhase::Cancelled, TouchPhase::Moved, TouchPhase::Ended] {
        touch_at(99, phase, 250.0, 250.0, Some(500));
    }
    headless.request_frame();
    assert_eq!(
        probe.renders.get(),
        renders_before,
        "unknown touch must not refresh"
    );
    app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                assert!(!window.last_input_was_touch());
                assert_eq!(window.mouse_position(), point(px(15.0), px(25.0)));
                assert_eq!(window.active_touch_count(), 0);
                assert_eq!(window.touch_stroke(), stroke_before);
            })
            .expect("inspect window after unknown touch");
    });

    // 2. Two-finger pinch [10, 11] on left pane, cancel 10, then start 13 on right pane.
    touch_at(10, TouchPhase::Started, 60.0, 120.0, Some(1000));
    // Ignore duplicate Started events for an active ID.
    touch_at(10, TouchPhase::Started, 250.0, 250.0, Some(1005));
    app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                assert_eq!(window.active_touch_count(), 1);
                assert_eq!(window.mouse_position(), point(px(60.0), px(120.0)));
            })
            .expect("verify duplicate Started is ignored");
    });
    touch_at(11, TouchPhase::Started, 140.0, 120.0, Some(1010));
    touch_at(10, TouchPhase::Cancelled, 60.0, 120.0, Some(1020));
    headless.request_frame();
    assert!(
        probe
            .left_taken
            .borrow()
            .iter()
            .any(|g| matches!(g, TouchGesture::PinchEnd { .. })),
        "left pane receives PinchEnd on cancel"
    );
    probe.left_taken.borrow_mut().clear();
    let stroke_after_cancel = app
        .update(|cx| {
            window.update(cx, |_, window, _| {
                assert_eq!(window.active_touch_count(), 1);
                window.touch_stroke()
            })
        })
        .expect("read stroke after cancel");

    // Start new finger 13 on right pane, move and release residual 11, then tap 13.
    touch_at(13, TouchPhase::Started, 300.0, 120.0, Some(1050));
    let stroke_for_13 = app
        .update(|cx| {
            window.update(cx, |_, window, _| {
                assert_eq!(window.active_touch_count(), 2);
                assert_eq!(window.mouse_position(), point(px(300.0), px(120.0)));
                window.touch_stroke()
            })
        })
        .expect("read stroke for finger 13");
    assert_ne!(
        stroke_for_13, stroke_after_cancel,
        "new finger after cancel must advance TouchStrokeId"
    );

    touch_at(11, TouchPhase::Moved, 40.0, 40.0, Some(1060));
    app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                assert_eq!(
                    window.mouse_position(),
                    point(px(300.0), px(120.0)),
                    "residual finger move must not jump mouse_position"
                );
            })
            .expect("check mouse position after residual move");
    });
    touch_at(11, TouchPhase::Ended, 40.0, 40.0, Some(1070));
    app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                assert_eq!(window.active_touch_count(), 1);
                assert_eq!(
                    window.mouse_position(),
                    point(px(300.0), px(120.0)),
                    "residual finger end must not jump mouse_position"
                );
            })
            .expect("check mouse position after residual end");
    });
    touch_at(13, TouchPhase::Ended, 300.0, 120.0, Some(1090));
    headless.request_frame();

    assert!(
        probe.left_taken.borrow().is_empty(),
        "left pane must receive no gestures from finger 13 or residual 11, got {:?}",
        probe.left_taken.borrow()
    );
    assert_eq!(
        probe.right_taken.borrow().as_slice(),
        &[TouchGesture::Tap {
            position: point(px(300.0), px(120.0)),
            count: 1,
        }],
        "right pane must claim and receive Tap without restarting pinch"
    );
    probe.right_taken.borrow_mut().clear();

    // 3. Cancel at 200ms then new press at 300ms must not trigger old 500ms LongPress timer.
    touch_at(20, TouchPhase::Started, 300.0, 120.0, None);
    platform.advance_clock(Duration::from_millis(200));
    platform.run_until_parked();
    touch_at(20, TouchPhase::Cancelled, 300.0, 120.0, None);
    platform.advance_clock(Duration::from_millis(100));
    platform.run_until_parked();
    touch_at(21, TouchPhase::Started, 300.0, 120.0, None);
    platform.advance_clock(Duration::from_millis(200));
    platform.run_until_parked();
    headless.request_frame();
    assert!(
        probe.right_taken.borrow().is_empty(),
        "old 500ms timer must not fire LongPress at 200ms of new stroke, got {:?}",
        probe.right_taken.borrow()
    );

    // At 500ms after the new press (t=800ms), LongPress fires for the new stroke.
    platform.advance_clock(Duration::from_millis(300));
    platform.run_until_parked();
    headless.request_frame();
    assert_eq!(
        probe.right_taken.borrow().as_slice(),
        &[TouchGesture::LongPress {
            position: point(px(300.0), px(120.0)),
        }]
    );
    touch_at(21, TouchPhase::Ended, 300.0, 120.0, None);
}

#[derive(Default)]
struct ReentrantTouchProbe {
    toggled_once: Cell<bool>,
    right_starts: Cell<usize>,
    right_gestures: RefCell<Vec<TouchGesture>>,
    left_gestures: RefCell<Vec<TouchGesture>>,
}

struct ReentrantTouchView {
    probe: Rc<ReentrantTouchProbe>,
    left_strokes: Vec<TouchStrokeId>,
    right_strokes: Vec<TouchStrokeId>,
}

impl Render for ReentrantTouchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let left_taken = window.take_touch_gestures_where(|id| self.left_strokes.contains(&id));
        self.probe.left_gestures.borrow_mut().extend(left_taken);
        let right_taken = window.take_touch_gestures_where(|id| self.right_strokes.contains(&id));
        self.probe.right_gestures.borrow_mut().extend(right_taken);
        let view = cx.entity();
        let probe = self.probe.clone();
        div().size_full().child(
            ui::canvas(
                |bounds, window, _| {
                    let left = Bounds::new(bounds.origin, size(px(200.0), bounds.size.height));
                    let right = Bounds::new(
                        point(bounds.origin.x + px(200.0), bounds.origin.y),
                        size(px(200.0), bounds.size.height),
                    );
                    [
                        window.insert_hitbox(left, ui::HitboxBehavior::Normal).id,
                        window.insert_hitbox(right, ui::HitboxBehavior::Normal).id,
                    ]
                },
                move |_, [left_box, right_box], window, _| {
                    let view = view.clone();
                    let probe = probe.clone();
                    window.on_mouse_event(move |_: &TouchEvent, phase, window, cx| {
                        if phase != ui::DispatchPhase::Capture {
                            return;
                        }
                        if left_box.is_topmost(window) {
                            let stroke = window.touch_stroke();
                            view.update(cx, |this, _| this.left_strokes.push(stroke));
                            if !probe.toggled_once.replace(true) {
                                window.set_touch_gestures_enabled(false);
                                window.set_touch_gestures_enabled(true);
                            }
                        } else if right_box.is_topmost(window) {
                            probe.right_starts.set(probe.right_starts.get() + 1);
                            let stroke = window.touch_stroke();
                            view.update(cx, |this, _| this.right_strokes.push(stroke));
                        }
                    });
                },
            )
            .size_full(),
        )
    }
}

#[test]
fn reentrant_disable_reenable_in_first_touch_listener_leaves_no_ghost_contact() {
    let platform = HeadlessPlatform::new(400, 400, 1.0);
    let probe = Rc::new(ReentrantTouchProbe::default());
    let handle = Rc::new(Cell::new(None));
    let app = Application::with_platform(platform.clone()).run_embedded({
        let (handle, probe) = (handle.clone(), probe.clone());
        move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(400.0), px(400.0)),
                ))),
                ..WindowOptions::default()
            };
            let window = cx.open_window(options, |window, cx| {
                window.set_touch_gestures_enabled(true);
                cx.new(|_| ReentrantTouchView {
                    probe,
                    left_strokes: Vec::new(),
                    right_strokes: Vec::new(),
                })
            });
            handle.set(Some(window.expect("open headless window")));
        }
    });
    let window: WindowHandle<ReentrantTouchView> = handle.take().expect("window handle");
    let headless = platform.windows().pop().expect("headless window");
    headless.request_frame();

    let touch = |id, phase, x, y| {
        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
            id: TouchId(id),
            phase,
            position: point(px(x), px(y)),
            ..TouchEvent::default()
        }));
    };

    // First contact A triggers set_touch_gestures_enabled(false) then true inside its listener.
    touch(1, TouchPhase::Started, 80.0, 120.0);
    touch(1, TouchPhase::Ended, 80.0, 120.0);
    platform.advance_clock(Duration::from_millis(500));
    platform.run_until_parked();
    headless.request_frame();

    app.update(|cx| {
        window
            .update(cx, |_, window, _| {
                assert_eq!(window.active_touch_count(), 0);
            })
            .expect("check zero active touches after reentrant reset");
    });
    assert!(
        probe.left_gestures.borrow().is_empty(),
        "aborted first contact must not emit LongPress or Tap, got {:?}",
        probe.left_gestures.borrow()
    );

    // Next contact B on the right pane must start a clean single-finger Tap without pinching.
    touch(2, TouchPhase::Started, 300.0, 120.0);
    touch(2, TouchPhase::Ended, 300.0, 120.0);
    headless.request_frame();
    assert_eq!(probe.right_starts.get(), 1);
    assert_eq!(
        probe.right_gestures.borrow().as_slice(),
        &[TouchGesture::Tap {
            position: point(px(300.0), px(120.0)),
            count: 1,
        }]
    );
}

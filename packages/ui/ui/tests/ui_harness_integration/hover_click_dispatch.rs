use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ui::{
    App, Bounds, Context, DispatchPhase, Entity, FocusHandle, HeadlessPlatform, HeadlessWindow,
    IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, Render, StyleRefinement, Window, WindowBounds,
    WindowHandle, WindowOptions, canvas, div, point, prelude::*, px, size, svg,
};

#[derive(Default)]
struct Counters {
    renders: Cell<usize>,
    child_renders: Cell<usize>,
    clicks: Cell<usize>,
    other_clicks: Cell<usize>,
    stop_capture: Cell<bool>,
    svg_sibling_x: Cell<Option<Pixels>>,
}

struct Child(Rc<Counters>);

impl Render for Child {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let c = &self.0;
        c.child_renders.set(c.child_renders.get() + 1);
        div()
            .id("child")
            .w(px(200.))
            .h(px(40.))
            .hover(|s| s.opacity(0.5))
    }
}

struct Probe {
    c: Rc<Counters>,
    focus: FocusHandle,
    child: Entity<Child>,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let c = self.c.clone();
        c.renders.set(c.renders.get() + 1);
        let (clicks, other_clicks, stop, svg_x) = (c.clone(), c.clone(), c.clone(), c.clone());
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().id("row").group("g").w(px(200.)).h(px(40.)).child(
                    div()
                        .id("button")
                        .size(px(20.))
                        .track_focus(&self.focus)
                        .hover(|s| s.opacity(0.5))
                        .group_hover("g", |s| s.opacity(0.8))
                        .on_click(move |_, _, _| clicks.clicks.set(clicks.clicks.get() + 1)),
                ),
            )
            .child(
                div()
                    .id("other")
                    .w(px(200.))
                    .h(px(40.))
                    .on_click(move |_, _, _| {
                        other_clicks
                            .other_clicks
                            .set(other_clicks.other_clicks.get() + 1)
                    }),
            )
            .child(self.child.clone().cached(StyleRefinement::default()))
            .child(
                div()
                    .flex()
                    .h(px(16.))
                    .child(svg().w(px(24.)).h(px(16.)).flex_shrink(0.))
                    .child(canvas(
                        move |bounds, _, _| svg_x.svg_sibling_x.set(Some(bounds.origin.x)),
                        |_, _, _, _| {},
                    )),
            )
            .child(canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let stop = stop.clone();
                    window.on_mouse_event(move |_: &MouseMoveEvent, phase, _, cx: &mut App| {
                        if phase == DispatchPhase::Capture && stop.stop_capture.get() {
                            cx.stop_propagation();
                        }
                    });
                },
            ))
    }
}

fn open() -> (
    Rc<Counters>,
    HeadlessWindow,
    WindowHandle<Probe>,
    ui::ApplicationHandle,
) {
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let counters = Rc::new(Counters::default());
    let handle = Rc::new(RefCell::new(None));
    let (c, h) = (counters.clone(), handle.clone());
    let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(390.), px(844.)),
            ))),
            ..WindowOptions::default()
        };
        let window = cx
            .open_window(options, |_, cx| {
                let child = cx.new(|_| Child(c.clone()));
                cx.new(|cx| Probe {
                    c,
                    focus: cx.focus_handle(),
                    child,
                })
            })
            .expect("open headless window");
        *h.borrow_mut() = Some(window);
    });
    let window = handle.borrow_mut().take().expect("window handle");
    let headless = platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window");
    headless.request_frame();
    (counters, headless, window, app)
}

fn move_to(w: &HeadlessWindow, x: f32, y: f32) {
    w.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button: None,
        modifiers: Default::default(),
    }));
    w.request_frame();
}

fn press(w: &HeadlessWindow, button: MouseButton, (x, y): (f32, f32), (ux, uy): (f32, f32)) {
    w.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button,
        position: point(px(x), px(y)),
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    }));
    w.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button,
        position: point(px(ux), px(uy)),
        modifiers: Default::default(),
        click_count: 1,
    }));
    w.request_frame();
}

fn key(w: &HeadlessWindow, source: &'static str) {
    let keystroke = Keystroke::parse(source).expect("keystroke");
    w.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    }));
    w.dispatch_input(PlatformInput::KeyUp(KeyUpEvent { keystroke }));
    w.request_frame();
}

#[test]
fn hover_watches_render_on_hover_changes_only() {
    let (c, w, _window, _app) = open();
    move_to(&w, 300., 300.);
    // (step, x, y, stop capture, parent renders, cached child renders)
    let steps: &[(&str, f32, f32, bool, usize, usize)] = &[
        ("enter the button and its group", 10., 10., false, 1, 0),
        ("leave the button inside the group", 100., 10., false, 1, 0),
        ("leave the group", 300., 300., false, 1, 0),
        ("move outside", 300., 310., false, 0, 0),
        ("a capture listener stops the move", 10., 10., true, 0, 0),
        ("the next move goes through", 11., 10., false, 1, 0),
        ("leave again", 300., 300., false, 1, 0),
        ("enter the cached child", 10., 90., false, 0, 1),
        ("leave the cached child", 300., 300., false, 0, 1),
        ("enter the cached child again", 10., 95., false, 0, 1),
        ("leave the cached child again", 300., 300., false, 0, 1),
    ];
    for &(step, x, y, stop, renders, child_renders) in steps {
        let before = (c.renders.get(), c.child_renders.get());
        c.stop_capture.set(stop);
        move_to(&w, x, y);
        let after = (c.renders.get() - before.0, c.child_renders.get() - before.1);
        assert_eq!(after, (renders, child_renders), "{step}");
    }

    // A key press while hovered does not keep the hover after the mouse leaves.
    move_to(&w, 10., 10.);
    key(&w, "a");
    let before = c.renders.get();
    move_to(&w, 300., 300.);
    assert_eq!(c.renders.get() - before, 1, "leave after a key press");
    let before = c.renders.get();
    move_to(&w, 10., 10.);
    assert_eq!(c.renders.get() - before, 1, "enter after a key press");
}

#[test]
fn click_listener_takes_down_and_up_of_one_button_and_keys_when_focused() {
    let (c, w, window, app) = open();
    key(&w, "enter");
    assert_eq!(
        c.clicks.get(),
        0,
        "a key does not click an element without focus"
    );
    // (step, button, down, up, clicks, other clicks)
    type Press = (
        &'static str,
        MouseButton,
        (f32, f32),
        (f32, f32),
        usize,
        usize,
    );
    let presses: &[Press] = &[
        (
            "left click",
            MouseButton::Left,
            (10., 10.),
            (10., 10.),
            1,
            0,
        ),
        (
            "release on another element",
            MouseButton::Left,
            (10., 10.),
            (10., 50.),
            0,
            0,
        ),
        (
            "press on another element",
            MouseButton::Left,
            (10., 50.),
            (10., 10.),
            0,
            0,
        ),
        (
            "right click",
            MouseButton::Right,
            (10., 10.),
            (10., 10.),
            0,
            0,
        ),
        (
            "left click on the other element",
            MouseButton::Left,
            (10., 50.),
            (10., 50.),
            0,
            1,
        ),
    ];
    for &(step, button, down, up, clicks, other_clicks) in presses {
        let before = (c.clicks.get(), c.other_clicks.get());
        press(&w, button, down, up);
        let after = (c.clicks.get() - before.0, c.other_clicks.get() - before.1);
        assert_eq!(after, (clicks, other_clicks), "{step}");
    }

    app.update(|cx| {
        window
            .update(cx, |probe, window, cx| window.focus(&probe.focus, cx))
            .expect("focus the button");
    });
    w.request_frame();
    for (source, clicks) in [("enter", 1), ("space", 1), ("shift-enter", 0), ("a", 0)] {
        let before = c.clicks.get();
        key(&w, source);
        assert_eq!(c.clicks.get() - before, clicks, "{source}");
    }
}

#[test]
fn svg_takes_its_fixed_size_in_a_flex_row() {
    let (c, _w, _window, _app) = open();
    assert_eq!(c.svg_sibling_x.get(), Some(px(24.)));
}

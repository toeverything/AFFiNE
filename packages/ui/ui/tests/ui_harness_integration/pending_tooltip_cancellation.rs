use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use crate::bidi_multiline_controls::DeterministicBidiTextSystem;
use ui::{
    App, Bounds, Context, DispatchPhase, Entity, HeadlessPlatform, HeadlessWindow, InteractiveText,
    IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, Render, ScrollDelta, ScrollEvent, ScrollSource,
    SharedString, StyleRefinement, StyledText, TouchPhase, Window, WindowBounds, WindowHandle,
    WindowOptions, canvas, div, point, prelude::*, px, size,
};

#[derive(Default)]
struct State {
    tooltip_builds: Cell<usize>,
    tooltip_renders: Cell<usize>,
    tooltip_entity: RefCell<Option<Entity<TooltipView>>>,
    cached_renders: Cell<usize>,
    target_offset_x: Cell<f32>,
    target_hidden: Cell<bool>,
    parent_hidden: Cell<bool>,
    clip_width: Cell<Option<f32>>,
    occlude: Cell<bool>,
    stop_mouse_down_capture: Cell<bool>,
    redraw_nonce: Cell<usize>,
    use_cached_target: Cell<bool>,
    hoverable: Cell<bool>,
    interactive_text: RefCell<Option<SharedString>>,
    reenter_draw_in_text_builder: Cell<bool>,
}

struct TooltipView(Rc<State>);

impl Render for TooltipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.tooltip_renders.set(self.0.tooltip_renders.get() + 1);
        div().w(px(120.)).h(px(40.))
    }
}

struct CachedTarget(Rc<State>);

impl Render for CachedTarget {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let state = self.0.clone();
        state.cached_renders.set(state.cached_renders.get() + 1);
        let build_state = state.clone();
        let mut target = div().id("cached-tooltip-target").w(px(60.)).h(px(40.));
        target.interactivity().tooltip(move |_, cx| {
            build_state
                .tooltip_builds
                .set(build_state.tooltip_builds.get() + 1);
            cx.new(|_| TooltipView(build_state.clone())).into()
        });
        target
    }
}

struct ProbeView {
    state: Rc<State>,
    cached: Entity<CachedTarget>,
}

impl Render for ProbeView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.clone();
        let _nonce = state.redraw_nonce.get();
        let capture_state = state.clone();
        let mut root = div().size_full().relative().child(canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let capture_state = capture_state.clone();
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx: &mut App| {
                    if phase == DispatchPhase::Capture
                        && capture_state.stop_mouse_down_capture.get()
                    {
                        cx.stop_propagation();
                    }
                });
            },
        ));

        if let Some(text) = state.interactive_text.borrow().clone() {
            let build_state = state.clone();
            let item = InteractiveText::new("text-tooltip-target", StyledText::new(text)).tooltip(
                move |_, window, cx| {
                    build_state
                        .tooltip_builds
                        .set(build_state.tooltip_builds.get() + 1);
                    if build_state.reenter_draw_in_text_builder.get() {
                        window.dispatch_keystroke(Keystroke::parse("a").expect("keystroke"), cx);
                        let _ = window.draw(cx);
                    }
                    Some(cx.new(|_| TooltipView(build_state.clone())).into())
                },
            );
            root = root.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w(px(200.))
                    .h(px(40.))
                    .child(item),
            );
        } else if state.use_cached_target.get() {
            root = root.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w(px(60.))
                    .h(px(40.))
                    .child(self.cached.clone().cached(StyleRefinement::default())),
            );
        } else {
            let offset_x = state.target_offset_x.get();
            let build_state = state.clone();
            let mut target = div()
                .id("tooltip-target")
                .absolute()
                .top(px(0.))
                .left(px(offset_x))
                .w(px(60.))
                .h(px(40.));
            if state.target_hidden.get() {
                target = target.invisible();
            }
            if state.hoverable.get() {
                target.interactivity().hoverable_tooltip(move |_, cx| {
                    build_state
                        .tooltip_builds
                        .set(build_state.tooltip_builds.get() + 1);
                    let entity = cx.new(|_| TooltipView(build_state.clone()));
                    *build_state.tooltip_entity.borrow_mut() = Some(entity.clone());
                    entity.into()
                });
            } else {
                target.interactivity().tooltip(move |_, cx| {
                    build_state
                        .tooltip_builds
                        .set(build_state.tooltip_builds.get() + 1);
                    cx.new(|_| TooltipView(build_state.clone())).into()
                });
            }
            let mut wrapper = div().absolute().top(px(0.)).left(px(0.));
            if state.parent_hidden.get() {
                wrapper = wrapper.invisible();
            }
            if let Some(clip_w) = state.clip_width.get() {
                wrapper = wrapper.w(px(clip_w)).h(px(80.)).overflow_hidden();
            } else {
                wrapper = wrapper.size_full();
            }
            root = root.child(wrapper.child(target));
        }

        if state.occlude.get() {
            root = root.child(
                div()
                    .id("occluder")
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w(px(200.))
                    .h(px(200.))
                    .occlude(),
            );
        }

        root
    }
}

struct Harness {
    state: Rc<State>,
    platform: Rc<HeadlessPlatform>,
    headless: HeadlessWindow,
    window: WindowHandle<ProbeView>,
    app: ui::ApplicationHandle,
}

impl Harness {
    fn open(use_cached: bool, hoverable: bool) -> Self {
        let platform = HeadlessPlatform::new_with_text_system(
            320,
            240,
            1.0,
            Arc::new(DeterministicBidiTextSystem),
        );
        let state = Rc::new(State::default());
        state.use_cached_target.set(use_cached);
        state.hoverable.set(hoverable);
        let handle = Rc::new(RefCell::new(None));
        let (s, h) = (state.clone(), handle.clone());
        let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(320.), px(240.)),
                ))),
                ..WindowOptions::default()
            };
            let window = cx
                .open_window(options, |_, cx| {
                    let cached = cx.new(|_| CachedTarget(s.clone()));
                    cx.new(|_| ProbeView { state: s, cached })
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
        Self {
            state,
            platform,
            headless,
            window,
            app,
        }
    }

    fn mark_dirty(&self) {
        self.state
            .redraw_nonce
            .set(self.state.redraw_nonce.get() + 1);
        let window = self.window;
        self.app.update(|cx| {
            let _ = window.update(cx, |_, _, cx| cx.notify());
        });
    }

    fn redraw_root(&self) {
        self.mark_dirty();
        self.headless.request_frame();
    }

    fn advance(&self, ms: u64) {
        self.platform.advance_clock(Duration::from_millis(ms));
        self.platform.run_until_parked();
        self.headless.request_frame();
    }

    fn mouse_move(&self, x: f32, y: f32) {
        self.headless
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button: None,
                modifiers: Default::default(),
            }));
    }

    fn mouse_down_up(&self, x: f32, y: f32) {
        self.headless
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(x), px(y)),
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }));
        self.headless
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(x), px(y)),
                modifiers: Default::default(),
                click_count: 1,
            }));
    }

    fn scroll(&self, x: f32, y: f32) {
        self.headless
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(x), px(y)),
                delta: ScrollDelta::Pixels(point(px(0.), px(-24.))),
                modifiers: Default::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
    }

    fn mouse_exit(&self, x: f32, y: f32) {
        self.headless
            .dispatch_input(PlatformInput::MouseExited(MouseExitEvent {
                position: point(px(x), px(y)),
                pressed_button: None,
                modifiers: Default::default(),
            }));
    }

    fn key_press(&self, source: &'static str) {
        let keystroke = Keystroke::parse(source).expect("keystroke");
        self.headless
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }));
        self.headless
            .dispatch_input(PlatformInput::KeyUp(KeyUpEvent { keystroke }));
    }
}

#[derive(Clone, Copy)]
enum MidHoverAction {
    None,
    RedrawSameBounds,
    CachedReplay,
    MouseDown,
    CaptureStoppedMouseDownUp,
    Scroll,
    MouseExit,
    BoundsDriftStillContainsPointer,
    BoundsDriftAwayFromPointer,
    ClippedBoundsMaskedShift,
    VisibilityHidden,
    HiddenParentSubtree,
    OuterOverflowClip,
    OccludeOverlay,
    KeyInput,
}

#[test]
fn pending_tooltip_cancellation_matrix() {
    let cases: &[(&str, MidHoverAction, usize)] = &[
        ("plain hover shows after 500ms", MidHoverAction::None, 1),
        (
            "same-bounds redraw refreshes hitbox id and still shows",
            MidHoverAction::RedrawSameBounds,
            1,
        ),
        (
            "cached replay keeps hitbox id without dirtying cached view",
            MidHoverAction::CachedReplay,
            1,
        ),
        (
            "mouse down before 500ms cancels pending tooltip",
            MidHoverAction::MouseDown,
            0,
        ),
        (
            "capture-stopped mouse down and up cancels pending tooltip",
            MidHoverAction::CaptureStoppedMouseDownUp,
            0,
        ),
        (
            "scroll before 500ms cancels pending tooltip",
            MidHoverAction::Scroll,
            0,
        ),
        (
            "mouse exit before 500ms cancels pending tooltip",
            MidHoverAction::MouseExit,
            0,
        ),
        (
            "bounds drift still containing pointer cancels pending tooltip",
            MidHoverAction::BoundsDriftStillContainsPointer,
            0,
        ),
        (
            "bounds drift away from pointer cancels pending tooltip",
            MidHoverAction::BoundsDriftAwayFromPointer,
            0,
        ),
        (
            "shift masked by identical clip intersection cancels pending tooltip",
            MidHoverAction::ClippedBoundsMaskedShift,
            0,
        ),
        (
            "visibility hidden before 500ms cancels pending tooltip",
            MidHoverAction::VisibilityHidden,
            0,
        ),
        (
            "hidden parent container before 500ms cancels pending tooltip",
            MidHoverAction::HiddenParentSubtree,
            0,
        ),
        (
            "outer overflow clip hides pointer area and cancels pending tooltip",
            MidHoverAction::OuterOverflowClip,
            0,
        ),
        (
            "occluding overlay without mouse move cancels pending tooltip",
            MidHoverAction::OccludeOverlay,
            0,
        ),
        (
            "keyboard input before 500ms cancels pending tooltip",
            MidHoverAction::KeyInput,
            0,
        ),
    ];

    for &(label, action, expected_builds) in cases {
        let use_cached = matches!(action, MidHoverAction::CachedReplay);
        let h = Harness::open(use_cached, false);
        if matches!(action, MidHoverAction::OuterOverflowClip) {
            h.state.clip_width.set(Some(100.));
            h.redraw_root();
        } else if matches!(action, MidHoverAction::ClippedBoundsMaskedShift) {
            h.state.clip_width.set(Some(40.));
            h.redraw_root();
        }
        let cached_before = h.state.cached_renders.get();

        // Hover inside target (0..60, 0..40) at (20, 20), then advance to 499ms.
        h.mouse_move(20., 20.);
        h.advance(499);
        assert_eq!(
            h.state.tooltip_builds.get(),
            0,
            "{label}: tooltip must not build before 500ms"
        );

        match action {
            MidHoverAction::None => {}
            MidHoverAction::RedrawSameBounds => {
                h.redraw_root();
            }
            MidHoverAction::CachedReplay => {
                h.redraw_root();
                assert_eq!(
                    h.state.cached_renders.get(),
                    cached_before,
                    "{label}: cached view must not re-render on parent redraw"
                );
            }
            MidHoverAction::MouseDown => {
                h.headless
                    .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: point(px(20.), px(20.)),
                        modifiers: Default::default(),
                        click_count: 1,
                        first_mouse: false,
                    }));
            }
            MidHoverAction::CaptureStoppedMouseDownUp => {
                h.state.stop_mouse_down_capture.set(true);
                h.mouse_down_up(20., 20.);
            }
            MidHoverAction::Scroll => {
                h.scroll(20., 20.);
            }
            MidHoverAction::MouseExit => {
                h.mouse_exit(20., 20.);
            }
            MidHoverAction::BoundsDriftStillContainsPointer => {
                // Target shifts from x=0..60 to x=10..70. The pointer at x=20 stays inside.
                h.state.target_offset_x.set(10.);
                h.redraw_root();
            }
            MidHoverAction::BoundsDriftAwayFromPointer => {
                // Target shifts from x=0..60 to x=120..180. The pointer at x=20 is now outside.
                h.state.target_offset_x.set(120.);
                h.redraw_root();
            }
            MidHoverAction::ClippedBoundsMaskedShift => {
                // Target shifts from x=0..60 to x=-10..50 inside a 40px clip box.
                // Both clipped intersections stay 0..40, but raw bounds changed.
                h.state.target_offset_x.set(-10.);
                h.redraw_root();
            }
            MidHoverAction::VisibilityHidden => {
                h.state.target_hidden.set(true);
                h.redraw_root();
            }
            MidHoverAction::HiddenParentSubtree => {
                h.state.parent_hidden.set(true);
                h.redraw_root();
            }
            MidHoverAction::OuterOverflowClip => {
                // Target bounds stay at x=0..60 while the clip box shrinks to x=0..10.
                h.state.clip_width.set(Some(10.));
                h.redraw_root();
            }
            MidHoverAction::OccludeOverlay => {
                h.state.occlude.set(true);
                h.redraw_root();
            }
            MidHoverAction::KeyInput => {
                h.key_press("a");
            }
        }

        h.advance(10);
        assert_eq!(
            h.state.tooltip_builds.get(),
            expected_builds,
            "{label}: unexpected tooltip build count"
        );
        if expected_builds > 0 {
            assert!(
                h.state.tooltip_renders.get() >= 1,
                "{label}: shown tooltip must render at least once"
            );
        } else {
            assert_eq!(
                h.state.tooltip_renders.get(),
                0,
                "{label}: cancelled tooltip must not render"
            );
        }
    }
}

#[test]
fn hoverable_tooltip_stays_visible_when_hovered_during_click_and_scroll() {
    let h = Harness::open(false, true);

    // Show hoverable tooltip after 500ms at (20, 20).
    h.mouse_move(20., 20.);
    h.advance(510);
    assert_eq!(h.state.tooltip_builds.get(), 1, "hoverable tooltip built");
    let renders_after_show = h.state.tooltip_renders.get();
    assert!(renders_after_show > 0, "hoverable tooltip rendered");

    // Move pointer off the target (0..60, 0..40) and onto the tooltip itself (21..141, 21..61).
    h.mouse_move(80., 30.);
    h.headless.request_frame();

    // Click and scroll while hovering the tooltip itself must keep it visible.
    h.mouse_down_up(80., 30.);
    h.scroll(80., 30.);
    h.advance(600);
    let renders_before_check = h.state.tooltip_renders.get();
    let entity = h
        .state
        .tooltip_entity
        .borrow()
        .clone()
        .expect("hoverable tooltip entity");
    h.app.update(|cx| {
        entity.update(cx, |_, cx| cx.notify());
    });
    h.headless.request_frame();
    assert_eq!(
        h.state.tooltip_renders.get(),
        renders_before_check + 1,
        "hoverable tooltip must remain visible after click and scroll over tooltip"
    );
}

#[derive(Clone, Copy)]
enum PreDrawRace {
    DirtyRelayout,
    DirtyOccludeOverlay,
    PostTimerMouseExit,
}

#[test]
fn timer_firing_before_confirm_draw_renders_zero_ghost_tooltip_frames() {
    let cases: &[(&str, PreDrawRace)] = &[
        ("dirty relayout before draw", PreDrawRace::DirtyRelayout),
        (
            "dirty occlude overlay before draw",
            PreDrawRace::DirtyOccludeOverlay,
        ),
        (
            "mouse exit after timer fires and before draw",
            PreDrawRace::PostTimerMouseExit,
        ),
    ];

    for &(label, race) in cases {
        let h = Harness::open(false, false);

        // Hover at (20, 20) and advance to 495ms.
        h.mouse_move(20., 20.);
        h.advance(495);
        assert_eq!(h.state.tooltip_builds.get(), 0, "{label}");
        assert_eq!(h.state.tooltip_renders.get(), 0, "{label}");

        match race {
            PreDrawRace::DirtyRelayout => {
                h.state.target_offset_x.set(100.);
                h.mark_dirty();
            }
            PreDrawRace::DirtyOccludeOverlay => {
                h.state.occlude.set(true);
                h.mark_dirty();
            }
            PreDrawRace::PostTimerMouseExit => {}
        }

        // Advance past 500ms so the timer fires before the next draw.
        h.platform.advance_clock(Duration::from_millis(10));
        h.platform.run_until_parked();
        assert_eq!(
            h.state.tooltip_builds.get(),
            1,
            "{label}: timer must fire before draw to exercise the race"
        );
        assert_eq!(
            h.state.tooltip_renders.get(),
            0,
            "{label}: tooltip must not render before draw"
        );

        if matches!(race, PreDrawRace::PostTimerMouseExit) {
            h.mouse_exit(20., 20.);
        }

        // Draw the frame. First-frame confirmation must drop the unconfirmed tooltip.
        h.headless.request_frame();
        assert_eq!(
            h.state.tooltip_renders.get(),
            0,
            "{label}: unconfirmed tooltip must render zero ghost frames"
        );
    }
}

#[test]
fn cancelled_pending_tooltip_allows_fresh_rehover_after_keydown_or_capture_stop() {
    // 499ms KeyDown + 1px MouseMove must restart a full 500ms timer, not fire 1ms later.
    let h = Harness::open(false, false);
    h.mouse_move(20., 20.);
    h.advance(499);
    h.key_press("a");
    h.mouse_move(21., 20.);
    h.advance(10);
    assert_eq!(
        h.state.tooltip_builds.get(),
        0,
        "1px move after key press must not reuse the stale 499ms timer"
    );
    h.advance(500);
    assert_eq!(
        h.state.tooltip_builds.get(),
        1,
        "fresh 500ms hover after key press must build tooltip"
    );
    assert!(
        h.state.tooltip_renders.get() >= 1,
        "fresh 500ms hover after key press must render tooltip"
    );

    // Capture-stopped MouseDown must not block a subsequent MouseMove from showing a tooltip.
    let h2 = Harness::open(false, false);
    h2.mouse_move(20., 20.);
    h2.advance(499);
    h2.state.stop_mouse_down_capture.set(true);
    h2.mouse_down_up(20., 20.);
    h2.mouse_move(21., 20.);
    h2.advance(10);
    assert_eq!(
        h2.state.tooltip_builds.get(),
        0,
        "re-hover after capture-stopped click must not fire on the stale timer"
    );
    h2.advance(500);
    assert_eq!(
        h2.state.tooltip_builds.get(),
        1,
        "re-hover after capture-stopped click must build tooltip after 500ms"
    );
    assert!(
        h2.state.tooltip_renders.get() >= 1,
        "re-hover after capture-stopped click must render tooltip"
    );
}

#[test]
fn interactive_text_tooltip_handles_swap_to_whitespace_and_reentrant_builder() {
    // Baseline positive case: hovering text at (60, 8) shows its tooltip after 500ms.
    let h_pos = Harness::open(false, false);
    *h_pos.state.interactive_text.borrow_mut() = Some(SharedString::from("WWWWWWWWWWWWWWWW"));
    h_pos.redraw_root();
    h_pos.mouse_move(60., 8.);
    h_pos.advance(510);
    assert_eq!(
        h_pos.state.tooltip_builds.get(),
        1,
        "hovering interactive text must build tooltip"
    );
    assert!(
        h_pos.state.tooltip_renders.get() >= 1,
        "hovering interactive text must render tooltip"
    );

    // Same-length swap to trailing spaces must cancel the pending tooltip.
    let h_swap = Harness::open(false, false);
    *h_swap.state.interactive_text.borrow_mut() = Some(SharedString::from("WWWWWWWWWWWWWWWW"));
    h_swap.redraw_root();
    h_swap.mouse_move(60., 8.);
    h_swap.advance(495);
    assert_eq!(h_swap.state.tooltip_builds.get(), 0);
    *h_swap.state.interactive_text.borrow_mut() = Some(SharedString::from("W               "));
    h_swap.redraw_root();
    h_swap.advance(15);
    assert_eq!(
        h_swap.state.tooltip_builds.get(),
        0,
        "same-length swap to trailing whitespace must cancel pending tooltip"
    );
    assert_eq!(h_swap.state.tooltip_renders.get(), 0);

    // Reentrant keystroke and draw inside tooltip_builder must not panic on RefCell borrow.
    let h_reenter = Harness::open(false, false);
    *h_reenter.state.interactive_text.borrow_mut() = Some(SharedString::from("WWWWWWWWWWWWWWWW"));
    h_reenter.state.reenter_draw_in_text_builder.set(true);
    h_reenter.redraw_root();
    h_reenter.mouse_move(60., 8.);
    h_reenter.advance(510);
    assert_eq!(
        h_reenter.state.tooltip_builds.get(),
        1,
        "reentrant tooltip builder must run once without RefCell panic"
    );
    assert_eq!(
        h_reenter.state.tooltip_renders.get(),
        0,
        "tooltip cancelled during reentrant builder must render zero frames"
    );
}

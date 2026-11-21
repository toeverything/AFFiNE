use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use ui::{
    App, Bounds, Direction, DispatchPhase, HitboxBehavior, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, RenderOnce,
    SnapshotId, Styled, Task, Window, canvas, div, point, prelude::FluentBuilder, px, size,
};

use crate::{
    LogicalStyled,
    motion::{MotionPolicy, SCROLLBAR_WIDEN, ScalarTransition},
};

const TRACK_WIDTH: f32 = 8.0;
const WIDE_TRACK_WIDTH: f32 = 11.0;
const MIN_THUMB_HEIGHT: f32 = 18.0;
const HIDE_DELAY: Duration = Duration::from_millis(600);

/// An overlay scrollbar at the inline end of a relatively positioned viewport.
///
/// Add it after the scroll content. It reads `range` in prepaint, after the content has its
/// layout, so the thumb matches the content from the first frame. The bar shows while the pointer
/// is over the viewport or drags the thumb, and hides 600 ms after that. A scroll without the
/// pointer does not show it. The track widens while the pointer is over it or drags the thumb.
/// The wheel over the track scrolls the content behind it.
pub struct VerticalScrollbar<R, F> {
    pub id: &'static str,
    pub thumb_id: SnapshotId,
    /// The scroll offset and its maximum, in pixels.
    pub range: R,
    pub thumb: Hsla,
    pub hover_thumb: Hsla,
    pub track: Hsla,
    /// The line between the wide track and the content.
    pub border: Hsla,
    /// Scheduler time of this frame.
    pub now_ms: f64,
    pub policy: MotionPolicy,
    pub on_scroll: F,
}

#[derive(Clone, Copy)]
struct Grab {
    /// The distance from the top of the thumb to the pointer that drags it.
    offset: f32,
    /// The press was on the thumb. A press on the track drags the thumb without its hover color.
    on_thumb: bool,
}

#[derive(Default)]
enum Visibility {
    #[default]
    Hidden,
    Shown,
    /// The pointer left. The task hides the bar, and the pointer cancels it when it comes back.
    Leaving(#[expect(dead_code, reason = "a dropped task stops")] Task<()>),
}

/// Where the pointer is.
#[derive(Clone, Copy, PartialEq)]
struct PointerOver {
    viewport: bool,
    track: bool,
}

#[derive(Default)]
struct PointerState {
    grab: Cell<Option<Grab>>,
    visibility: RefCell<Visibility>,
    hovered: Cell<bool>,
    width: Cell<ScalarTransition>,
}

impl PointerState {
    /// The last position that `update` got.
    fn over(&self) -> PointerOver {
        PointerOver {
            viewport: matches!(*self.visibility.borrow(), Visibility::Shown),
            track: self.hovered.get(),
        }
    }

    fn update(self: &Rc<Self>, over: PointerOver, window: &mut Window, app: &mut App) {
        if self.hovered.replace(over.track) != over.track {
            window.refresh();
        }
        let mut visibility = self.visibility.borrow_mut();
        match (&*visibility, over.viewport) {
            (Visibility::Hidden, true) => {
                *visibility = Visibility::Shown;
                window.refresh();
            }
            (Visibility::Leaving(_), true) => *visibility = Visibility::Shown,
            (Visibility::Shown, false) => {
                let state = Rc::downgrade(self);
                *visibility = Visibility::Leaving(window.spawn(app, async move |window| {
                    window.background_executor().timer(HIDE_DELAY).await;
                    if let Some(state) = state.upgrade() {
                        state.visibility.replace(Visibility::Hidden);
                        window.update(|window, _| window.refresh()).ok();
                    }
                }));
            }
            (Visibility::Hidden | Visibility::Leaving(_), false) | (Visibility::Shown, true) => {}
        }
    }
}

/// The thumb in a viewport of `height`: its height and its top.
fn thumb_span(height: f32, offset: f32, max: f32) -> Option<(f32, f32)> {
    if !height.is_finite() || !max.is_finite() || !offset.is_finite() || max <= 0.0 || height <= 1.0
    {
        return None;
    }
    let thumb =
        (height / (height + max) * height).clamp(MIN_THUMB_HEIGHT.min(height - 1.0), height - 1.0);
    Some((thumb, (height - thumb) * (offset / max).clamp(0.0, 1.0)))
}

impl<R, F> RenderOnce for VerticalScrollbar<R, F>
where
    R: Fn() -> (f32, f32) + 'static,
    F: Fn(f32, &mut Window, &mut App) + 'static,
{
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window
            .use_keyed_state(self.id, app, |_, _| Rc::new(PointerState::default()))
            .read(app)
            .clone();
        let direction = window.layout_direction();
        let scroll = Rc::new(self.on_scroll);
        let paint_state = state.clone();
        let paint_scroll = scroll.clone();
        canvas(
            move |bounds: Bounds<Pixels>, window, app| {
                let viewport = window.insert_hitbox(bounds, HitboxBehavior::Normal).id;
                let height = f32::from(bounds.size.height);
                let (offset, max) = (self.range)();
                let shown = !matches!(*state.visibility.borrow(), Visibility::Hidden);
                let span = thumb_span(height, offset, max).filter(|_| shown);
                let Some((thumb_height, thumb_top)) = span else {
                    state.grab.set(None);
                    state.width.set(ScalarTransition::default());
                    return (viewport, None);
                };
                let travel = height - thumb_height;
                let track_top = f32::from(bounds.origin.y);
                let grab = state.grab.get();
                let wide = grab.is_some() || state.hovered.get();
                let mut width = state.width.get();
                width.set_target(
                    if wide { WIDE_TRACK_WIDTH } else { TRACK_WIDTH },
                    self.now_ms,
                    SCROLLBAR_WIDEN,
                    self.policy,
                );
                state.width.set(width);
                if width.is_active(self.now_ms) {
                    window.request_animation_frame();
                }
                let width = px(width.sample(self.now_ms));
                let track_x = match direction {
                    Direction::Ltr => bounds.origin.x + bounds.size.width - width,
                    Direction::Rtl => bounds.origin.x,
                };
                let track_bounds = Bounds::new(
                    point(track_x, bounds.origin.y),
                    size(width, bounds.size.height),
                );
                let track_hitbox = window
                    .insert_hitbox(track_bounds, HitboxBehavior::Normal)
                    .id;
                let track = div()
                    .id(self.id)
                    .absolute()
                    .top_0()
                    .inset_e(px(0.0), direction)
                    .w(width)
                    .h(bounds.size.height)
                    .block_mouse_except_scroll()
                    .when(wide, |track| {
                        track
                            .bg(self.track)
                            .border_s(px(1.0), direction)
                            .border_color(self.border)
                    })
                    .on_mouse_down(MouseButton::Left, move |event, window, app| {
                        let y = f32::from(event.position.y) - track_top;
                        let on_thumb = (thumb_top..=thumb_top + thumb_height).contains(&y);
                        let offset = if on_thumb {
                            y - thumb_top
                        } else {
                            thumb_height / 2.0
                        };
                        state.grab.set(Some(Grab { offset, on_thumb }));
                        // A touch can press without a move first, while the bar waits to hide.
                        state.visibility.replace(Visibility::Shown);
                        if !on_thumb {
                            scroll(((y - offset) / travel).clamp(0.0, 1.0) * max, window, app);
                        }
                        window.refresh();
                        window.prevent_default();
                        app.stop_propagation();
                    })
                    .child(
                        div()
                            // Hover repaints only an element that has an ID.
                            .id("thumb")
                            .absolute()
                            .inset_s(px(0.0), direction)
                            .inset_e(px(0.0), direction)
                            .top(px(thumb_top))
                            .h(px(thumb_height))
                            .rounded(px(4.0))
                            .bg(if grab.is_some_and(|grab| grab.on_thumb) {
                                self.hover_thumb
                            } else {
                                self.thumb
                            })
                            .when(grab.is_none(), |thumb| {
                                thumb.hover(move |style| style.bg(self.hover_thumb))
                            })
                            .snapshot(self.thumb_id, None),
                    );
                let mut element = div()
                    .relative()
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .child(track)
                    .into_any_element();
                element.prepaint_as_root(bounds.origin, bounds.size.into(), window, app);
                (viewport, Some((element, track_hitbox, travel, max)))
            },
            move |bounds, (viewport, bar), window, app| {
                let mut track = None;
                let mut drag_range = (0.0, 0.0);
                if let Some((mut element, track_hitbox, travel, max)) = bar {
                    element.paint(window, app);
                    track = Some(track_hitbox);
                    drag_range = (travel, max);
                }
                // The track blocks hover behind it, but not the wheel, so this test finds both.
                let over = move |window: &Window| PointerOver {
                    viewport: viewport.should_handle_scroll(window),
                    track: track.is_some_and(|track| track.should_handle_scroll(window)),
                };
                // The layout can change under a pointer that does not move.
                let painted_over = over(window);
                if paint_state.grab.get().is_none() && paint_state.over() != painted_over {
                    let state = paint_state.clone();
                    window.defer(app, move |window, app| {
                        state.update(painted_over, window, app);
                    });
                }
                let move_state = paint_state.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, app| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if let Some(grab) = move_state.grab.get() {
                        if event.pressed_button == Some(MouseButton::Left) {
                            let (travel, max) = drag_range;
                            let y = f32::from(event.position.y - bounds.origin.y);
                            paint_scroll(
                                ((y - grab.offset) / travel).clamp(0.0, 1.0) * max,
                                window,
                                app,
                            );
                            app.stop_propagation();
                            return;
                        }
                        move_state.grab.set(None);
                        window.refresh();
                    }
                    move_state.update(over(window), window, app);
                });
                let exit_state = paint_state.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, app| {
                    if phase == DispatchPhase::Capture && exit_state.grab.get().is_none() {
                        exit_state.update(over(window), window, app);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && paint_state.grab.take().is_some()
                    {
                        paint_state.update(over(window), window, app);
                        window.refresh();
                        app.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .inset_s(px(0.0), direction)
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext as _, Application, ApplicationHandle, Context, Direction, HeadlessPlatform,
        HeadlessWindow, MouseDownEvent, PlatformInput, Render, ScrollDelta, ScrollEvent,
        ScrollSource, WindowBounds, WindowHandle, WindowOptions, point, size,
    };

    use super::*;

    const THUMB: u32 = 0xcccccc;
    const HOVER_THUMB: u32 = 0x777777;

    #[derive(Clone)]
    struct Probe {
        offset: Rc<Cell<f32>>,
        content_max: Rc<Cell<f32>>,
        /// The range that the content reports in its prepaint.
        max: Rc<Cell<f32>>,
        now_ms: Rc<Cell<f64>>,
        policy: Rc<Cell<MotionPolicy>>,
        presses_behind: Rc<Cell<u32>>,
        mounted: Rc<Cell<bool>>,
        covered: Rc<Cell<bool>>,
        renders: Rc<Cell<u32>>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            let (offset, wheel_offset) = (self.offset.clone(), self.offset.clone());
            let range = (self.offset.clone(), self.max.clone());
            let (content_max, max) = (self.content_max.clone(), self.max.clone());
            let presses = self.presses_behind.clone();
            div()
                .id("scrollbar-test-host")
                .relative()
                .w(px(200.0))
                .h(px(120.0))
                .on_scroll(move |event, window, _| {
                    let ScrollDelta::Pixels(delta) = event.delta else {
                        return;
                    };
                    wheel_offset.set(wheel_offset.get() - f32::from(delta.y));
                    window.refresh();
                })
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    presses.set(presses.get() + 1);
                })
                .child(canvas(
                    move |_, _, _| max.set(content_max.get()),
                    |_, (), _, _| {},
                ))
                .when(self.mounted.get(), |host| {
                    host.child(ui::ViewElement::new(VerticalScrollbar {
                        id: "scrollbar-test-track",
                        thumb_id: ui::snap_id!("scrollbar-test-thumb"),
                        range: move || (range.0.get(), range.1.get()),
                        thumb: ui::rgb(THUMB).into(),
                        hover_thumb: ui::rgb(HOVER_THUMB).into(),
                        track: ui::rgb(0xeeeeee).into(),
                        border: ui::rgb(0xdddddd).into(),
                        now_ms: self.now_ms.get(),
                        policy: self.policy.get(),
                        on_scroll: move |next, window: &mut Window, _: &mut App| {
                            offset.set(next);
                            window.refresh();
                        },
                    }))
                })
                .when(self.covered.get(), |host| {
                    host.child(div().absolute().top_0().size_full().occlude())
                })
        }
    }

    struct Fixture {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        window: HeadlessWindow,
        handle: WindowHandle<Probe>,
        probe: Probe,
    }

    /// The thumb box as `[x, y, width, height]` and its color.
    type Thumb = ([f32; 4], u32);

    impl Fixture {
        fn new(direction: Direction, policy: MotionPolicy, offset: f32, max: f32) -> Self {
            let probe = Probe {
                offset: Rc::new(Cell::new(offset)),
                content_max: Rc::new(Cell::new(max)),
                max: Rc::new(Cell::new(0.0)),
                now_ms: Rc::new(Cell::new(0.0)),
                policy: Rc::new(Cell::new(policy)),
                presses_behind: Rc::new(Cell::new(0)),
                mounted: Rc::new(Cell::new(true)),
                covered: Rc::new(Cell::new(false)),
                renders: Rc::new(Cell::new(0)),
            };
            let platform = HeadlessPlatform::new(200, 160, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let view = probe.clone();
            let handle = app
                .update(|app| {
                    app.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(200.0), px(160.0)),
                            ))),
                            ..Default::default()
                        },
                        |window, app| {
                            window.set_root_layout_direction(direction);
                            app.new(|_| view)
                        },
                    )
                })
                .expect("open window");
            let window = platform.windows().remove(0);
            window.request_frame();
            Self {
                platform,
                app,
                window,
                handle,
                probe,
            }
        }

        fn notify(&self) {
            self.app
                .update(|app| self.handle.update(app, |_, _, cx| cx.notify()))
                .expect("render the host again");
        }

        fn set_max(&self, max: f32) {
            self.probe.content_max.set(max);
            self.notify();
        }

        /// The callbacks that wait for the next frame. Each one asks the platform for a frame.
        fn next_frame_callbacks(&self) -> u64 {
            self.app.update(|app| {
                app.debug_state()["windows"][0]["frame"]["next_frame_callbacks"]
                    .as_u64()
                    .expect("next-frame callback count")
            })
        }

        fn needs_draw(&self) -> bool {
            self.app.update(|app| {
                app.debug_state()["windows"][0]["frame"]["dirty"]
                    .as_bool()
                    .expect("dirty state")
            })
        }

        /// The thumb box `ms` later on the test clock.
        fn after_ms(&self, ms: u64) -> Option<[f32; 4]> {
            self.platform.advance_clock(Duration::from_millis(ms));
            self.thumb().map(|thumb| thumb.0)
        }

        /// Checks that the bar hides 600 ms from now, and draws no frame before that.
        fn assert_hides_in_600_ms(&self, context: &str) {
            assert!(self.thumb().is_some(), "{context}: at once");
            let renders = self.probe.renders.get();
            for ms in [200, 200, 199] {
                assert!(self.after_ms(ms).is_some(), "{context}: 599 ms");
                assert_eq!(self.next_frame_callbacks(), 0, "{context}: next frame");
            }
            assert_eq!(self.probe.renders.get(), renders, "{context}: idle frames");
            assert!(!self.needs_draw(), "{context}: no redraw at 599 ms");
            self.platform.advance_clock(Duration::from_millis(1));
            self.platform.run_until_parked();
            assert!(self.needs_draw(), "{context}: redraw at 600 ms");
            assert!(self.thumb().is_none(), "{context}: 600 ms");
        }

        /// The thumb after the frames that the last input asked for.
        fn thumb(&self) -> Option<Thumb> {
            for _ in 0..2 {
                self.platform.run_until_parked();
                self.window.request_frame();
            }
            self.drawn_thumb()
        }

        /// The thumb of the last drawn frame.
        fn drawn_thumb(&self) -> Option<Thumb> {
            self.app.update(|app| {
                self.handle
                    .update(app, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let thumb = frame.elements.get("scrollbar-test-thumb")?;
                        let bounds = thumb.bounds;
                        let [r, g, b, _] = thumb.paint.as_ref()?.bg_rgba.expect("thumb color");
                        Some((
                            [bounds.x, bounds.y, bounds.width, bounds.height],
                            u32::from_be_bytes([0, r, g, b]),
                        ))
                    })
                    .expect("read scrollbar")
            })
        }

        fn thumb_at_ms(&self, now_ms: f64) -> [f32; 4] {
            self.probe.now_ms.set(now_ms);
            self.thumb().expect("scroll thumb").0
        }

        fn move_to(&self, x: f32, y: f32, pressed_button: Option<MouseButton>) {
            self.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(x), px(y)),
                    pressed_button,
                    ..Default::default()
                }));
        }

        fn press(&self, x: f32, y: f32) {
            self.window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(x), px(y)),
                    click_count: 1,
                    ..Default::default()
                }));
        }

        fn release(&self, x: f32, y: f32) {
            self.window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    position: point(px(x), px(y)),
                    click_count: 1,
                    ..Default::default()
                }));
        }

        fn wheel(&self, x: f32, y: f32, dy: f32) {
            self.window
                .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                    position: point(px(x), px(y)),
                    delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }));
        }
    }

    #[test]
    fn scrollbar_follows_overflow_in_the_same_frame_and_takes_mirrored_pointer_input() {
        // `x` is over the bar, `rest_x` and `wide_x` are the inline ends of the thumb.
        for (direction, x, rest_x, wide_x) in [
            (Direction::Ltr, 196.0, 192.0, 190.0),
            (Direction::Rtl, 4.0, 0.0, 0.0),
        ] {
            let ui = Fixture::new(direction, MotionPolicy::INSTANT, 60.0, 0.0);
            ui.move_to(100.0, 50.0, None);
            assert!(ui.thumb().is_none(), "{direction:?}");
            ui.set_max(120.0);
            ui.window.request_frame();
            let rest = |y| Some(([rest_x, y, 8.0, 60.0], THUMB));
            let wide = |y, color| Some(([wide_x, y, 10.0, 60.0], color));
            assert_eq!(ui.drawn_thumb(), rest(30.0), "{direction:?}: first frame");

            ui.move_to(x, 110.0, None);
            assert_eq!(ui.thumb(), wide(30.0, THUMB), "{direction:?}: track");
            ui.move_to(x, 60.0, None);
            assert_eq!(ui.thumb(), wide(30.0, HOVER_THUMB), "{direction:?}: thumb");

            ui.press(x, 100.0);
            assert_eq!(ui.probe.offset.get(), 120.0, "{direction:?}: track press");
            ui.move_to(100.0, 50.0, Some(MouseButton::Left));
            assert_eq!(
                ui.probe.offset.get(),
                40.0,
                "{direction:?}: track press drag"
            );
            assert_eq!(ui.thumb(), wide(20.0, THUMB), "{direction:?}: track drag");
            ui.move_to(x, 100.0, Some(MouseButton::Left));
            assert_eq!(
                ui.thumb(),
                wide(60.0, THUMB),
                "{direction:?}: a track drag over the thumb keeps its rest color"
            );
            ui.move_to(100.0, 50.0, Some(MouseButton::Left));
            ui.release(100.0, 50.0);
            assert_eq!(ui.thumb(), rest(20.0), "{direction:?}: track drag released");

            ui.move_to(x, 50.0, None);
            ui.press(x, 50.0);
            ui.move_to(100.0, 90.0, None);
            ui.move_to(100.0, 90.0, Some(MouseButton::Left));
            assert_eq!(ui.probe.offset.get(), 40.0, "{direction:?}: lost mouse-up");
            assert_eq!(ui.thumb(), rest(20.0), "{direction:?}: lost mouse-up");
            ui.probe.offset.set(120.0);

            ui.move_to(x, 90.0, None);
            assert_eq!(ui.thumb(), wide(60.0, HOVER_THUMB));
            ui.press(x, 90.0);
            ui.move_to(100.0, 60.0, Some(MouseButton::Left));
            assert_eq!(ui.probe.offset.get(), 60.0, "{direction:?}: drag");
            assert_eq!(
                ui.thumb(),
                wide(30.0, HOVER_THUMB),
                "{direction:?}: a drag outside the track keeps the hover look"
            );
            ui.release(100.0, 60.0);
            assert_eq!(ui.thumb(), rest(30.0), "{direction:?}: released outside");
            assert_eq!(ui.probe.presses_behind.get(), 0, "{direction:?}");

            ui.move_to(x, 60.0, None);
            ui.wheel(x, 60.0, -20.0);
            assert_eq!(ui.probe.offset.get(), 80.0, "{direction:?}: wheel");
            assert_eq!(ui.probe.presses_behind.get(), 0, "{direction:?}");

            ui.set_max(10_000.0);
            let thumb = ui.thumb().expect("scroll thumb").0;
            assert_eq!(thumb[3], 18.0, "{direction:?}: shortest thumb");

            ui.set_max(f32::NAN);
            assert!(ui.thumb().is_none(), "{direction:?}");
        }
    }

    #[test]
    fn hover_widens_the_track_on_the_css_ease_curve_and_at_once_without_motion() {
        let ui = Fixture::new(Direction::Ltr, MotionPolicy::LIVE, 0.0, 120.0);
        ui.move_to(100.0, 110.0, None);
        assert_eq!(ui.thumb_at_ms(0.0)[2], 8.0);
        ui.move_to(196.0, 110.0, None);
        // The line takes 1 px of the track as soon as the pointer enters.
        assert_eq!(ui.thumb_at_ms(1000.0)[2], 7.0);
        let widths = [1040.0, 1080.0, 1120.0, 1150.0].map(|now_ms| {
            let [x, _, width, _] = ui.thumb_at_ms(now_ms);
            assert_eq!(x + width, 200.0, "{now_ms}");
            width
        });
        assert!(widths.is_sorted(), "{widths:?}");
        assert!(widths[0] > 7.0 && widths[0] < 10.0, "{widths:?}");
        assert_eq!(widths[3], 10.0);
        assert_eq!(ui.next_frame_callbacks(), 0, "wide");

        ui.move_to(100.0, 110.0, None);
        assert_eq!(ui.thumb_at_ms(2000.0)[2], 11.0);
        assert_eq!(ui.thumb_at_ms(2150.0)[2], 8.0);
        assert_eq!(ui.next_frame_callbacks(), 0, "at rest");

        ui.probe.policy.set(MotionPolicy::REDUCED);
        ui.move_to(196.0, 110.0, None);
        assert_eq!(ui.thumb_at_ms(3000.0)[2], 10.0);
    }

    #[test]
    fn scrollbar_shows_for_a_pointer_over_the_viewport_and_hides_600_ms_after_it_leaves() {
        for (direction, x) in [(Direction::Ltr, 196.0), (Direction::Rtl, 4.0)] {
            let ui = Fixture::new(direction, MotionPolicy::INSTANT, 0.0, 120.0);
            let outside = (100.0, 150.0);
            // A headless window opens with the pointer at its origin.
            ui.move_to(outside.0, outside.1, None);
            assert!(ui.after_ms(1000).is_none(), "{direction:?}: no pointer");
            ui.probe.offset.set(60.0);
            ui.notify();
            assert!(
                ui.thumb().is_none(),
                "{direction:?}: scroll without pointer"
            );

            ui.move_to(100.0, 20.0, None);
            assert_eq!(ui.thumb().expect("enter").0[1], 30.0, "{direction:?}");
            ui.move_to(outside.0, outside.1, None);
            ui.assert_hides_in_600_ms(&format!("{direction:?}: leave"));

            ui.move_to(100.0, 20.0, None);
            ui.move_to(outside.0, outside.1, None);
            assert!(ui.after_ms(300).is_some(), "{direction:?}: 300 ms");
            ui.move_to(100.0, 20.0, None);
            assert!(ui.thumb().is_some(), "{direction:?}: back in time");
            let renders = ui.probe.renders.get();
            assert!(ui.after_ms(1000).is_some(), "{direction:?}: back in time");
            assert_eq!(
                ui.probe.renders.get(),
                renders,
                "{direction:?}: back in time, no blink"
            );
            ui.move_to(outside.0, outside.1, None);
            ui.assert_hides_in_600_ms(&format!("{direction:?}: second leave"));

            ui.move_to(100.0, 20.0, None);
            assert!(ui.thumb().is_some(), "{direction:?}");
            ui.window
                .dispatch_input(PlatformInput::MouseExited(MouseExitEvent::default()));
            ui.assert_hides_in_600_ms(&format!("{direction:?}: window exit"));

            ui.move_to(x, 60.0, None);
            assert!(ui.thumb().is_some(), "{direction:?}");
            ui.press(x, 60.0);
            ui.move_to(outside.0, outside.1, Some(MouseButton::Left));
            assert!(ui.after_ms(1000).is_some(), "{direction:?}: drag outside");
            ui.release(outside.0, outside.1);
            ui.assert_hides_in_600_ms(&format!("{direction:?}: release outside"));

            ui.move_to(100.0, 20.0, None);
            assert!(ui.thumb().is_some(), "{direction:?}");
            ui.move_to(outside.0, outside.1, None);
            assert!(ui.after_ms(300).is_some(), "{direction:?}: 300 ms");
            ui.press(x, 90.0);
            assert!(ui.after_ms(1000).is_some(), "{direction:?}: press, no move");
            ui.move_to(outside.0, 60.0, Some(MouseButton::Left));
            assert_eq!(ui.probe.offset.get(), 60.0, "{direction:?}: drag goes on");
            ui.release(outside.0, outside.1);
            ui.assert_hides_in_600_ms(&format!("{direction:?}: second release"));

            ui.probe.mounted.set(false);
            ui.notify();
            ui.move_to(100.0, 20.0, None);
            assert!(ui.thumb().is_none(), "{direction:?}: not mounted");
            ui.probe.mounted.set(true);
            ui.notify();
            assert!(ui.thumb().is_some(), "{direction:?}: under a still pointer");

            ui.probe.covered.set(true);
            ui.notify();
            ui.assert_hides_in_600_ms(&format!("{direction:?}: covered"));
            ui.probe.covered.set(false);
            ui.notify();
            assert!(ui.thumb().is_some(), "{direction:?}: not covered");

            ui.move_to(outside.0, outside.1, None);
            assert!(ui.after_ms(300).is_some(), "{direction:?}: 300 ms");
            ui.probe.mounted.set(false);
            ui.notify();
            assert!(ui.thumb().is_none(), "{direction:?}: unmounted");
            ui.platform.advance_clock(Duration::from_secs(1));
            ui.platform.run_until_parked();
            assert!(!ui.needs_draw(), "{direction:?}: no redraw after unmount");
            ui.probe.mounted.set(true);
            ui.notify();
            assert!(ui.thumb().is_none(), "{direction:?}: mounted again");
            ui.move_to(100.0, 20.0, None);
            assert!(ui.thumb().is_some(), "{direction:?}: enter again");
            ui.move_to(outside.0, outside.1, None);
            ui.assert_hides_in_600_ms(&format!("{direction:?}: leave again"));
        }
    }

    #[test]
    fn scrollbar_is_at_rest_when_overflow_returns_during_hover_or_drag() {
        for pressed in [None, Some(MouseButton::Left)] {
            let ui = Fixture::new(Direction::Ltr, MotionPolicy::LIVE, 0.0, 120.0);
            ui.move_to(196.0, 30.0, None);
            ui.thumb_at_ms(0.0);
            assert_eq!(ui.thumb_at_ms(1000.0)[2], 10.0, "{pressed:?}");
            if pressed.is_some() {
                ui.press(196.0, 30.0);
            }
            ui.set_max(0.0);
            assert!(ui.thumb().is_none(), "{pressed:?}");
            ui.move_to(196.0, 110.0, pressed);
            ui.set_max(120.0);
            ui.window.request_frame();
            let rest = Some(([192.0, 0.0, 8.0, 60.0], THUMB));
            assert_eq!(ui.drawn_thumb(), rest, "{pressed:?}: first frame");

            ui.move_to(196.0, 90.0, pressed);
            assert_eq!(ui.probe.offset.get(), 0.0, "{pressed:?}: no drag goes on");
            ui.thumb_at_ms(2000.0);
            assert_eq!(ui.thumb_at_ms(2150.0)[2], 10.0, "{pressed:?}: hover");
        }
    }

    #[test]
    fn release_after_a_drag_draws_the_track_for_the_pointer_position_in_the_next_frame() {
        for (y, width) in [(110.0, 10.0), (150.0, 8.0)] {
            let ui = Fixture::new(Direction::Ltr, MotionPolicy::INSTANT, 0.0, 120.0);
            ui.move_to(196.0, 30.0, None);
            assert!(ui.thumb().is_some(), "{y}");
            ui.press(196.0, 30.0);
            ui.move_to(100.0, 40.0, Some(MouseButton::Left));
            assert!(ui.thumb().is_some(), "{y}");
            ui.move_to(196.0, y, Some(MouseButton::Left));
            ui.release(196.0, y);
            ui.window.request_frame();
            assert_eq!(ui.drawn_thumb().expect("scroll thumb").0[2], width, "{y}");
        }
    }
}

//! Motion policy and frame scheduling for the desktop shell.

pub(crate) mod anchored_overlay;

use ui::{
    AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, Empty, Entity, Global,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, RenderOnce, ScaledPixels,
    TransformationMatrix, Window, point, px, scheduler::Instant, size,
};
use ui_kit::{
    MotionPolicy, MotionPreset, PresenceTransition, ScalarTransition, TransformOpacityLayer,
};

struct DesktopMotionPolicy {
    policy: MotionPolicy,
    epoch: Instant,
}

impl Global for DesktopMotionPolicy {}

/// Set the motion policy for all desktop windows in this app.
pub fn set_desktop_motion_policy(app: &mut App, policy: MotionPolicy) {
    let epoch = desktop_policy(app).map_or_else(|| app.background_executor().now(), |p| p.epoch);
    app.set_global(DesktopMotionPolicy { policy, epoch });
    app.refresh_windows();
}

fn desktop_policy(app: &App) -> Option<&DesktopMotionPolicy> {
    app.has_global::<DesktopMotionPolicy>()
        .then(|| app.global::<DesktopMotionPolicy>())
}

pub(crate) fn policy(app: &App) -> MotionPolicy {
    if app.reduce_motion() {
        MotionPolicy::REDUCED
    } else {
        desktop_policy(app).map_or(MotionPolicy::INSTANT, |p| p.policy)
    }
}

pub(crate) fn now_ms(app: &App) -> f64 {
    desktop_policy(app).map_or(0.0, |p| {
        app.background_executor()
            .now()
            .saturating_duration_since(p.epoch)
            .as_secs_f64()
            * 1000.0
    })
}

pub(crate) fn drive_frame_if_active(active: bool, window: &mut Window) {
    if active {
        window.request_animation_frame();
    }
}

pub(crate) fn scalar(
    key: impl Into<ElementId>,
    target: f32,
    preset: MotionPreset,
    window: &mut Window,
    app: &mut App,
) -> (f32, bool) {
    let policy = policy(app);
    if policy.resolve_duration_ms(preset.duration_ms) == 0.0 {
        return (target, false);
    }

    let now = now_ms(app);
    let state = window.use_keyed_state(key, app, |_, _| ScalarTransition::default());
    let (value, active) = state.update(app, |state, _| {
        state.set_target(target, now, preset, policy);
        (state.sample(now), state.is_active(now))
    });
    drive_frame_if_active(active, window);
    (value, active)
}

/// Geometry transform parameters applied by [`OverlayPresenceLayer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayTransform {
    /// Starting scale at `progress == 0.0` around the shifted element center.
    pub(crate) scale_from: f32,
    /// Vertical offset in logical pixels at `progress == 0.0`.
    pub(crate) slide_y_px: f32,
    /// Vertical offset as a fraction of the element height at `progress == 0.0`.
    pub(crate) slide_y_ratio: f32,
}

impl OverlayTransform {
    /// Popover slide-and-fade transform (`-8px -> 0px`, opacity `0 -> 1`).
    pub(crate) const POPOVER_SLIDE_FADE: Self = Self {
        scale_from: 1.0,
        slide_y_px: -8.0,
        slide_y_ratio: 0.0,
    };

    pub(crate) fn slide_y(self, bounds: Bounds<Pixels>, progress: f32) -> f32 {
        let remaining = 1.0 - progress.clamp(0.0, 1.0);
        self.slide_y_px * remaining + f32::from(bounds.size.height) * self.slide_y_ratio * remaining
    }

    pub(crate) fn paint_matrix(
        self,
        bounds: Bounds<Pixels>,
        progress: f32,
    ) -> TransformationMatrix {
        let p = progress.clamp(0.0, 1.0);
        let scale = self.scale_from + (1.0 - self.scale_from) * p;
        if (scale - 1.0).abs() <= f32::EPSILON {
            return TransformationMatrix::unit();
        }
        let dy = self.slide_y(bounds, p);
        let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
        let cy = f32::from(bounds.origin.y) + dy + f32::from(bounds.size.height) * 0.5;
        TransformationMatrix::unit()
            .translate(point(ScaledPixels(cx), ScaledPixels(cy)))
            .scale(size(scale, scale))
            .translate(point(ScaledPixels(-cx), ScaledPixels(-cy)))
    }
}

/// Visual and input state for one frame of a shell overlay transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayPresenceStyle {
    pub(crate) progress: f32,
    pub(crate) accepts_input: bool,
    pub(crate) is_active: bool,
}

impl OverlayPresenceStyle {
    pub(crate) const STATIC: Self = Self {
        progress: 1.0,
        accepts_input: true,
        is_active: false,
    };

    /// Wrap an overlay surface when animating or exiting; pass through at rest.
    pub(crate) fn wrap(self, child: AnyElement, transform: OverlayTransform) -> AnyElement {
        if !self.is_active && self.accepts_input && self.progress >= 1.0 {
            child
        } else {
            OverlayPresenceLayer {
                child,
                accepts_input: self.accepts_input,
                progress: self.progress,
                is_active: self.is_active,
                transform,
            }
            .into_any_element()
        }
    }
}

/// Output of [`overlay_presence`] for a mounted (entering, settled, or closing) overlay.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OverlayPresenceFrame<T> {
    pub(crate) item: T,
    pub(crate) style: OverlayPresenceStyle,
}

/// Advance a keyed overlay presence transition driven by scheduler time.
///
/// Under `INSTANT` or `REDUCED`, returns early without allocating keyed state
/// or requesting animation frames.
pub(crate) fn overlay_presence<T: Clone + 'static>(
    key: impl Into<ElementId>,
    current: Option<T>,
    preset: MotionPreset,
    window: &mut Window,
    app: &mut App,
) -> Option<OverlayPresenceFrame<T>> {
    let policy = policy(app);
    if policy.resolve_duration_ms(preset.duration_ms) == 0.0 {
        return current.map(|item| OverlayPresenceFrame {
            item,
            style: OverlayPresenceStyle::STATIC,
        });
    }

    let now = now_ms(app);
    let state = window.use_keyed_state(key, app, |_, _| PresenceTransition::<T>::default());
    let (frame, active) = state.update(app, |presence, _| {
        presence.advance(now);
        match current {
            Some(item) => presence.open(item, now, preset, policy),
            None => presence.close(now, preset, policy),
        }
        let active = presence.is_active(now);
        let frame = presence.item().cloned().map(|item| OverlayPresenceFrame {
            item,
            style: OverlayPresenceStyle {
                progress: presence.progress(now),
                accepts_input: presence.accepts_input(),
                is_active: active,
            },
        });
        (frame, active)
    });
    drive_frame_if_active(active, window);
    frame
}

struct OverlayPresenceSlot<T, V, F> {
    key: ElementId,
    current: Option<T>,
    preset: MotionPreset,
    entity: Entity<V>,
    render_child: F,
}

impl<T, V, F> RenderOnce for OverlayPresenceSlot<T, V, F>
where
    T: Clone + 'static,
    V: 'static,
    F: FnOnce(&V, &T, OverlayPresenceStyle, &mut Context<V>) -> AnyElement + 'static,
{
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Some(frame) = overlay_presence(self.key, self.current, self.preset, window, app) else {
            return Empty.into_any_element();
        };
        let render_child = self.render_child;
        self.entity.update(app, |view, cx| {
            render_child(view, &frame.item, frame.style, cx)
        })
    }
}

/// Bridge [`overlay_presence`] into callers that do not take `&mut Window`.
pub(crate) fn overlay_presence_slot<T, V, F>(
    key: impl Into<ElementId>,
    current: Option<T>,
    preset: MotionPreset,
    entity: Entity<V>,
    render_child: F,
) -> AnyElement
where
    T: Clone + 'static,
    V: 'static,
    F: FnOnce(&V, &T, OverlayPresenceStyle, &mut Context<V>) -> AnyElement + 'static,
{
    ui::ViewElement::new(OverlayPresenceSlot {
        key: key.into(),
        current,
        preset,
        entity,
        render_child,
    })
    .into_any_element()
}

/// Wraps a shell overlay surface with transition paint effects and full-channel
/// exit input shielding (`ContentMask { bounds: Bounds::default() }` in prepaint).
pub(crate) struct OverlayPresenceLayer {
    child: AnyElement,
    accepts_input: bool,
    progress: f32,
    is_active: bool,
    transform: OverlayTransform,
}

impl Element for OverlayPresenceLayer {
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
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        let dy = self.transform.slide_y(bounds, self.progress);
        let mut prepaint_child = |window: &mut Window| {
            window.with_element_offset(point(px(0.0), px(dy)), |window| {
                self.child.prepaint(window, app);
            });
        };
        if self.accepts_input {
            prepaint_child(window);
        } else {
            window.with_content_mask(
                Some(ContentMask {
                    bounds: Bounds::default(),
                }),
                prepaint_child,
            );
        }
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
        let layer = TransformOpacityLayer {
            transform: self.transform.paint_matrix(bounds, self.progress),
            opacity: self.progress.clamp(0.0, 1.0),
            is_active: self.is_active,
        };
        layer.paint(window, |window| self.child.paint(window, app));
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use ui::{AppContext, Application, Context, HeadlessPlatform, Render, WindowOptions, div};
    use ui_kit::motion::{SEGMENT_SLIDE, TOGGLE_KNOB};

    use super::*;

    #[test]
    fn settings_motion_samples_the_scheduler_and_settles() {
        struct Probe {
            target: Rc<Cell<f32>>,
            sample: Rc<Cell<(f32, bool)>>,
            preset: MotionPreset,
        }

        impl Render for Probe {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut Context<Self>,
            ) -> impl ui::IntoElement {
                self.sample
                    .set(scalar("probe", self.target.get(), self.preset, window, cx));
                div()
            }
        }

        for (preset, probe_ms, end_ms) in [(TOGGLE_KNOB, 150, 200), (SEGMENT_SLIDE, 150, 250)] {
            let platform = HeadlessPlatform::new(320, 200, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let target = Rc::new(Cell::new(0.0));
            let sample = Rc::new(Cell::new((0.0, false)));
            app.update(|app| {
                assert_eq!(policy(app), MotionPolicy::INSTANT);
                set_desktop_motion_policy(app, MotionPolicy::LIVE);
                app.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| Probe {
                        target: target.clone(),
                        sample: sample.clone(),
                        preset,
                    })
                })
                .expect("open motion probe");
            });
            let window = platform.windows().pop().expect("headless window");
            let draw = || {
                app.update(App::refresh_windows);
                window.request_frame();
            };
            draw();
            assert_eq!(sample.get(), (0.0, false));
            target.set(1.0);
            draw();
            assert_eq!(sample.get(), (0.0, true));
            for frame in 1..=9 {
                let timestamp = frame * probe_ms / 9;
                let previous = (frame - 1) * probe_ms / 9;
                platform.advance_clock(Duration::from_millis(timestamp - previous));
                draw();
            }
            let (value, active) = sample.get();
            assert!(active);
            if preset == TOGGLE_KNOB {
                assert!(value > 1.0);
            } else {
                assert!((0.0..1.0).contains(&value));
            }
            platform.advance_clock(Duration::from_millis(end_ms - probe_ms));
            draw();
            assert_eq!(sample.get(), (1.0, false));

            for policy in [MotionPolicy::INSTANT, MotionPolicy::REDUCED] {
                app.update(|app| set_desktop_motion_policy(app, policy));
                target.set(1.0 - target.get());
                draw();
                assert_eq!(sample.get(), (target.get(), false));
            }
        }
    }

    #[test]
    fn overlay_transform_computes_popover_slide_and_centered_modal_scale() {
        let bounds = Bounds::new(point(px(100.0), px(200.0)), size(px(376.0), px(400.0)));
        assert_eq!(
            OverlayTransform::POPOVER_SLIDE_FADE.slide_y(bounds, 0.0),
            -8.0
        );
        assert_eq!(
            OverlayTransform::POPOVER_SLIDE_FADE.slide_y(bounds, 0.5),
            -4.0
        );
        assert_eq!(
            OverlayTransform::POPOVER_SLIDE_FADE.slide_y(bounds, 1.0),
            0.0
        );
        assert_eq!(
            OverlayTransform::POPOVER_SLIDE_FADE.paint_matrix(bounds, 0.0),
            TransformationMatrix::unit()
        );

        let modal = OverlayTransform {
            scale_from: 0.96,
            slide_y_px: 0.0,
            slide_y_ratio: -0.02,
        };
        assert_eq!(modal.slide_y(bounds, 0.0), -8.0);
        assert_eq!(modal.slide_y(bounds, 1.0), 0.0);
        let at_start = modal.paint_matrix(bounds, 0.0);
        // Center of shifted bounds (288, 392) stays fixed under centered scale.
        let center = point(px(288.0), px(392.0));
        let mapped_center = at_start.apply(center);
        assert!((f32::from(mapped_center.x) - 288.0).abs() < 1e-3);
        assert!((f32::from(mapped_center.y) - 392.0).abs() < 1e-3);
        assert_eq!(
            modal.paint_matrix(bounds, 1.0),
            TransformationMatrix::unit()
        );
    }

    #[test]
    fn overlay_presence_handles_lifecycle_interrupts_reopen_policies_and_zero_steady_raf() {
        use std::cell::RefCell;

        use ui_kit::motion::POPOVER_SLIDE_FADE;

        struct Probe {
            current: Rc<Cell<Option<u32>>>,
            frame: Rc<RefCell<Option<OverlayPresenceFrame<u32>>>>,
            renders: Rc<Cell<u32>>,
        }

        impl Render for Probe {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut Context<Self>,
            ) -> impl ui::IntoElement {
                self.renders.set(self.renders.get() + 1);
                let frame = overlay_presence(
                    "overlay-probe",
                    self.current.get(),
                    POPOVER_SLIDE_FADE,
                    window,
                    cx,
                );
                *self.frame.borrow_mut() = frame;
                div()
            }
        }

        let platform = HeadlessPlatform::new(320, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let current = Rc::new(Cell::new(None));
        let frame = Rc::new(RefCell::new(None));
        let renders = Rc::new(Cell::new(0));
        app.update(|app| {
            set_desktop_motion_policy(app, MotionPolicy::LIVE);
            app.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|_| Probe {
                    current: current.clone(),
                    frame: frame.clone(),
                    renders: renders.clone(),
                })
            })
            .expect("open overlay presence probe");
        });
        let window = platform.windows().pop().expect("headless window");
        let draw = || {
            app.update(App::refresh_windows);
            window.request_frame();
        };

        // Steady closed: unmounted and 0 rAF.
        draw();
        assert!(frame.borrow().is_none());
        let closed_renders = renders.get();
        platform.advance_clock(Duration::from_millis(16));
        window.request_frame();
        assert_eq!(
            renders.get(),
            closed_renders,
            "steady closed must schedule zero animation frames"
        );

        // Open: 150ms enter, accepts_input from frame 0.
        current.set(Some(42));
        draw();
        let f0 = frame.borrow().clone().expect("mounted at open frame 0");
        assert_eq!(f0.item, 42);
        assert!(f0.style.accepts_input);
        assert!(f0.style.is_active);
        assert_eq!(f0.style.progress, 0.0);

        // Active enter schedules next frame automatically without refresh_windows.
        let active_renders = renders.get();
        platform.advance_clock(Duration::from_millis(75));
        window.request_frame();
        assert_eq!(renders.get(), active_renders + 1);
        let f_mid = frame.borrow().clone().expect("mid enter");
        assert!(f_mid.style.accepts_input);
        assert!(f_mid.style.is_active);
        assert!((0.1..0.9).contains(&f_mid.style.progress));

        // Settle at 150ms -> steady open schedules 0 rAF.
        platform.advance_clock(Duration::from_millis(75));
        window.request_frame();
        let f_end = frame.borrow().clone().expect("settled open");
        assert_eq!(f_end.style, OverlayPresenceStyle::STATIC);
        let open_renders = renders.get();
        platform.advance_clock(Duration::from_millis(16));
        window.request_frame();
        assert_eq!(
            renders.get(),
            open_renders,
            "steady open must schedule zero animation frames"
        );

        // Close: freezes item 42, disables input at t=0, fades out over 150ms.
        current.set(None);
        draw();
        let exit0 = frame.borrow().clone().expect("exit frame 0");
        assert_eq!(exit0.item, 42);
        assert!(!exit0.style.accepts_input);
        assert!(exit0.style.is_active);
        assert_eq!(exit0.style.progress, 1.0);

        platform.advance_clock(Duration::from_millis(75));
        window.request_frame();
        let exit_mid = frame.borrow().clone().expect("exit mid");
        assert_eq!(exit_mid.item, 42);
        assert!(!exit_mid.style.accepts_input);
        assert!(exit_mid.style.is_active);
        assert!((0.1..0.9).contains(&exit_mid.style.progress));

        // Re-open while closing: immediately restores accepts_input and reverses smoothly.
        current.set(Some(99));
        draw();
        let reopen0 = frame.borrow().clone().expect("reopen frame 0");
        assert_eq!(reopen0.item, 99);
        assert!(reopen0.style.accepts_input);
        assert!(reopen0.style.is_active);
        assert!((reopen0.style.progress - exit_mid.style.progress).abs() < 1e-4);

        // Proportional reversal duration is shorter than full 150ms.
        platform.advance_clock(Duration::from_millis(90));
        draw();
        let reopen_done = frame.borrow().clone().expect("reopen settled");
        assert_eq!(reopen_done.style, OverlayPresenceStyle::STATIC);

        // Close again and let exit finish -> unmounted and 0 rAF.
        current.set(None);
        draw();
        platform.advance_clock(Duration::from_millis(150));
        window.request_frame();
        assert!(frame.borrow().is_none());
        let after_exit_renders = renders.get();
        platform.advance_clock(Duration::from_millis(16));
        window.request_frame();
        assert_eq!(
            renders.get(),
            after_exit_renders,
            "settled exit must schedule zero animation frames"
        );

        // Interrupt enter mid-flight -> smooth reverse close with accepts_input == false.
        current.set(Some(7));
        draw();
        platform.advance_clock(Duration::from_millis(60));
        window.request_frame();
        let enter_p = frame.borrow().clone().expect("mid enter").style.progress;
        assert!((0.05..0.95).contains(&enter_p));
        current.set(None);
        draw();
        let int_exit = frame.borrow().clone().expect("interrupted close");
        assert_eq!(int_exit.item, 7);
        assert!(!int_exit.style.accepts_input);
        assert!(int_exit.style.is_active);
        assert!((int_exit.style.progress - enter_p).abs() < 1e-4);

        // INSTANT and REDUCED drop in-flight exit in the same frame and never schedule rAF.
        for mode in [MotionPolicy::INSTANT, MotionPolicy::REDUCED] {
            app.update(|app| set_desktop_motion_policy(app, mode));
            draw();
            assert!(frame.borrow().is_none());
            current.set(Some(123));
            draw();
            let opened = frame.borrow().clone().expect("instant open");
            assert_eq!(opened.style, OverlayPresenceStyle::STATIC);
            let before = renders.get();
            platform.advance_clock(Duration::from_millis(16));
            window.request_frame();
            assert_eq!(renders.get(), before);
            current.set(None);
            draw();
            assert!(frame.borrow().is_none());
        }
    }

    #[test]
    fn overlay_presence_layer_blocks_clicks_and_scroll_while_closing() {
        use ui::{
            InteractiveElement, Modifiers, ParentElement, PlatformInput, ScrollDelta, ScrollEvent,
            StatefulInteractiveElement, Styled, TouchPhase,
        };

        use crate::DesktopFlexExt as _;

        struct ShieldProbe {
            accepts_input: Rc<Cell<bool>>,
            under_clicks: Rc<Cell<u32>>,
            overlay_clicks: Rc<Cell<u32>>,
            under_scrolls: Rc<Cell<u32>>,
            overlay_scrolls: Rc<Cell<u32>>,
        }

        impl Render for ShieldProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl ui::IntoElement {
                let under_clicks = self.under_clicks.clone();
                let overlay_clicks = self.overlay_clicks.clone();
                let under_scrolls = self.under_scrolls.clone();
                let overlay_scrolls = self.overlay_scrolls.clone();
                let accepts_input = self.accepts_input.get();
                let overlay_card = div()
                    .id("shield-overlay")
                    .absolute()
                    .left(px(40.0))
                    .top(px(40.0))
                    .w(px(160.0))
                    .h(px(120.0))
                    .occlude()
                    .on_scroll(move |_, _, cx| {
                        overlay_scrolls.set(overlay_scrolls.get() + 1);
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .id("shield-overlay-btn")
                            .w_full()
                            .h_full()
                            .block_mouse_except_scroll()
                            .cursor_pointer()
                            .on_click(move |_, _, _| {
                                overlay_clicks.set(overlay_clicks.get() + 1);
                            }),
                    )
                    .into_any_element();
                let style = OverlayPresenceStyle {
                    progress: 0.5,
                    accepts_input,
                    is_active: true,
                };
                div()
                    .relative()
                    .size_full()
                    .child(
                        div()
                            .id("shield-under")
                            .size_full()
                            .on_scroll(move |_, _, _| {
                                under_scrolls.set(under_scrolls.get() + 1);
                            })
                            .child(div().id("shield-under-btn").size_full().on_click(
                                move |_, _, _| {
                                    under_clicks.set(under_clicks.get() + 1);
                                },
                            )),
                    )
                    .child(style.wrap(overlay_card, OverlayTransform::POPOVER_SLIDE_FADE))
            }
        }

        let platform = HeadlessPlatform::new(320, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let accepts_input = Rc::new(Cell::new(true));
        let under_clicks = Rc::new(Cell::new(0));
        let overlay_clicks = Rc::new(Cell::new(0));
        let under_scrolls = Rc::new(Cell::new(0));
        let overlay_scrolls = Rc::new(Cell::new(0));
        app.update(|app| {
            app.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|_| ShieldProbe {
                    accepts_input: accepts_input.clone(),
                    under_clicks: under_clicks.clone(),
                    overlay_clicks: overlay_clicks.clone(),
                    under_scrolls: under_scrolls.clone(),
                    overlay_scrolls: overlay_scrolls.clone(),
                })
            })
            .expect("open shield probe");
        });
        let window = platform.windows().pop().expect("headless window");
        let draw = || {
            app.update(App::refresh_windows);
            window.request_frame();
        };
        let hit = point(px(100.0), px(100.0));
        let wheel = PlatformInput::Scroll(ScrollEvent {
            position: hit,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-24.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        });

        // While entering (accepts_input == true): overlay intercepts click and wheel.
        draw();
        window.simulate_click(hit);
        window.dispatch_input(wheel.clone());
        assert_eq!(overlay_clicks.get(), 1);
        assert_eq!(under_clicks.get(), 0);
        assert_eq!(overlay_scrolls.get(), 1);
        assert_eq!(under_scrolls.get(), 0);

        // While closing (accepts_input == false): empty content_mask makes all hitboxes pass through.
        accepts_input.set(false);
        draw();
        window.simulate_click(hit);
        window.dispatch_input(wheel);
        assert_eq!(
            overlay_clicks.get(),
            1,
            "exiting overlay must not receive clicks"
        );
        assert_eq!(
            under_clicks.get(),
            1,
            "clicks during exit must pass straight through to underlying content"
        );
        assert_eq!(
            overlay_scrolls.get(),
            1,
            "exiting overlay must not intercept scroll wheel"
        );
        assert_eq!(
            under_scrolls.get(),
            1,
            "scroll wheel during exit must pass straight through to underlying content"
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn notifications_popover_presence_freezes_rect_blocks_exit_input_and_matches_instant_png() {
        use std::path::PathBuf;

        use affine_client::{
            AccountAccess,
            remote::{
                Notification, NotificationKind, NotificationLevel, NotificationTarget,
                NotificationsPort, Page, PageQuery, RemoteFuture,
            },
        };
        use affine_store::{AccountScope, CanonicalOrigin};
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, cloud::DesktopCollabPorts, editor_host::tests::open_test_shell,
        };

        struct FixedNotifications(Vec<Notification>);
        impl NotificationsPort for FixedNotifications {
            fn list_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a PageQuery,
            ) -> RemoteFuture<'a, Page<Notification>> {
                let items = self.0.clone();
                let total_count = items.len() as u32;
                Box::pin(async move {
                    Ok(Page {
                        items,
                        start_cursor: None,
                        end_cursor: None,
                        has_next_page: false,
                        total_count,
                    })
                })
            }
            fn read_notification<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, bool> {
                Box::pin(async { Ok(true) })
            }
            fn read_all_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
            ) -> RemoteFuture<'a, bool> {
                Box::pin(async { Ok(true) })
            }
        }

        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.example.test").expect("origin"),
            user_id: "lin".into(),
        };
        let items = vec![
            Notification {
                id: "n-mention".into(),
                kind: NotificationKind::CommentMention,
                level: NotificationLevel::Default,
                read: false,
                created_at_ms: 1_765_152_000_000,
                updated_at_ms: 1_765_152_000_000,
                target: NotificationTarget {
                    workspace_id: Some("ws-1".into()),
                    workspace_name: Some("Product Design".into()),
                    doc_id: Some("doc-1".into()),
                    doc_title: Some("Release Notes".into()),
                    ..Default::default()
                },
            },
            Notification {
                id: "n-comment".into(),
                kind: NotificationKind::Comment,
                level: NotificationLevel::Default,
                read: true,
                created_at_ms: 1_765_148_400_000,
                updated_at_ms: 1_765_148_400_000,
                target: NotificationTarget {
                    workspace_id: Some("ws-1".into()),
                    workspace_name: Some("Product Design".into()),
                    doc_id: Some("doc-2".into()),
                    doc_title: Some("Architecture Spec".into()),
                    ..Default::default()
                },
            },
        ];

        let open_shell = |mode: MotionPolicy| {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            let scope = scope.clone();
            let items = items.clone();
            app.update(|cx| {
                set_desktop_motion_policy(cx, mode);
                handle
                    .update(cx, |view, _, cx| {
                        view.cloud.active_scope = Some(scope.clone());
                        view.cloud
                            .access
                            .insert(scope.clone(), AccountAccess::Active);
                        view.cloud.auth_generations.insert(scope, 1);
                        view.attach_collab_ports(
                            DesktopCollabPorts {
                                notifications: Some(Box::new(FixedNotifications(items))),
                                ..Default::default()
                            },
                            cx,
                        );
                        view.sync_notification_inbox(cx);
                    })
                    .expect("setup shell");
            });
            platform.run_until_parked();
            app.update(App::refresh_windows);
            window.request_frame();
            platform.run_until_parked();
            (platform, app, handle, window)
        };

        let capture_png = |app: &ui::ApplicationHandle,
                           handle: &ui::WindowHandle<crate::DesktopShellView>|
         -> Vec<u8> {
            let image = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.render_to_image().expect("render png")
                    })
                    .expect("window")
            });
            let mut bytes = Vec::new();
            image
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .expect("encode png");
            bytes
        };

        let (inst_plat, inst_app, inst_handle, inst_win) = open_shell(MotionPolicy::INSTANT);
        let (live_plat, live_app, live_handle, live_win) = open_shell(MotionPolicy::LIVE);

        // 1. Pre-action steady closed: LIVE PNG == INSTANT PNG byte-for-byte.
        let instant_before = capture_png(&inst_app, &inst_handle);
        let live_before = capture_png(&live_app, &live_handle);
        assert_eq!(
            live_before, instant_before,
            "LIVE and INSTANT pre-action closed PNGs must be byte-identical"
        );

        let frames_dir = std::env::var_os("AFFINE_NOTIF_MOTION_FRAMES_DIR").map(PathBuf::from);
        if let Some(dir) = &frames_dir {
            std::fs::create_dir_all(dir).expect("create frames dir");
            std::fs::write(dir.join("instant-before.png"), &instant_before).expect("write");
            std::fs::write(dir.join("live-before.png"), &live_before).expect("write");
        }
        let mut frame_index = 0u32;
        let mut record_frame = |app: &ui::ApplicationHandle,
                                handle: &ui::WindowHandle<crate::DesktopShellView>,
                                win: &ui::HeadlessWindow| {
            if let Some(dir) = &frames_dir {
                app.update(App::refresh_windows);
                win.request_frame();
                let bytes = capture_png(app, handle);
                std::fs::write(dir.join(format!("frame_{frame_index:04}.png")), bytes)
                    .expect("write frame");
                frame_index += 1;
            }
        };

        // Hold 12 frames (0.2s) closed for video lead-in.
        for _ in 0..12 {
            record_frame(&live_app, &live_handle, &live_win);
            live_plat.advance_clock(Duration::from_nanos(16_666_667));
        }

        // 2. Open notifications in both shells.
        inst_app.update(|cx| {
            inst_handle
                .update(cx, |v, _, cx| v.toggle_notifications(cx))
                .expect("toggle instant");
        });
        inst_plat.run_until_parked();
        inst_app.update(App::refresh_windows);
        inst_win.request_frame();

        live_app.update(|cx| {
            live_handle
                .update(cx, |v, _, cx| v.toggle_notifications(cx))
                .expect("toggle live");
        });
        live_plat.run_until_parked();

        // Step 150ms enter at 60fps (9 frames x 16.67ms + 1 frame settle).
        let mut live_mid_enter = Vec::new();
        for step in 0..=10 {
            live_app.update(App::refresh_windows);
            live_win.request_frame();
            if step == 4 {
                live_mid_enter = capture_png(&live_app, &live_handle);
            }
            record_frame(&live_app, &live_handle, &live_win);
            if step < 10 {
                live_plat.advance_clock(Duration::from_nanos(16_666_667));
            }
        }
        let instant_open = capture_png(&inst_app, &inst_handle);
        let live_open = capture_png(&live_app, &live_handle);
        assert_ne!(
            live_mid_enter, live_before,
            "mid-enter must differ from closed"
        );
        assert_ne!(
            live_mid_enter, live_open,
            "mid-enter must differ from settled open"
        );
        assert_eq!(
            live_open, instant_open,
            "LIVE settled open PNG must be byte-identical to INSTANT open PNG"
        );
        if let Some(dir) = &frames_dir {
            std::fs::write(dir.join("instant-open.png"), &instant_open).expect("write");
            std::fs::write(dir.join("live-open.png"), &live_open).expect("write");
        }

        // Hold 18 frames (0.3s) open for video clarity.
        for _ in 0..18 {
            record_frame(&live_app, &live_handle, &live_win);
            live_plat.advance_clock(Duration::from_nanos(16_666_667));
        }

        // 3. Close notifications in both shells; verify mid-exit frames fade smoothly and settle byte-identical.
        inst_app.update(|cx| {
            inst_handle
                .update(cx, |v, _, cx| v.toggle_notifications(cx))
                .expect("close instant");
        });
        inst_plat.run_until_parked();
        inst_app.update(App::refresh_windows);
        inst_win.request_frame();

        live_app.update(|cx| {
            live_handle
                .update(cx, |v, _, cx| v.toggle_notifications(cx))
                .expect("close live");
        });
        live_plat.run_until_parked();

        let mut live_mid_exit = Vec::new();
        for step in 0..=10 {
            live_app.update(App::refresh_windows);
            live_win.request_frame();
            if step == 4 {
                live_mid_exit = capture_png(&live_app, &live_handle);
            }
            record_frame(&live_app, &live_handle, &live_win);
            if step < 10 {
                live_plat.advance_clock(Duration::from_nanos(16_666_667));
            }
        }
        let instant_closed = capture_png(&inst_app, &inst_handle);
        let live_closed = capture_png(&live_app, &live_handle);
        assert_ne!(live_mid_exit, live_open, "mid-exit must differ from open");
        assert_ne!(
            live_mid_exit, live_closed,
            "mid-exit must differ from closed"
        );
        assert_eq!(
            live_closed, instant_closed,
            "LIVE settled closed PNG must be byte-identical to INSTANT closed PNG"
        );
        if let Some(dir) = &frames_dir {
            std::fs::write(dir.join("instant-closed.png"), &instant_closed).expect("write");
            std::fs::write(dir.join("live-closed.png"), &live_closed).expect("write");
        }

        // Hold 12 frames (0.2s) closed for video tail.
        for _ in 0..12 {
            record_frame(&live_app, &live_handle, &live_win);
            live_plat.advance_clock(Duration::from_nanos(16_666_667));
        }

        // 4. Freeze PopoverRect when closing while simultaneously collapsing the sidebar.
        //    Verify both geometric snapshot bounds (origin.x >= 250) and exact pixel diff
        //    against a matched LIVE control shell collapsing its sidebar at the exact same t=75ms
        //    (canceling out the 300ms sidebar slide animation pixel-for-pixel).
        let (ctrl_plat, ctrl_app, ctrl_handle, ctrl_win) = open_shell(MotionPolicy::LIVE);
        live_app.update(|cx| {
            live_handle
                .update(cx, |v, _, cx| v.toggle_notifications(cx))
                .expect("reopen live");
        });
        live_plat.run_until_parked();
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        live_plat.advance_clock(Duration::from_millis(160));
        live_app.update(App::refresh_windows);
        live_win.request_frame();

        live_app.update(|cx| {
            live_handle
                .update(cx, |v, _, cx| {
                    v.cloud.notifications.visible = false;
                    v.state.sidebar.open = false;
                    cx.notify();
                })
                .expect("close + collapse sidebar");
        });
        live_plat.run_until_parked();
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        live_plat.advance_clock(Duration::from_millis(75));
        live_app.update(App::refresh_windows);
        live_win.request_frame();

        ctrl_app.update(|cx| {
            ctrl_handle
                .update(cx, |v, _, cx| {
                    v.state.sidebar.open = false;
                    cx.notify();
                })
                .expect("collapse control sidebar");
        });
        ctrl_plat.run_until_parked();
        ctrl_app.update(App::refresh_windows);
        ctrl_win.request_frame();
        ctrl_plat.advance_clock(Duration::from_millis(75));
        ctrl_app.update(App::refresh_windows);
        ctrl_win.request_frame();

        let (frozen_popover_x, frozen_exit_img) = live_app.update(|cx| {
            live_handle
                .update(cx, |_, window, _| {
                    let bounds = window.frame_snapshot().elements["desktop.notifications"].bounds;
                    let img = window.render_to_image().expect("frozen exit");
                    (bounds.x, img)
                })
                .expect("window")
        });
        assert!(
            frozen_popover_x >= 250.0,
            "fading popover snapshot origin.x must stay frozen at docked >= 250px (got {frozen_popover_x})"
        );
        let ctrl_collapse_img = ctrl_app.update(|cx| {
            ctrl_handle
                .update(cx, |_, window, _| {
                    window.render_to_image().expect("control collapse")
                })
                .expect("window")
        });
        // Pixel diff at matched t=75ms cancels the 300ms sidebar collapse animation completely:
        // only the fading popover remains, strictly in frozen docked x=256..630 (30px shadow
        // halo stays >= x=196) with zero diff in collapsed fallback x=12..180.
        let mut diff_left_zone = 0u64;
        let mut diff_frozen_zone = 0u64;
        for y in 150..500 {
            for x in 12..180 {
                if frozen_exit_img.get_pixel(x, y) != ctrl_collapse_img.get_pixel(x, y) {
                    diff_left_zone += 1;
                }
            }
            for x in 256..630 {
                if frozen_exit_img.get_pixel(x, y) != ctrl_collapse_img.get_pixel(x, y) {
                    diff_frozen_zone += 1;
                }
            }
        }
        assert!(
            diff_frozen_zone > 5_000,
            "fading popover should remain painted in frozen x=256..630 zone (got {diff_frozen_zone})"
        );
        assert_eq!(
            diff_left_zone, 0,
            "fading popover must not jump left into x=12..180 when sidebar collapses (got {diff_left_zone})"
        );

        // 5. Clicking over a fading notifications popover must not trigger notification actions.
        live_plat.advance_clock(Duration::from_millis(260));
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        live_app.update(|cx| {
            live_handle
                .update(cx, |v, _, cx| {
                    v.state.sidebar.open = true;
                    v.toggle_notifications(cx);
                })
                .expect("reopen for click check");
        });
        live_plat.run_until_parked();
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        live_plat.advance_clock(Duration::from_millis(320));
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        live_app.update(|cx| {
            live_handle
                .update(cx, |v, _, cx| v.toggle_notifications(cx))
                .expect("close for click check");
        });
        live_plat.run_until_parked();
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        live_plat.advance_clock(Duration::from_millis(75));
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        live_win.simulate_click(point(px(360.0), px(250.0)));
        live_plat.run_until_parked();
        let unread = live_app.update(|cx| {
            live_handle
                .update(cx, |v, _, _| v.cloud.notifications.unread())
                .expect("unread")
        });
        assert_eq!(unread, 1, "exiting popover must not accept clicks");
    }
}

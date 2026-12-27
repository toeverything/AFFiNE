//! Motion policy and frame scheduling for the desktop shell.

pub(crate) mod anchored_overlay;
#[cfg(test)]
pub(crate) mod modal_enter_tests;

use ui::{
    AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, Empty, Entity, Global,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, RenderOnce, ScaledPixels,
    TransformationMatrix, Window, point, px, scheduler::Instant, size,
};
use ui_kit::{
    MotionPreset, PresenceTransition, ScalarTransition, TransformOpacityLayer, motion::MASK_FADE,
};

pub use ui_kit::MotionPolicy;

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

/// Ensure a monotonic scheduler epoch exists even when a host or test keeps the default
/// [`MotionPolicy::INSTANT`] without calling [`set_desktop_motion_policy`].
pub(crate) fn ensure_epoch(app: &mut App) {
    if !app.has_global::<DesktopMotionPolicy>() {
        let epoch = app.background_executor().now();
        app.set_global(DesktopMotionPolicy {
            policy: MotionPolicy::INSTANT,
            epoch,
        });
    }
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
    /// Popover slide-and-fade transform (`-10px -> 0px`, opacity `0 -> 1`).
    pub(crate) const POPOVER_SLIDE_FADE: Self = Self {
        scale_from: 1.0,
        slide_y_px: -10.0,
        slide_y_ratio: 0.0,
    };
    /// Centered modal and QuickSearch panel transform (`translateY(-2%) scale(0.96)`, opacity `0 -> 1`).
    pub(crate) const MODAL_FADE_SCALE: Self = Self {
        scale_from: 0.96,
        slide_y_px: 0.0,
        slide_y_ratio: -0.02,
    };
    /// Scrim / backdrop fade-only transform (opacity `0 -> 1`, no translation or scale).
    pub(crate) const MASK_FADE: Self = Self {
        scale_from: 1.0,
        slide_y_px: 0.0,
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

/// Sample enter presence styles for a modal backdrop (`MASK_FADE`) and card (`card_preset`).
pub(crate) fn modal_enter_styles(
    key: impl Into<ElementId>,
    card_preset: MotionPreset,
    window: &mut Window,
    app: &mut App,
) -> (OverlayPresenceStyle, OverlayPresenceStyle) {
    let key = key.into();
    let mask = overlay_presence((key.clone(), "mask"), Some(()), MASK_FADE, window, app)
        .map_or(OverlayPresenceStyle::STATIC, |frame| frame.style);
    let card = overlay_presence((key, "card"), Some(()), card_preset, window, app)
        .map_or(OverlayPresenceStyle::STATIC, |frame| frame.style);
    (mask, card)
}

struct ModalEnterLayer<F> {
    key: ElementId,
    card_preset: MotionPreset,
    render_layer: F,
}

impl<F> RenderOnce for ModalEnterLayer<F>
where
    F: FnOnce(OverlayPresenceStyle, OverlayPresenceStyle, &mut Window, &mut App) -> AnyElement
        + 'static,
{
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let (mask, card) = modal_enter_styles(self.key, self.card_preset, window, app);
        (self.render_layer)(mask, card, window, app)
    }
}

/// Drive enter transitions for a modal backdrop (`MASK_FADE`) and card (`card_preset`).
pub(crate) fn modal_enter_layer<F>(
    key: impl Into<ElementId>,
    card_preset: MotionPreset,
    render_layer: F,
) -> AnyElement
where
    F: FnOnce(OverlayPresenceStyle, OverlayPresenceStyle, &mut Window, &mut App) -> AnyElement
        + 'static,
{
    ui::ViewElement::new(ModalEnterLayer {
        key: key.into(),
        card_preset,
        render_layer,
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
    fn desktop_motion_policy_follows_reduce_motion() {
        for (initial, expected) in [(false, MotionPolicy::LIVE), (true, MotionPolicy::REDUCED)] {
            let app = Application::with_platform(HeadlessPlatform::new(320, 200, 1.0))
                .run_embedded(move |app| {
                    assert_eq!(policy(app), MotionPolicy::INSTANT);
                    app.set_reduce_motion(initial);
                    set_desktop_motion_policy(app, MotionPolicy::LIVE);
                });

            app.update(|app| {
                assert_eq!(policy(app), expected, "initial reduce motion: {initial}");
                app.set_reduce_motion(true);
                assert_eq!(policy(app), MotionPolicy::REDUCED);
                app.set_reduce_motion(false);
                assert_eq!(policy(app), MotionPolicy::LIVE);
            });
        }
    }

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
            -10.0
        );
        assert_eq!(
            OverlayTransform::POPOVER_SLIDE_FADE.slide_y(bounds, 0.5),
            -5.0
        );
        assert_eq!(
            OverlayTransform::POPOVER_SLIDE_FADE.slide_y(bounds, 1.0),
            0.0
        );
        assert_eq!(
            OverlayTransform::POPOVER_SLIDE_FADE.paint_matrix(bounds, 0.0),
            TransformationMatrix::unit()
        );

        let modal = OverlayTransform::MODAL_FADE_SCALE;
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

        assert_eq!(OverlayTransform::MASK_FADE.slide_y(bounds, 0.0), 0.0);
        assert_eq!(
            OverlayTransform::MASK_FADE.paint_matrix(bounds, 0.0),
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

    #[test]
    fn modal_quick_panel_and_mask_presets_interpolate_under_live_and_settle_zero_idle_raf() {
        use std::cell::RefCell;

        use ui_kit::motion::{MASK_FADE, MODAL_FADE_SCALE, QUICK_PANEL_FADE_SCALE};

        struct Probe {
            current: Rc<Cell<Option<u32>>>,
            frame: Rc<RefCell<Option<OverlayPresenceFrame<u32>>>>,
            renders: Rc<Cell<u32>>,
            preset: MotionPreset,
        }

        impl Render for Probe {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut Context<Self>,
            ) -> impl ui::IntoElement {
                self.renders.set(self.renders.get() + 1);
                *self.frame.borrow_mut() =
                    overlay_presence("preset-probe", self.current.get(), self.preset, window, cx);
                div()
            }
        }

        for (preset, duration_ms) in [
            (MODAL_FADE_SCALE, 150_u64),
            (QUICK_PANEL_FADE_SCALE, 120),
            (MASK_FADE, 150),
        ] {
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
                        preset,
                    })
                })
                .expect("open preset probe");
            });
            let window = platform.windows().pop().expect("headless window");
            let draw = || {
                app.update(App::refresh_windows);
                window.request_frame();
            };

            draw();
            assert!(frame.borrow().is_none());

            current.set(Some(1));
            draw();
            let f0 = frame.borrow().clone().expect("open frame 0");
            assert_eq!(f0.style.progress, 0.0);
            assert!(f0.style.is_active);
            assert!(f0.style.accepts_input);

            platform.advance_clock(Duration::from_millis(duration_ms / 2));
            window.request_frame();
            let f_mid = frame.borrow().clone().expect("mid enter");
            assert!((0.1..0.9).contains(&f_mid.style.progress));
            assert!(f_mid.style.is_active);

            platform.advance_clock(Duration::from_millis(duration_ms - duration_ms / 2));
            window.request_frame();
            let f_end = frame.borrow().clone().expect("settled enter");
            assert_eq!(f_end.style, OverlayPresenceStyle::STATIC);

            let steady_open = renders.get();
            platform.advance_clock(Duration::from_millis(16));
            window.request_frame();
            assert_eq!(renders.get(), steady_open);

            current.set(None);
            draw();
            let exit0 = frame.borrow().clone().expect("exit frame 0");
            assert_eq!(exit0.style.progress, 1.0);
            assert!(!exit0.style.accepts_input);
            assert!(exit0.style.is_active);

            platform.advance_clock(Duration::from_millis(duration_ms));
            window.request_frame();
            assert!(frame.borrow().is_none());
            let steady_closed = renders.get();
            platform.advance_clock(Duration::from_millis(16));
            window.request_frame();
            assert_eq!(renders.get(), steady_closed);

            for mode in [MotionPolicy::REDUCED, MotionPolicy::INSTANT] {
                app.update(|app| set_desktop_motion_policy(app, mode));
                current.set(Some(2));
                draw();
                assert_eq!(
                    frame.borrow().as_ref().expect("degraded open").style,
                    OverlayPresenceStyle::STATIC
                );
                let idle = renders.get();
                platform.advance_clock(Duration::from_millis(16));
                window.request_frame();
                assert_eq!(renders.get(), idle);
                current.set(None);
                draw();
                assert!(frame.borrow().is_none());
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn quick_search_and_modals_animate_under_live_and_settle_identical_to_instant() {
        use ui_tokens::ThemeMode;

        use crate::{DesktopAppState, editor_host::tests::open_test_shell};

        let open_shell = |mode: MotionPolicy| {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            app.update(|cx| set_desktop_motion_policy(cx, mode));
            platform.run_until_parked();
            app.update(App::refresh_windows);
            window.request_frame();
            (platform, app, handle, window)
        };
        let capture = |app: &ui::ApplicationHandle,
                       handle: &ui::WindowHandle<crate::DesktopShellView>|
         -> Vec<u8> {
            let img = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.render_to_image().expect("render png")
                    })
                    .expect("window")
            });
            let mut bytes = Vec::new();
            img.write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("png");
            bytes
        };

        // 1. QuickSearch enter + exit with frozen query under LIVE, matching INSTANT when settled.
        let (inst_plat, inst_app, inst_handle, inst_win) = open_shell(MotionPolicy::INSTANT);
        let (live_plat, live_app, live_handle, live_win) = open_shell(MotionPolicy::LIVE);
        let (red_plat, red_app, red_handle, red_win) = open_shell(MotionPolicy::REDUCED);

        for (plat, app, handle, win) in [
            (&inst_plat, &inst_app, &inst_handle, &inst_win),
            (&live_plat, &live_app, &live_handle, &live_win),
            (&red_plat, &red_app, &red_handle, &red_win),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.open_search(window, cx);
                        shell.state.quick_search.set_query("arch");
                    })
                    .expect("open search");
            });
            plat.run_until_parked();
            app.update(App::refresh_windows);
            win.request_frame();
        }

        let inst_qs_open = capture(&inst_app, &inst_handle);
        let red_qs_open = capture(&red_app, &red_handle);
        assert_eq!(red_qs_open, inst_qs_open, "REDUCED must settle on frame 0");
        let live_qs_frame0 = capture(&live_app, &live_handle);
        assert_ne!(live_qs_frame0, inst_qs_open, "LIVE frame 0 must animate");

        live_plat.advance_clock(Duration::from_millis(120));
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        let live_qs_settled = capture(&live_app, &live_handle);
        assert_eq!(
            live_qs_settled, inst_qs_open,
            "LIVE settled QuickSearch must match INSTANT PNG byte-for-byte"
        );

        // Close QuickSearch under LIVE and INSTANT: mid-exit keeps frozen query, settled matches INSTANT.
        for (plat, app, handle, win) in [
            (&inst_plat, &inst_app, &inst_handle, &inst_win),
            (&live_plat, &live_app, &live_handle, &live_win),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| shell.dismiss_modal(window, cx))
                    .expect("dismiss search");
            });
            plat.run_until_parked();
            app.update(App::refresh_windows);
            win.request_frame();
        }
        let inst_qs_closed = capture(&inst_app, &inst_handle);
        live_plat.advance_clock(Duration::from_millis(60));
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        let mid_exit_text = live_app.update(|cx| {
            live_handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements["desktop.qs.input"]
                        .text
                        .clone()
                })
                .expect("qs input snapshot")
        });
        assert_eq!(
            mid_exit_text.as_deref(),
            Some("arch"),
            "exiting QuickSearch keeps frozen query"
        );
        assert_ne!(capture(&live_app, &live_handle), inst_qs_closed);

        live_plat.advance_clock(Duration::from_millis(60));
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        assert_eq!(
            capture(&live_app, &live_handle),
            inst_qs_closed,
            "LIVE settled exit must match INSTANT closed PNG byte-for-byte"
        );

        // 2. Peek modal + Doc Info modal under LIVE vs INSTANT.
        for (plat, app, handle, win) in [
            (&inst_plat, &inst_app, &inst_handle, &inst_win),
            (&live_plat, &live_app, &live_handle, &live_win),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.state.open_peek_view("doc-sync");
                        shell.open_peek_info(window, cx);
                    })
                    .expect("open peek + info");
            });
            plat.run_until_parked();
            app.update(App::refresh_windows);
            win.request_frame();
        }
        let inst_peek = capture(&inst_app, &inst_handle);
        assert_ne!(capture(&live_app, &live_handle), inst_peek);
        live_plat.advance_clock(Duration::from_millis(150));
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        assert_eq!(
            capture(&live_app, &live_handle),
            inst_peek,
            "LIVE settled Peek + Info modal must match INSTANT PNG byte-for-byte"
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn quick_search_sidebar_open_updates_frame_zero_and_freezes_on_exit() {
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, QuickCommandId, QuickSearchItem, editor_host::tests::open_test_shell,
        };

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        app.update(|cx| set_desktop_motion_policy(cx, MotionPolicy::LIVE));
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();

        // 1. Toggle sidebar closed while QuickSearch is closed, then open QuickSearch and assert
        //    frame 0 immediately filters/labels "Expand left sidebar".
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.state.sidebar.open = false;
                    shell.open_search(window, cx);
                    shell.state.quick_search.set_query("Expand left sidebar");
                })
                .expect("open search after sidebar close");
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();

        let (frame0_cmd_id, frame0_label) = app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    let state = shell.state();
                    let items = state
                        .quick_search
                        .items_with_split(&state.store, &state.split);
                    let cmd_idx = items
                        .iter()
                        .position(|item| {
                            *item == QuickSearchItem::Command(QuickCommandId::ToggleSidebar)
                        })
                        .expect("Expand left sidebar must match on frame 0");
                    let id = format!("desktop.qs.cmd.{cmd_idx}");
                    let label = window.frame_snapshot().elements[&id].text.clone();
                    (id, label)
                })
                .expect("frame 0 snapshot")
        });
        assert_eq!(frame0_label.as_deref(), Some("Expand left sidebar"));

        // Settle enter animation, then execute ToggleSidebar via QuickSearch.
        platform.advance_clock(Duration::from_millis(120));
        app.update(App::refresh_windows);
        window.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.submit_search_item(
                        QuickSearchItem::Command(QuickCommandId::ToggleSidebar),
                        ui::Modifiers::default(),
                        window,
                        cx,
                    );
                    assert!(shell.state.sidebar.open, "ToggleSidebar opened sidebar");
                    assert!(!shell.state.quick_search.open, "QuickSearch closed");
                })
                .expect("submit ToggleSidebar");
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();

        // 2. Mid-exit (60ms of 120ms): the frozen command label must stay "Expand left sidebar"
        //    rather than flipping to "Collapse left sidebar".
        platform.advance_clock(Duration::from_millis(60));
        app.update(App::refresh_windows);
        window.request_frame();
        let mid_exit_label = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get(&frame0_cmd_id)
                        .and_then(|el| el.text.clone())
                })
                .expect("mid-exit cmd snapshot")
        });
        assert_eq!(
            mid_exit_label.as_deref(),
            Some("Expand left sidebar"),
            "exiting QuickSearch must keep frozen ToggleSidebar label"
        );

        platform.advance_clock(Duration::from_millis(60));
        app.update(App::refresh_windows);
        window.request_frame();
        let settled_exists = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.qs.modal")
                })
                .expect("settled closed")
        });
        assert!(!settled_exists);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn exiting_modals_drop_tab_stops_block_ghost_clicks_and_layer_under_new_modals() {
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState, QuickSearchItem, editor_host::tests::open_test_shell,
            quick_search::ShellCommand,
        };

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        app.update(|cx| set_desktop_motion_policy(cx, MotionPolicy::LIVE));
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();

        // 1. PeekDocInfoModal exit: body stays mounted & visible with rendered glyphs through exit,
        //    while pressing Tab at close frame 0 and 75 ms mid-exit never focuses dialog, close,
        //    or any Properties control.
        let assert_created_at_rendered = |app: &ui::ApplicationHandle,
                                          handle: &ui::WindowHandle<crate::DesktopShellView>,
                                          stage: &str| {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let snap = window.frame_snapshot();
                        let dialog = snap
                            .elements
                            .get("desktop.header.dialog")
                            .unwrap_or_else(|| panic!("{stage}: missing desktop.header.dialog"))
                            .bounds;
                        let created = snap
                            .elements
                            .get("desktop.header.info.builtin.createdAt")
                            .unwrap_or_else(|| {
                                panic!("{stage}: missing desktop.header.info.builtin.createdAt")
                            });
                        let b = created.bounds;
                        assert!(
                            b.width > 0.0 && b.height > 0.0,
                            "{stage}: createdAt row must be visible, got {b:?}"
                        );
                        assert!(
                            created.content_mask.contains_point(b.x + 1.0, b.y + 1.0)
                                && created
                                    .content_mask
                                    .contains_point(b.right() - 1.0, b.bottom() - 1.0),
                            "{stage}: createdAt row {b:?} must not be clipped by {:?}",
                            created.content_mask
                        );
                        let value = snap
                            .elements
                            .get("desktop.header.info.value.createdAt")
                            .unwrap_or_else(|| {
                                panic!("{stage}: missing desktop.header.info.value.createdAt")
                            });
                        let vb = value.bounds;
                        assert!(
                            vb.width > 0.0 && vb.height > 0.0,
                            "{stage}: createdAt value must be visible, got {vb:?}"
                        );
                        assert!(
                            value.text.as_deref().is_some_and(|t| !t.trim().is_empty()),
                            "{stage}: createdAt value text must be populated, got {:?}",
                            value.text
                        );
                        // Rounded-overflow modal cards compile into a fast_rounded_clip layer
                        // represented by a PolychromeSprite in the root scene, so verify both
                        // the composite layer sprite and the rendered GPU glyph ink pixels.
                        let has_rounded_layer =
                            window.rendered_scene().polychrome_sprites.iter().any(|s| {
                                (s.bounds.origin.x.as_f32() - dialog.x).abs() < 2.0
                                    && (s.bounds.origin.y.as_f32() - dialog.y).abs() < 2.0
                                    && (s.bounds.size.width.as_f32() - dialog.width).abs() < 2.0
                                    && (s.bounds.size.height.as_f32() - dialog.height).abs() < 2.0
                            });
                        assert!(
                            has_rounded_layer,
                            "{stage}: dialog must emit fast_rounded_clip composite layer"
                        );
                        let image = window.render_to_image().expect("render createdAt frame");
                        let luma_span = |rect: ui::SnapshotRect| {
                            let (x0, y0, x1, y1) = (
                                (rect.x.floor().max(0.0) as u32).min(image.width()),
                                (rect.y.floor().max(0.0) as u32).min(image.height()),
                                (rect.right().ceil().max(0.0) as u32).min(image.width()),
                                (rect.bottom().ceil().max(0.0) as u32).min(image.height()),
                            );
                            let mut min_luma = u8::MAX;
                            let mut max_luma = 0_u8;
                            for y in y0..y1 {
                                for x in x0..x1 {
                                    let p = image.get_pixel(x, y);
                                    let luma = p.0[0].max(p.0[1]).max(p.0[2]);
                                    min_luma = min_luma.min(luma);
                                    max_luma = max_luma.max(luma);
                                }
                            }
                            (min_luma, max_luma, max_luma.saturating_sub(min_luma))
                        };
                        let (row_min, row_max, row_span) = luma_span(b);
                        assert!(
                            row_span > 12,
                            "{stage}: createdAt row must paint non-uniform glyph ink pixels ({row_min}..={row_max})"
                        );
                        let (val_min, val_max, val_span) = luma_span(vb);
                        assert!(
                            val_span > 12,
                            "{stage}: createdAt value must paint non-uniform glyph ink pixels ({val_min}..={val_max})"
                        );
                    })
                    .expect("assert createdAt rendered");
            });
        };

        let tab_stroke = ui::Keystroke::parse("tab").expect("tab keystroke");
        let assert_tab_skips_exiting_info = |stage: &str| {
            for step in 0..20 {
                window.dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                    keystroke: tab_stroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }));
                app.update(|cx| {
                    handle
                        .update(cx, |shell, window, cx| {
                            window.focus_next(cx);
                            assert!(
                                !shell.peek_focus.info_focus.contains_focused(window, cx),
                                "{stage} step {step}: Tab must not focus exiting PeekDocInfoModal"
                            );
                            let snap = window.frame_snapshot();
                            if let Some(dialog) = snap.elements.get("desktop.header.dialog") {
                                assert!(
                                    !dialog.focused,
                                    "{stage} step {step}: exiting dialog must not be focused"
                                );
                            }
                            if let Some(close) = snap.elements.get("desktop.header.dialog.close") {
                                assert!(
                                    !close.focused,
                                    "{stage} step {step}: exiting close button must not be focused"
                                );
                            }
                            for (id, node) in &snap.elements {
                                if id.starts_with("desktop.header.info.") {
                                    assert!(
                                        !node.focused,
                                        "{stage} step {step}: exiting Properties control `{id}` must not be focused"
                                    );
                                }
                            }
                        })
                        .expect("check focus during exit");
                });
                platform.run_until_parked();
            }
        };

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.state.open_peek_view("doc-sync");
                    shell.open_peek_info(window, cx);
                })
                .expect("open peek + info");
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();
        platform.advance_clock(Duration::from_millis(150));
        app.update(App::refresh_windows);
        window.request_frame();
        assert_created_at_rendered(&app, &handle, "open steady");

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.close_peek_info(window, cx);
                })
                .expect("close peek info");
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();
        assert_created_at_rendered(&app, &handle, "close frame 0");
        assert_tab_skips_exiting_info("close frame 0");

        platform.advance_clock(Duration::from_millis(75));
        app.update(App::refresh_windows);
        window.request_frame();
        assert_created_at_rendered(&app, &handle, "75ms mid-exit");
        assert_tab_skips_exiting_info("75ms mid-exit");

        // Settle PeekDocInfoModal exit and close Peek.
        platform.advance_clock(Duration::from_millis(75));
        app.update(App::refresh_windows);
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state.peek_view.close();
                    cx.notify();
                })
                .expect("close peek");
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();

        // 2. QuickSearch exit ghost-input: clicking row or input mid-exit does not activate or reopen.
        let initial_doc = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let doc = shell
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .map(str::to_owned);
                    shell.open_search(window, cx);
                    shell.state.quick_search.set_query("arch");
                    doc
                })
                .expect("open search")
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();
        platform.advance_clock(Duration::from_millis(120));
        app.update(App::refresh_windows);
        window.request_frame();

        let (input_center, cmd_center) = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    let input_b = els["desktop.qs.input"].bounds;
                    let row_b = els
                        .iter()
                        .find(|(k, _)| {
                            k.starts_with("desktop.qs.doc.") || k.starts_with("desktop.qs.cmd.")
                        })
                        .expect("qs result row")
                        .1
                        .bounds;
                    (
                        point(
                            px(input_b.x + input_b.width * 0.5),
                            px(input_b.y + input_b.height * 0.5),
                        ),
                        point(
                            px(row_b.x + row_b.width * 0.5),
                            px(row_b.y + row_b.height * 0.5),
                        ),
                    )
                })
                .expect("qs hit bounds")
        });

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| shell.dismiss_modal(window, cx))
                .expect("dismiss search");
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();
        platform.advance_clock(Duration::from_millis(60));
        app.update(App::refresh_windows);
        window.request_frame();

        window.simulate_click(cmd_center);
        window.simulate_click(input_center);
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(
                        !shell.state.quick_search.open,
                        "ghost click mid-exit must not reopen QuickSearch"
                    );
                    assert_eq!(
                        shell
                            .state
                            .split
                            .active()
                            .active_route()
                            .doc_id()
                            .map(str::to_owned),
                        initial_doc,
                        "ghost click mid-exit must not navigate"
                    );
                })
                .expect("verify no ghost action");
        });
        platform.advance_clock(Duration::from_millis(60));
        app.update(App::refresh_windows);
        window.request_frame();

        // 3. Opening Settings from QuickSearch under LIVE paints Settings above the exiting QuickSearch.
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| shell.open_search(window, cx))
                .expect("reopen search");
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();
        platform.advance_clock(Duration::from_millis(120));
        app.update(App::refresh_windows);
        window.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    shell.submit_search_item(
                        QuickSearchItem::ShellCommand(ShellCommand::Settings),
                        ui::Modifiers::default(),
                        window,
                        cx,
                    );
                })
                .expect("open settings from quick search");
        });
        platform.run_until_parked();
        app.update(App::refresh_windows);
        window.request_frame();
        platform.advance_clock(Duration::from_millis(60));
        app.update(App::refresh_windows);
        window.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    let qs_bounds = els["desktop.qs.modal"].bounds;
                    let settings_bounds = els["desktop.settings.modal"].bounds;
                    let scene = window.rendered_scene();
                    let approx = |q: ui::Bounds<ui::ScaledPixels>, b: ui::SnapshotRect| {
                        (q.origin.x.as_f32() - b.x).abs() < 40.0
                            && (q.origin.y.as_f32() - b.y).abs() < 40.0
                            && (q.size.width.as_f32() - b.width).abs() < 60.0
                            && (q.size.height.as_f32() - b.height).abs() < 60.0
                    };
                    let qs_max_order = scene
                        .quads
                        .iter()
                        .filter(|q| approx(q.bounds, qs_bounds))
                        .map(|q| q.order)
                        .max()
                        .expect("qs modal quad");
                    let settings_min_order = scene
                        .quads
                        .iter()
                        .filter(|q| approx(q.bounds, settings_bounds))
                        .map(|q| q.order)
                        .min()
                        .expect("settings modal quad");
                    assert!(
                        settings_min_order > qs_max_order,
                        "new Settings modal ({settings_min_order}) must paint above exiting QuickSearch ({qs_max_order})"
                    );
                })
                .expect("assert z-order");
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn float_confirm_and_center_dialog_animate_under_live_and_settle_zero_idle_raf() {
        use ui::{InteractiveElement as _, ParentElement as _, Styled as _};
        use ui_tokens::ThemeMode;

        use crate::{
            DesktopAppState,
            confirm_modal::{
                ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmModal, OverlayScroll, float_confirm,
            },
            editor_host::tests::open_test_shell,
            palette_for,
        };

        let capture = |app: &ui::ApplicationHandle,
                       handle: &ui::WindowHandle<crate::DesktopShellView>|
         -> Vec<u8> {
            let img = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.render_to_image().expect("render png")
                    })
                    .expect("window")
            });
            let mut bytes = Vec::new();
            img.write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("png");
            bytes
        };

        // 1. Table-driven modal_enter_layer probe covering float_confirm and center_dialog settle + 0 idle rAF.
        #[derive(Clone, Copy)]
        enum ModalKind {
            FloatConfirm,
            CenterDialog,
        }

        struct ConfirmProbe {
            kind: ModalKind,
            open: Rc<Cell<bool>>,
            renders: Rc<Cell<u32>>,
            focus: Option<ConfirmFocus>,
            scroll: OverlayScroll,
        }

        impl Render for ConfirmProbe {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut Context<Self>,
            ) -> impl ui::IntoElement {
                self.renders.set(self.renders.get() + 1);
                let palette = palette_for(ThemeMode::Light);
                let vp = window.viewport_size();
                if !self.open.get() {
                    return div().size_full().into_any_element();
                }
                let overlay = match self.kind {
                    ModalKind::FloatConfirm => {
                        let focus = self.focus.get_or_insert_with(|| ConfirmFocus::new(cx));
                        let noop: ConfirmAction = Rc::new(|_, _| {});
                        let card = ConfirmModal {
                            ids: ConfirmIds {
                                dialog: "probe-confirm-dialog",
                                close: "probe-confirm-close",
                                cancel: "probe-confirm-cancel",
                                confirm: "probe-confirm-ok",
                                close_icon: ui::snap_id!("desktop.header.dialog.close"),
                                title: ui::snap_id!("desktop.header.dialog.title"),
                                body: ui::snap_id!("desktop.header.dialog.body"),
                                description: ui::snap_id!("desktop.header.dialog.description"),
                            },
                            title: "Confirm action".into(),
                            description: "Proceed with modal transition check.".into(),
                            confirm_label: "Confirm".into(),
                            language: "en",
                            writable: true,
                            focus,
                            scroll: &self.scroll,
                            entity: cx.entity_id(),
                            viewport: (f32::from(vp.width), f32::from(vp.height)),
                            theme: ThemeMode::Light,
                            palette,
                            dismiss: Rc::clone(&noop),
                            confirm: noop,
                        }
                        .render(Some(window));
                        let dismiss: ConfirmAction = Rc::new(|_, _| {});
                        float_confirm(
                            div().id("probe-confirm-layer"),
                            "probe-confirm-backdrop",
                            card,
                            (palette, vp),
                            (&dismiss, false),
                        )
                    }
                    ModalKind::CenterDialog => modal_enter_layer(
                        "probe-center-dialog",
                        ui_kit::motion::MODAL_FADE_SCALE,
                        move |mask_style, card_style, _, _| {
                            let mask = div()
                                .id("probe-center-backdrop")
                                .absolute()
                                .inset_0()
                                .bg(palette.scrim)
                                .into_any_element();
                            let card = div()
                                .w(px(320.0))
                                .h(px(180.0))
                                .rounded(px(12.0))
                                .bg(palette.bg_elevated)
                                .into_any_element();
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(mask_style.wrap(mask, OverlayTransform::MASK_FADE))
                                .child(card_style.wrap(card, OverlayTransform::MODAL_FADE_SCALE))
                                .into_any_element()
                        },
                    ),
                };
                div().size_full().child(overlay).into_any_element()
            }
        }

        for kind in [ModalKind::FloatConfirm, ModalKind::CenterDialog] {
            let open_probe = |mode: MotionPolicy| {
                let plat = HeadlessPlatform::new(640, 480, 1.0);
                let app = Application::with_platform(plat.clone()).run_embedded(|_| {});
                let open = Rc::new(Cell::new(false));
                let renders = Rc::new(Cell::new(0));
                let handle = app.update(|cx| {
                    crate::register_desktop_fonts(cx).expect("desktop fonts");
                    set_desktop_motion_policy(cx, mode);
                    cx.open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|_| ConfirmProbe {
                            kind,
                            open: open.clone(),
                            renders: renders.clone(),
                            focus: None,
                            scroll: OverlayScroll::default(),
                        })
                    })
                    .expect("open probe")
                });
                let win = plat.windows().pop().expect("window");
                app.update(App::refresh_windows);
                win.request_frame();
                (plat, app, handle, win, open, renders)
            };
            let render_png =
                |app: &ui::ApplicationHandle, handle: &ui::WindowHandle<ConfirmProbe>| -> Vec<u8> {
                    let img = app.update(|cx| {
                        handle
                            .update(cx, |_, window, _| window.render_to_image().expect("png"))
                            .expect("window")
                    });
                    let mut bytes = Vec::new();
                    img.write_to(
                        &mut std::io::Cursor::new(&mut bytes),
                        image::ImageFormat::Png,
                    )
                    .expect("encode png");
                    bytes
                };

            let (inst_plat, inst_app, inst_handle, inst_win, inst_open, _) =
                open_probe(MotionPolicy::INSTANT);
            let (live_plat, live_app, live_handle, live_win, live_open, live_renders) =
                open_probe(MotionPolicy::LIVE);

            inst_open.set(true);
            inst_app.update(App::refresh_windows);
            inst_win.request_frame();
            inst_plat.run_until_parked();
            let inst_png = render_png(&inst_app, &inst_handle);

            live_open.set(true);
            live_app.update(App::refresh_windows);
            live_win.request_frame();
            assert_ne!(render_png(&live_app, &live_handle), inst_png);

            live_plat.advance_clock(Duration::from_millis(150));
            live_app.update(App::refresh_windows);
            live_win.request_frame();
            assert_eq!(render_png(&live_app, &live_handle), inst_png);

            let settled_renders = live_renders.get();
            live_plat.advance_clock(Duration::from_millis(16));
            live_win.request_frame();
            assert_eq!(
                live_renders.get(),
                settled_renders,
                "settled modal must schedule 0 idle rAFs"
            );
        }

        // 2. Shell integration: real center_dialog (TrashConfirm) animates under LIVE and settles
        //    byte-for-byte identical to INSTANT.
        let open_shell = |mode: MotionPolicy| {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            let (plat, app, handle, win) = open_test_shell(state, 1280, 800);
            app.update(|cx| set_desktop_motion_policy(cx, mode));
            plat.run_until_parked();
            app.update(App::refresh_windows);
            win.request_frame();
            (plat, app, handle, win)
        };
        let (inst_plat, inst_app, inst_handle, inst_win) = open_shell(MotionPolicy::INSTANT);
        let (live_plat, live_app, live_handle, live_win) = open_shell(MotionPolicy::LIVE);
        for (plat, app, handle, win) in [
            (&inst_plat, &inst_app, &inst_handle, &inst_win),
            (&live_plat, &live_app, &live_handle, &live_win),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        shell.show_sidebar_doc_dialog("doc-sync", true, window, cx);
                    })
                    .expect("open center_dialog");
            });
            plat.run_until_parked();
            app.update(App::refresh_windows);
            win.request_frame();
            plat.run_until_parked();
            app.update(App::refresh_windows);
            win.request_frame();
        }
        let inst_center = capture(&inst_app, &inst_handle);
        assert_ne!(capture(&live_app, &live_handle), inst_center);
        live_plat.advance_clock(Duration::from_millis(150));
        live_plat.run_until_parked();
        live_app.update(App::refresh_windows);
        live_win.request_frame();
        assert_eq!(
            capture(&live_app, &live_handle),
            inst_center,
            "LIVE settled center_dialog must match INSTANT PNG byte-for-byte"
        );
    }
}

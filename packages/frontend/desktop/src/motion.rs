//! Motion policy and frame scheduling for the desktop shell.

use ui::{App, ElementId, Global, Window, scheduler::Instant};
use ui_kit::{MotionPolicy, MotionPreset, ScalarTransition};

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
}

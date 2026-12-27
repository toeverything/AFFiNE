//! The sync status slot in the workspace switcher.

use std::time::Duration;

use affine_client::{WorkspaceSyncProgress, remote::ServerDeployment};
use affine_i18n::{self as text, Key};
use affine_store::AccountScope;
use ui::{
    App, Context, FontWeight, InteractiveElement, IntoElement, MotionCurve, ParentElement,
    RenderOnce, Styled, Task, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::{MotionPreset, ProgressRing, ProgressRingMode, ProgressRingState, ScalarTransition};
use ui_tokens::{ThemeMode, icons};

use crate::{
    DesktopFlexExt, DesktopPalette, cloud::DesktopCloudState, motion, motion::MotionPolicy,
    theme_color, theme_tokens_for,
};

const HEIGHT: f32 = 22.0;
const LEAVE_DELAY_MS: f64 = 200.0;
const COOLDOWN_MS: f64 = 5_000.0;
const SLIDE: MotionPreset = MotionPreset {
    duration_ms: 500.0,
    curve: MotionCurve::CubicBezier {
        x1: 0.45,
        y1: 0.21,
        x2: 0.0,
        y2: 1.0,
    },
};

pub(super) struct WorkspaceCardSync {
    state: WorkspaceSyncProgress,
    target: String,
    self_hosted: bool,
    slide_key: Option<u64>,
    locale: Locale,
    theme: ThemeMode,
}

impl WorkspaceCardSync {
    pub(super) fn for_replica(
        cloud: &DesktopCloudState,
        scope: &AccountScope,
        id: &str,
        slide_key: Option<u64>,
        (locale, theme): (Locale, ThemeMode),
    ) -> Option<Self> {
        let state = cloud.workspace_sync_progress(scope, id)?;
        let server = cloud
            .servers
            .iter()
            .find(|entry| entry.base_url.trim_end_matches('/') == scope.origin.as_str());
        let self_hosted = server.is_some_and(|entry| {
            entry
                .cached_capabilities()
                .map_or(entry.is_self_hosted, |capabilities| {
                    capabilities.deployment == ServerDeployment::Selfhosted
                })
        });
        let target = if self_hosted {
            const SELF_HOSTED: &str = "AFFiNE Self-hosted";
            server
                .and_then(|entry| entry.config.as_ref()?.get("name")?.as_str())
                .filter(|name| !name.is_empty() && *name != SELF_HOSTED)
                .map_or_else(
                    || SELF_HOSTED.to_owned(),
                    |name| format!("{SELF_HOSTED} ({name})"),
                )
        } else {
            "AFFiNE Cloud".to_owned()
        };
        Some(Self {
            state,
            target,
            self_hosted,
            slide_key,
            locale,
            theme,
        })
    }

    fn tooltip(&self) -> String {
        use WorkspaceSyncProgress::*;
        let locale = self.locale;
        match self.state {
            Offline => Key::DesktopWorkspaceSyncDisconnected.t(locale).to_owned(),
            Reconnecting => Key::DesktopWorkspaceSyncReconnecting.t(locale).to_owned(),
            AuthRequired => Key::CollabSurfacesSessionExpiredNotice.t(locale).to_owned(),
            PermissionRevoked => Key::DesktopWorkspaceSyncAccessRevoked.t(locale).to_owned(),
            RootFailed => Key::DesktopWorkspaceSyncRootFailed.t(locale).to_owned(),
            Failed => Key::DesktopWorkspaceSyncUploadFailed.t(locale).to_owned(),
            Synced => text::desktop_workspace_sync_synced_with(locale, &self.target),
            Connecting | Syncing { .. } => match self.state.percent() {
                Some(percent) => {
                    text::desktop_workspace_sync_syncing_percent(locale, &self.target, &percent)
                }
                None => text::desktop_workspace_sync_syncing_with(locale, &self.target),
            },
        }
    }

    fn visual(&self, palette: DesktopPalette) -> (&'static str, ui::AnyElement) {
        use WorkspaceSyncProgress::*;
        let locale = self.locale;
        let (label, icon) = match self.state {
            Offline => (Key::DesktopWorkspaceSyncOffline, icons::WARNING),
            AuthRequired => (Key::DesktopWorkspaceSyncSignIn, icons::WARNING),
            PermissionRevoked => (Key::DesktopWorkspaceSyncAccessRevoked, icons::WARNING),
            RootFailed | Failed => (Key::DesktopWorkspaceSyncUploadPaused, icons::WARNING),
            Synced if self.self_hosted => (Key::DesktopWorkspaceSyncSelfHosted, icons::SELFHOST),
            Synced => (Key::DesktopWorkspaceSyncCloud, icons::CLOUD_WORKSPACE),
            Connecting | Reconnecting | Syncing { .. } => {
                let value = match self.state {
                    Syncing { settled, total } if settled < total => settled as f32 / total as f32,
                    _ => 0.0,
                };
                let mut ring = ProgressRingState::default();
                // The JavaScript ring is still and uses a fifth of the circle at its minimum.
                ring.set_mode(
                    ProgressRingMode::Determinate(value.max(0.2)),
                    0.0,
                    MotionPolicy::INSTANT,
                );
                let tokens = theme_tokens_for(self.theme);
                let ring = ProgressRing::new(
                    ring.arc(0.0, MotionPolicy::INSTANT),
                    theme_color(tokens, "--affine-black-10", tokens.border),
                    theme_color(tokens, "--affine-v2-loading-foreground", tokens.primary),
                )
                .size(px(40.0 / 3.0))
                .stroke_width(px(8.0 / 3.0));
                return (
                    Key::DesktopWorkspaceSyncSyncing.t(locale),
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(16.0))
                        .flex_none()
                        .child(ring)
                        .into_any_element(),
                );
            }
        };
        (
            label.t(locale),
            svg()
                .data(icon.svg.as_bytes())
                .size(px(16.0))
                .flex_none()
                .text_color(palette.icon_secondary)
                .into_any_element(),
        )
    }
}

#[derive(Default)]
struct SyncSlide {
    value: ScalarTransition,
    showing_status: bool,
    close_at: Option<f64>,
    resume_at: f64,
    timer: Option<(f64, Task<()>)>,
}

impl SyncSlide {
    fn update(
        &mut self,
        status: WorkspaceSyncProgress,
        now: f64,
        policy: MotionPolicy,
    ) -> Option<f64> {
        use WorkspaceSyncProgress::{Connecting, Synced, Syncing};
        let show = status != Synced;
        if !policy.animates() {
            self.value.snap_to(if show { 1.0 } else { 0.0 });
            self.showing_status = show;
            self.close_at = None;
            self.resume_at = 0.0;
            return None;
        }
        if show {
            self.close_at = None;
            if now < self.resume_at && matches!(status, Connecting | Syncing { .. }) {
                return Some(self.resume_at);
            }
            self.showing_status = true;
            self.value.animate_to(1.0, now, SLIDE, policy);
        } else if self.showing_status {
            let close_at = *self.close_at.get_or_insert(now + LEAVE_DELAY_MS);
            if now < close_at {
                return Some(close_at);
            }
            self.close_at = None;
            self.showing_status = false;
            self.resume_at = close_at + COOLDOWN_MS;
            self.value.animate_to(0.0, close_at, SLIDE, policy);
        }
        None
    }

    fn set_wake(&mut self, at: Option<f64>, now: f64, cx: &Context<Self>) {
        if self
            .timer
            .as_ref()
            .is_some_and(|(scheduled, task)| Some(*scheduled) == at && !task.is_ready())
        {
            return;
        }
        self.timer = at.map(|at| {
            let delay = Duration::from_secs_f64((at - now) / 1_000.0);
            let timer = cx.background_executor().timer(delay);
            let wake = cx.spawn(async move |slide, cx| {
                timer.await;
                let _ = slide.update(cx, |_, cx| cx.notify());
            });
            (at, wake)
        });
    }
}

pub(super) struct WorkspaceCardTitle {
    pub(super) name: String,
    pub(super) sync: Option<WorkspaceCardSync>,
    pub(super) palette: DesktopPalette,
}

impl RenderOnce for WorkspaceCardTitle {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let palette = self.palette;
        let title = div()
            .h(px(HEIGHT))
            .line_height(px(HEIGHT))
            .truncate()
            .text_size(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .child(self.name);
        let slot_key = self
            .sync
            .as_ref()
            .and_then(|sync| sync.slide_key)
            .unwrap_or_default();
        let mut slot = div()
            .id(("workspace-sync-tooltip", slot_key))
            .relative()
            .h(px(HEIGHT))
            .flex_1()
            .min_w_0();
        let Some(sync) = self.sync else {
            return slot.child(title);
        };
        let message = sync.tooltip();
        let tooltip_state = window.use_state(app, |_, _| (message.clone(), sync.theme));
        if tooltip_state.read(app).0 != message || tooltip_state.read(app).1 != sync.theme {
            tooltip_state.update(app, |state, cx| {
                *state = (message, sync.theme);
                cx.notify();
            });
        }
        slot.interactivity()
            .tooltip(ui_kit::static_tooltip(move |_, app| {
                let (message, theme) = tooltip_state.read(app);
                let tokens = theme_tokens_for(*theme);
                let mut tooltip = div()
                    .snapshot(ui::snap_id!("desktop.sidebar.workspace_sync_tooltip"), None)
                    .snapshot_text(message.clone())
                    .px(px(8.0))
                    .min_h(px(20.0))
                    .line_height(px(20.0))
                    .rounded(px(4.0))
                    .bg(theme_color(
                        tokens,
                        "--affine-v2-tooltips-background",
                        tokens.background_primary,
                    ))
                    .text_color(theme_color(
                        tokens,
                        "--affine-v2-tooltips-foreground",
                        tokens.text_primary,
                    ))
                    .text_size(px(12.0))
                    .child(message.clone());
                tooltip.style().max_size.width = Some(px(280.0).into());
                tooltip
            }));
        let Some(key) = sync.slide_key else {
            return slot.child(title);
        };
        let policy = motion::policy(app);
        let now = motion::now_ms(app);
        let slide = window.use_keyed_state(("workspace-sync-slot", key), app, |_, _| {
            SyncSlide::default()
        });
        let (amount, active) = slide.update(app, |slide, cx| {
            let wake = slide.update(sync.state, now, policy);
            slide.set_wake(wake, now, cx);
            (slide.value.sample(now), slide.value.is_active(now))
        });
        motion::drive_frame_if_active(active, window);
        if amount == 0.0 && !active {
            return slot.child(title);
        }

        let (label, icon) = sync.visual(palette);
        let row = div()
            .id("workspace-sync-status")
            .snapshot(ui::snap_id!("desktop.sidebar.workspace_sync_status"), None)
            .snapshot_text(label)
            .h(px(HEIGHT))
            .line_height(px(HEIGHT))
            .flex()
            .gap(px(2.0))
            .items_center()
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child(icon)
            .child(div().min_w_0().truncate().child(label));
        slot.overflow_hidden()
            .children((amount < 1.0).then(|| {
                title
                    .absolute()
                    .w_full()
                    .top(px(-HEIGHT * amount))
                    .opacity(1.0 - amount)
            }))
            .child(
                row.absolute()
                    .w_full()
                    .top(px(HEIGHT * (1.0 - amount)))
                    .opacity(amount),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkspaceSyncProgress::{Offline, Synced, Syncing};
    use affine_client::{auth::AccountAccess, host::PlatformKind, server::ServerRegistry};

    const SYNCING: WorkspaceSyncProgress = Syncing {
        settled: 6,
        total: 8,
    };

    #[test]
    fn workspace_sync_tooltip_names_the_self_hosted_server_and_floors_progress() {
        let origin = "https://notes.example.com";
        let scope = AccountScope {
            origin: origin.parse().unwrap(),
            user_id: "reader".into(),
        };
        let mut registry = ServerRegistry::new(PlatformKind::Desktop, "https://app.affine.pro");
        registry
            .add_self_hosted_server("notes", origin, None)
            .unwrap();
        registry
            .update_server_config("notes", serde_json::json!({"name": "Example Notes"}))
            .unwrap();
        let mut cloud = DesktopCloudState::default();
        cloud.servers = registry.list().to_vec();
        cloud
            .access
            .insert(scope.clone(), AccountAccess::ReauthRequired);
        let mut card = WorkspaceCardSync::for_replica(
            &cloud,
            &scope,
            "example-workspace",
            None,
            (Locale::En, ThemeMode::Light),
        )
        .unwrap();
        card.state = Syncing {
            settled: 2,
            total: 3,
        };
        assert_eq!(
            card.tooltip(),
            "Syncing with AFFiNE Self-hosted (Example Notes) (66%)"
        );
        card.state = Syncing {
            settled: 3,
            total: 3,
        };
        assert_eq!(
            card.tooltip(),
            "Syncing with AFFiNE Self-hosted (Example Notes)"
        );
    }

    #[test]
    fn workspace_sync_slide_holds_cools_down_and_requests_no_idle_frames() {
        let mut slide = SyncSlide::default();
        let live = MotionPolicy::LIVE;
        assert_eq!(slide.update(SYNCING, 0.0, live), None);
        assert_eq!(slide.value.sample(0.0), 0.0);
        assert!(slide.value.is_active(250.0));
        assert_eq!(slide.value.sample(500.0), 1.0);
        assert!(!slide.value.is_active(500.0));

        assert_eq!(slide.update(Synced, 700.0, live), Some(900.0));
        assert_eq!(slide.update(Synced, 899.0, live), Some(900.0));
        assert_eq!(slide.value.sample(899.0), 1.0);
        assert_eq!(slide.update(Synced, 900.0, live), None);
        assert!(slide.value.is_active(1_200.0));
        assert_eq!(slide.value.sample(1_400.0), 0.0);
        assert!(!slide.value.is_active(1_400.0));

        assert_eq!(slide.update(SYNCING, 2_000.0, live), Some(5_900.0));
        assert!(!slide.value.is_active(2_000.0));
        assert_eq!(slide.update(Synced, 2_001.0, live), None);
        assert_eq!(slide.update(SYNCING, 5_900.0, live), None);
        assert!(slide.value.is_active(5_901.0));
    }

    #[test]
    fn workspace_sync_slide_shows_offline_during_cooldown_and_snaps_with_reduced_motion() {
        let mut slide = SyncSlide::default();
        let live = MotionPolicy::LIVE;
        assert_eq!(slide.update(SYNCING, 0.0, live), None);
        assert_eq!(slide.update(Synced, 500.0, live), Some(700.0));
        assert_eq!(slide.update(Synced, 700.0, live), None);
        assert_eq!(slide.update(Offline, 1_200.0, live), None);
        assert!(slide.value.is_active(1_201.0));
        for (status, target) in [(Offline, 1.0), (Synced, 0.0), (SYNCING, 1.0)] {
            assert_eq!(slide.update(status, 1_300.0, MotionPolicy::REDUCED), None);
            assert_eq!(slide.value.sample(1_300.0), target);
            assert!(!slide.value.is_active(1_300.0));
        }
    }

    #[test]
    fn workspace_sync_tooltip_updates_while_hovered_without_moving_pointer() {
        use std::borrow::Cow;

        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, Modifiers, MouseMoveEvent,
            PlatformInput, Render, WindowBounds, WindowOptions, point, size,
        };

        struct TooltipHost {
            state: WorkspaceSyncProgress,
        }

        impl Render for TooltipHost {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(
                    WorkspaceCardTitle {
                        name: "Notes".into(),
                        sync: Some(WorkspaceCardSync {
                            state: self.state,
                            target: "AFFiNE Cloud".into(),
                            self_hosted: false,
                            slide_key: Some(1),
                            locale: Locale::En,
                            theme: ThemeMode::Light,
                        }),
                        palette: crate::palette_for(ThemeMode::Light),
                    }
                    .render(window, cx),
                )
            }
        }

        const TOOLTIP: &str = "desktop.sidebar.workspace_sync_tooltip";
        let platform = HeadlessPlatform::new(320, 120, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app
            .update(|cx| {
                let fonts: Vec<Cow<'static, [u8]>> = ui_tokens::bundled_font_bytes()
                    .iter()
                    .map(|bytes| Cow::Borrowed(*bytes))
                    .collect();
                cx.text_system().add_fonts(fonts).expect("register fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(320.0), px(120.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| TooltipHost {
                            state: Syncing {
                                settled: 1,
                                total: 4,
                            },
                        })
                    },
                )
            })
            .expect("open window");
        let window = platform.windows()[0].clone();
        let draw = || {
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| handle.update(cx, |_, win, _| win.frame_snapshot().clone()))
                .expect("snapshot")
        };

        let _ = draw();
        window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(20.0), px(10.0)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        platform.run_until_parked();
        platform.advance_clock(Duration::from_millis(550));
        assert_eq!(
            draw().elements[TOOLTIP].text.as_deref(),
            Some("Syncing with AFFiNE Cloud (25%)")
        );

        for (next_state, expected) in [
            (
                Syncing {
                    settled: 3,
                    total: 4,
                },
                "Syncing with AFFiNE Cloud (75%)",
            ),
            (
                Synced,
                "Documents from AFFiNE Cloud are synced to this device.",
            ),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |host, _, cx| {
                        host.state = next_state;
                        cx.notify();
                    })
                    .expect("update host");
            });
            assert_eq!(draw().elements[TOOLTIP].text.as_deref(), Some(expected));
        }
    }
}

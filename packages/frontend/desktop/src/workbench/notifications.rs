//! Desktop shell integration for [`ui_kit::notification`].
//!
//! `DesktopShellView` owns [`DesktopNotificationHost`] directly, advances deadlines and close
//! hooks at the start of `render`, schedules a single wakeup timer from `next_wakeup_ms`, and
//! mounts [`DesktopNotificationLayer`] with read-only state access.
//!
//! Note: desktop does not currently expose a browser `visibilitychange` signal, so
//! `set_window_hidden` is intentionally not wired to `Window::is_window_active()`.

use std::{borrow::Cow, collections::HashMap, time::Duration};

use ui::{Context, Direction, IntoElement, KeyDownEvent, SharedString, Task, Window};
use ui_kit::notification::{
    ClosedNotice, DesktopNotificationEvent, DesktopNotificationLayer, DesktopNotificationState,
    Notification, NotificationCheck, NotificationId, NotificationPalette,
};
use ui_tokens::{Rgba, ThemeMode};

use crate::{motion, theme_color, theme_shadow, theme_tokens_for};

use super::DesktopShellView;

/// Host-owned desktop notification state, deduplicated single wakeup task, and callback map.
#[derive(Default)]
pub(crate) struct DesktopNotificationHost {
    pub(crate) state: DesktopNotificationState,
    wakeup: Option<Task<()>>,
    wakeup_deadline_ms: Option<f64>,
    callbacks: HashMap<NotificationId, NotificationCallbacks>,
}

/// Optional host callbacks attached to a queued desktop notification.
#[derive(Default)]
pub(crate) struct NotificationCallbacks {
    pub on_close: Option<
        Box<dyn FnOnce(ClosedNotice, &mut DesktopShellView, &mut Context<DesktopShellView>)>,
    >,
    pub on_action:
        Option<Box<dyn Fn(&'static str, &mut DesktopShellView, &mut Context<DesktopShellView>)>>,
    pub on_check: Option<Box<dyn Fn(bool, &mut DesktopShellView, &mut Context<DesktopShellView>)>>,
}

impl DesktopShellView {
    /// Enqueue a desktop notification card and wake the shell.
    pub fn notify(&mut self, notification: Notification, cx: &mut Context<Self>) -> NotificationId {
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        let id = self.notifications.state.notify(notification, now, policy);
        self.schedule_notification_wakeup(now, policy, cx);
        cx.notify();
        id
    }

    /// Enqueue or update in place a keyed desktop notification card.
    pub fn notify_keyed(
        &mut self,
        key: &'static str,
        notification: Notification,
        cx: &mut Context<Self>,
    ) -> NotificationId {
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        let id = self
            .notifications
            .state
            .notify_keyed(key, notification, now, policy);
        self.schedule_notification_wakeup(now, policy, cx);
        cx.notify();
        id
    }

    /// Convenience helper for a `Normal` success notification card.
    pub fn notify_success(
        &mut self,
        title: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> NotificationId {
        self.notify(Notification::success(title), cx)
    }

    /// Show the localized "Copied link to clipboard" success notification card.
    pub(crate) fn notify_copied_link(&mut self, cx: &mut Context<Self>) -> NotificationId {
        let title = affine_i18n::Key::DocPageHeaderCopiedLinkToast.t(self.state.locale());
        self.notify_success(title, cx)
    }

    /// Show the localized background workspace move completion success notification card.
    pub(crate) fn notify_workspace_move_complete(
        &mut self,
        cx: &mut Context<Self>,
    ) -> NotificationId {
        let title =
            affine_i18n::Key::DocPageHeaderWorkspaceMoveCompleteToast.t(self.state.locale());
        self.notify_success(title, cx)
    }

    /// Show or update the keyed split-view folder warning notification unless suppressed in memory.
    pub(crate) fn show_split_folder_warning(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<NotificationId> {
        if self.hide_split_folder_warning {
            return None;
        }
        let locale = self.state.locale();
        let id = self.notify_keyed(
            "split-folder-warning",
            Notification::info(affine_i18n::Key::DesktopSplitViewFolderWarningTitle.t(locale))
                .message(affine_i18n::Key::DesktopSplitViewFolderWarning.t(locale))
                .check(NotificationCheck::new(
                    affine_i18n::Key::DesktopSplitViewFolderWarningDoNotShowAgain.t(locale),
                    self.hide_split_folder_warning,
                )),
            cx,
        );
        self.set_notification_callbacks(
            id,
            NotificationCallbacks {
                on_check: Some(Box::new(|checked, shell, _cx| {
                    shell.hide_split_folder_warning = checked;
                })),
                ..Default::default()
            },
        );
        Some(id)
    }

    /// Read-only access to the desktop notification stack state (for motion telemetry / harness).
    pub fn notification_state(&self) -> &DesktopNotificationState {
        &self.notifications.state
    }

    /// Attach optional host callbacks to an active notification ID.
    pub(crate) fn set_notification_callbacks(
        &mut self,
        id: NotificationId,
        callbacks: NotificationCallbacks,
    ) {
        self.notifications.callbacks.insert(id, callbacks);
    }

    /// Advance notification state, dispatch close callbacks, drive frames, and schedule wakeup.
    ///
    /// Called at the start of `DesktopShellView::render` while holding `&mut self`, never inside
    /// `DesktopNotificationLayer::render`.
    pub(super) fn step_notifications(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.notifications.state.is_empty()
            && !self.notifications.state.has_pending_closed()
            && self.notifications.wakeup.is_none()
        {
            return;
        }
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        let closed = self.notifications.state.advance(now, policy);
        for notice in closed {
            if let Some(mut hooks) = self.notifications.callbacks.remove(&notice.id)
                && let Some(on_close) = hooks.on_close.take()
            {
                on_close(notice, self, cx);
            }
        }
        motion::drive_frame_if_active(self.notifications.state.is_animating(now, policy), window);
        self.schedule_notification_wakeup(now, policy, cx);
    }

    pub(super) fn render_notification_layer(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        let palette = notification_palette_for(self.state.theme);
        let weak = cx.weak_entity();
        DesktopNotificationLayer::new(&self.notifications.state, palette, now, policy)
            .direction(Direction::Ltr)
            .snapshot_prefix("desktop.notify.card.", Some("desktop.shell.root"))
            .on_event(move |event, _window, app| {
                if let DesktopNotificationEvent::MeasureHeight(id, height) = event {
                    let weak = weak.clone();
                    app.defer(move |app| {
                        let _ = weak.update(app, |shell, cx| {
                            let now = motion::now_ms(cx);
                            let policy = motion::policy(cx);
                            if shell
                                .notifications
                                .state
                                .record_height(id, height, now, policy)
                                && shell.notifications.state.len() > 1
                            {
                                cx.notify();
                            }
                        });
                    });
                    return;
                }
                let _ = weak.update(app, |shell, cx| {
                    shell.handle_notification_event(event, cx);
                });
            })
    }

    pub(super) fn handle_notification_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        if self.notifications.state.handle_hotkey(
            event.keystroke.key.as_str(),
            event.keystroke.modifiers.alt,
            now,
            policy,
        ) {
            self.schedule_notification_wakeup(now, policy, cx);
            cx.notify();
            return true;
        }
        false
    }

    fn handle_notification_event(
        &mut self,
        event: DesktopNotificationEvent,
        cx: &mut Context<Self>,
    ) {
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        match event {
            DesktopNotificationEvent::Hover(hovered) => {
                self.notifications.state.set_hovered(hovered, now, policy);
                self.schedule_notification_wakeup(now, policy, cx);
                cx.notify();
            }
            DesktopNotificationEvent::Dismiss(id) => {
                if self.notifications.state.dismiss_by_user(id, now, policy) {
                    self.schedule_notification_wakeup(now, policy, cx);
                    cx.notify();
                }
            }
            DesktopNotificationEvent::Action(id, action_key) => {
                if self
                    .notifications
                    .state
                    .trigger_action(id, action_key, now, policy)
                {
                    if let Some(hooks) = self.notifications.callbacks.remove(&id) {
                        if let Some(on_action) = &hooks.on_action {
                            on_action(action_key, self, cx);
                        }
                        self.notifications.callbacks.insert(id, hooks);
                    }
                    self.schedule_notification_wakeup(now, policy, cx);
                    cx.notify();
                }
            }
            DesktopNotificationEvent::ToggleCheck(id) => {
                if let Some(checked) = self.notifications.state.toggle_check(id) {
                    if let Some(hooks) = self.notifications.callbacks.remove(&id) {
                        if let Some(on_check) = &hooks.on_check {
                            on_check(checked, self, cx);
                        }
                        self.notifications.callbacks.insert(id, hooks);
                    }
                    cx.notify();
                }
            }
            DesktopNotificationEvent::SwipeStart(id, pos) => {
                self.notifications.state.begin_swipe(id, pos, now);
                self.schedule_notification_wakeup(now, policy, cx);
                cx.notify();
            }
            DesktopNotificationEvent::SwipeMove(pos) => {
                if self.notifications.state.active_swipe_id().is_none() {
                    return;
                }
                self.notifications.state.update_swipe(pos, Direction::Ltr);
                cx.notify();
            }
            DesktopNotificationEvent::SwipeEnd(pos) => {
                if self.notifications.state.active_swipe_id().is_none() {
                    return;
                }
                self.notifications
                    .state
                    .end_swipe(pos, Direction::Ltr, now, policy);
                self.schedule_notification_wakeup(now, policy, cx);
                cx.notify();
            }
            DesktopNotificationEvent::MeasureHeight(id, height) => {
                if self
                    .notifications
                    .state
                    .record_height(id, height, now, policy)
                    && self.notifications.state.len() > 1
                {
                    cx.notify();
                }
            }
        }
    }

    fn schedule_notification_wakeup(
        &mut self,
        now: f64,
        policy: motion::MotionPolicy,
        cx: &mut Context<Self>,
    ) {
        let Some(wait_ms) = self.notifications.state.next_wakeup_ms(now, policy) else {
            self.notifications.wakeup = None;
            self.notifications.wakeup_deadline_ms = None;
            return;
        };
        let deadline = now + wait_ms;
        if self.notifications.wakeup.is_some()
            && self
                .notifications
                .wakeup_deadline_ms
                .is_some_and(|prev| (prev - deadline).abs() < 0.5)
        {
            return;
        }
        self.notifications.wakeup_deadline_ms = Some(deadline);
        let wait = Duration::from_secs_f64((wait_ms / 1000.0).max(0.0));
        self.notifications.wakeup = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |shell, cx| {
                shell.notifications.wakeup_deadline_ms = None;
                cx.notify();
            });
        }));
    }
}

pub(crate) fn notification_palette_for(mode: ThemeMode) -> NotificationPalette {
    let t = theme_tokens_for(mode);
    let is_dark = mode == ThemeMode::Dark;
    let fallback_white = if is_dark {
        Rgba::new(0, 0, 0, 255)
    } else {
        Rgba::new(255, 255, 255, 255)
    };
    let fallback_info = if is_dark {
        Rgba::new(31, 94, 204, 255)
    } else {
        Rgba::new(39, 118, 255, 255)
    };
    let fallback_success = if is_dark {
        Rgba::new(13, 162, 107, 255)
    } else {
        Rgba::new(16, 203, 134, 255)
    };
    let fallback_warn_err = if is_dark {
        Rgba::new(188, 54, 42, 255)
    } else {
        Rgba::new(235, 67, 53, 255)
    };

    NotificationPalette {
        background: theme_color(t, "--affine-white", fallback_white),
        border: theme_color(t, "--affine-border-color", t.border),
        foreground: theme_color(t, "--affine-text-primary-color", t.text_primary),
        icon_info: theme_color(t, "--affine-processing-color", fallback_info),
        icon_success: theme_color(t, "--affine-success-color", fallback_success),
        icon_warning: theme_color(t, "--affine-warning-color", fallback_warn_err),
        icon_error: theme_color(t, "--affine-error-color", fallback_warn_err),
        close_icon: theme_color(t, "--affine-icon-color", t.icon),
        hover: theme_color(t, "--affine-hover-color", t.hover),
        shadow: Cow::Owned(theme_shadow(mode, "--affine-shadow-1")),
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, Modifiers, MouseButton, MouseDownEvent,
        MouseUpEvent, PlatformInput, WindowBounds, WindowOptions, point, px, size,
    };
    use ui_kit::{
        MotionPolicy,
        notification::{CloseCause, Notification, NotificationAction},
    };
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, DesktopShellView, register_desktop_fonts, set_desktop_motion_policy,
    };

    use super::NotificationCallbacks;

    fn start_test_shell(
        policy: MotionPolicy,
    ) -> (
        Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<DesktopShellView>,
        ui::HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            set_desktop_motion_policy(cx, policy);
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        let window = platform.windows().into_iter().next().unwrap();
        (platform, app, handle, window)
    }

    #[test]
    fn reduced_motion_infinite_card_dispatches_on_close_and_clears_callbacks() {
        let (_platform, app, handle, window) = start_test_shell(MotionPolicy::REDUCED);
        let closed_causes: Rc<RefCell<Vec<CloseCause>>> = Rc::new(RefCell::new(Vec::new()));

        for (action_close, expected) in [
            (false, CloseCause::UserDismiss),
            (true, CloseCause::ActionDismiss),
        ] {
            let log = closed_causes.clone();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        let id = view.notify(
                            Notification::error("Persistent")
                                .duration_ms(f64::INFINITY)
                                .action(NotificationAction::new("ok", "OK")),
                            cx,
                        );
                        view.set_notification_callbacks(
                            id,
                            NotificationCallbacks {
                                on_close: Some(Box::new(move |notice, _, _| {
                                    log.borrow_mut().push(notice.cause);
                                })),
                                ..Default::default()
                            },
                        );
                        let now = crate::motion::now_ms(cx);
                        let policy = crate::motion::policy(cx);
                        if action_close {
                            assert!(
                                view.notifications
                                    .state
                                    .trigger_action(id, "ok", now, policy)
                            );
                        } else {
                            assert!(view.notifications.state.dismiss_by_user(id, now, policy));
                        }
                        assert!(view.notifications.state.is_empty());
                        assert!(view.notifications.state.has_pending_closed());
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, _| {
                        assert!(!view.notifications.state.has_pending_closed());
                        assert!(view.notifications.callbacks.is_empty());
                    })
                    .unwrap();
            });
            assert_eq!(closed_causes.borrow().last().copied(), Some(expected));
        }
    }

    #[test]
    fn same_frame_mouse_down_and_up_does_not_wedge_paused_state() {
        let (_platform, app, handle, window) = start_test_shell(MotionPolicy::LIVE);
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.notify_success("Tap me", cx);
                })
                .unwrap();
        });
        window.request_frame();
        let center = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let b = window.frame_snapshot().elements["desktop.notify.card.0"].bounds;
                    point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                })
                .unwrap()
        });
        window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: center,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: center,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(view.notifications.state.active_swipe_id().is_none());
                    assert!(!view.notifications.state.is_paused());
                })
                .unwrap();
        });
    }

    #[test]
    fn reemitted_key_and_exiting_card_keep_unique_snapshot_ids() {
        let (_platform, app, handle, window) = start_test_shell(MotionPolicy::LIVE);
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let id = view.notify_keyed("dup-key", Notification::info("First"), cx);
                    let now = crate::motion::now_ms(cx);
                    let policy = crate::motion::policy(cx);
                    assert!(view.notifications.state.dismiss_by_user(id, now, policy));
                    view.notify_keyed("dup-key", Notification::info("Second"), cx);
                })
                .unwrap();
        });
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |view, window, _| {
                    assert_eq!(view.notifications.state.len(), 2);
                    let snap = window.frame_snapshot();
                    let card = &snap.elements["desktop.notify.card.dup-key"];
                    assert_eq!(card.text.as_deref(), Some("Second"));
                    let matching: Vec<_> = snap
                        .elements
                        .keys()
                        .filter(|k| k.starts_with("desktop.notify.card."))
                        .collect();
                    assert_eq!(matching, vec!["desktop.notify.card.dup-key"]);
                })
                .unwrap();
        });
    }

    #[test]
    fn split_folder_warning_updates_in_place_and_honors_in_memory_suppression() {
        let (_platform, app, handle, window) = start_test_shell(MotionPolicy::INSTANT);
        let first_id = app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let id1 = view.show_split_folder_warning(cx).expect("first warning");
                    let id2 = view.show_split_folder_warning(cx).expect("keyed update");
                    assert_eq!(id1, id2, "keyed warning must update in place");
                    id1
                })
                .unwrap()
        });
        window.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    let snap = window.frame_snapshot();
                    assert_eq!(
                        snap.elements["desktop.notify.card.split-folder-warning"]
                            .text
                            .as_deref(),
                        Some("Tips")
                    );
                    let entries = view
                        .notification_state()
                        .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                    assert_eq!(entries.len(), 1);
                    assert_eq!(
                        entries[0].notification.tone,
                        ui_kit::notification::Tone::Info
                    );
                    assert_eq!(
                        entries[0].notification.message.as_deref(),
                        Some("Split view does not support folders.")
                    );
                    assert_eq!(
                        entries[0]
                            .notification
                            .check
                            .as_ref()
                            .map(|c| (c.label.as_ref(), c.checked)),
                        Some(("Do not show this again", false))
                    );

                    // Toggling the checkbox suppresses subsequent warnings in memory.
                    view.handle_notification_event(
                        ui_kit::notification::DesktopNotificationEvent::ToggleCheck(first_id),
                        cx,
                    );
                    assert!(view.hide_split_folder_warning);
                    assert!(view.show_split_folder_warning(cx).is_none());

                    // Unchecking before dismissal re-enables the warning.
                    view.handle_notification_event(
                        ui_kit::notification::DesktopNotificationEvent::ToggleCheck(first_id),
                        cx,
                    );
                    assert!(!view.hide_split_folder_warning);
                    assert_eq!(view.show_split_folder_warning(cx), Some(first_id));
                })
                .unwrap();
        });
    }

    #[test]
    fn migrated_shell_notifications_use_expected_tones_and_locales() {
        let (_platform, app, handle, window) = start_test_shell(MotionPolicy::INSTANT);
        for (lang, expected_err_title, expected_err_msg, expected_move, expected_copy) in [
            (
                "en",
                "Could not open some workspaces",
                "Some workspaces could not open or import. Their files are still on disk.",
                "Workspace is now on AFFiNE Cloud",
                "Copied link to clipboard",
            ),
            (
                "zh-Hans",
                "部分工作区无法打开",
                "部分工作区无法打开或导入，其文件仍保留在磁盘上。",
                "工作区已迁移至 AFFiNE Cloud",
                "复制链接到剪贴板",
            ),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        view.state.display_language = lang.to_owned();
                        view.show_local_workspace_read_error(cx);
                        view.notify_workspace_move_complete(cx);
                        view.notify_copied_link(cx);
                    })
                    .unwrap();
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        let entries = view
                            .notification_state()
                            .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                        assert_eq!(entries[0].notification.title.as_ref(), expected_copy);
                        assert_eq!(
                            entries[0].notification.tone,
                            ui_kit::notification::Tone::Success
                        );
                        assert_eq!(entries[1].notification.title.as_ref(), expected_move);
                        assert_eq!(
                            entries[1].notification.tone,
                            ui_kit::notification::Tone::Success
                        );
                        assert_eq!(entries[2].notification.title.as_ref(), expected_err_title);
                        assert_eq!(
                            entries[2].notification.message.as_deref(),
                            Some(expected_err_msg)
                        );
                        assert_eq!(
                            entries[2].notification.tone,
                            ui_kit::notification::Tone::Error
                        );
                    })
                    .unwrap();
            });
        }
    }
}

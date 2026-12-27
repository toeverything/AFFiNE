//! Shell glue of the notification pill, its detail dialog, and the line toasts.
//!
//! The shell advances both states at the start of `render`, keeps one wakeup timer for their
//! next deadline, and mounts their layers above the sheets with read-only state access.

use std::{cell::Cell, collections::HashMap, rc::Rc, time::Duration};

use affine_client::Scope;
use playground::overlays::KEYBOARD_TOOLBAR_HEIGHT;
use playground::{HostNotice, NOTICE_ACTION_VIEW_IN_TOC, PlaygroundView, UndoNotice};
use ui::{
    App, Context, Direction, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Task, WeakEntity, Window, div,
};
use ui_kit::{
    MotionPolicy,
    notification::{
        ClosedNotice, LineToastLayer, LineToastPalette, MobileNotificationEvent,
        MobileNotificationLayer, MobileNotificationPalette, Notification, NotificationAction,
        NotificationId, NotificationPalette, line_toast_bottom,
    },
};
use ui_tokens::{Rgba, ThemeMode};

use crate::state::MobileRoute;

use super::{
    MobileShellView,
    palette::{theme_color, theme_shadow},
};

const EDITOR_UNDO_ACTION: &str = "undo";

/// Shell-owned notification runtime: wakeup timer, modal detail focus, callbacks, and active
/// editor undo notice binding.
pub(super) struct MobileNoticeHost {
    wakeup: Option<(f64, Task<()>)>,
    focus: FocusHandle,
    focus_origin: Option<Option<FocusHandle>>,
    callbacks: HashMap<NotificationId, MobileNoticeCallbacks>,
    editor_undo: Option<ActiveEditorUndo>,
}

impl MobileNoticeHost {
    pub(super) fn new(cx: &mut Context<MobileShellView>) -> Self {
        Self {
            wakeup: None,
            focus: cx.focus_handle(),
            focus_origin: None,
            callbacks: HashMap::new(),
            editor_undo: None,
        }
    }
}

#[derive(Default)]
pub(super) struct MobileNoticeCallbacks {
    pub on_close:
        Option<Box<dyn FnOnce(ClosedNotice, &mut MobileShellView, &mut Context<MobileShellView>)>>,
    pub on_action: Option<
        Box<dyn Fn(&'static str, &mut MobileShellView, &mut Window, &mut Context<MobileShellView>)>,
    >,
}

struct ActiveEditorUndo {
    id: NotificationId,
    workspace: Scope,
    editor: WeakEntity<PlaygroundView>,
    undo: UndoNotice,
}

pub(super) fn bind_editor_notices(
    view: &mut PlaygroundView,
    workspace: Scope,
    shell: WeakEntity<MobileShellView>,
    cx: &mut Context<PlaygroundView>,
) {
    let editor = cx.weak_entity();
    let active = Rc::new(Cell::new(None));
    view.set_on_host_notice(
        Box::new(move |event, app| {
            let (shell, editor, workspace, active) = (
                shell.clone(),
                editor.clone(),
                workspace.clone(),
                active.clone(),
            );
            app.defer(move |app| {
                let _ = shell.update(app, |shell, cx| {
                    deliver_editor_notice(event, &workspace, &editor, &active, shell, cx);
                });
            });
        }),
        cx,
    );
}

fn deliver_editor_notice(
    event: HostNotice,
    workspace: &Scope,
    editor: &WeakEntity<PlaygroundView>,
    active: &Rc<Cell<Option<(UndoNotice, NotificationId)>>>,
    shell: &mut MobileShellView,
    cx: &mut Context<MobileShellView>,
) {
    match event {
        HostNotice::DismissUndo(undo) => {
            if let Some((_, id)) = active.get().filter(|(token, _)| *token == undo) {
                active.set(None);
                shell.dismiss_notification(id, cx);
            }
        }
        HostNotice::Show {
            mut notification,
            undo: None,
        } => {
            notification
                .actions
                .retain(|action| action.key != NOTICE_ACTION_VIEW_IN_TOC);
            shell.notify(notification, cx);
        }
        HostNotice::Show {
            mut notification,
            undo: Some(undo),
        } => {
            if !editor.upgrade().is_some_and(|view| {
                writable_notice_editor(shell, workspace, &view, cx)
                    && view.read(cx).can_undo_host_notice(undo)
            }) {
                return;
            }
            notification
                .actions
                .retain(|action| action.key != NOTICE_ACTION_VIEW_IN_TOC);
            let label = affine_i18n::Key::SettingsGeneralShortcutUndo.t(shell.state.locale());
            notification
                .actions
                .insert(0, NotificationAction::new(EDITOR_UNDO_ACTION, label));
            let id = shell.notify(notification, cx);
            active.set(Some((undo, id)));
            shell.notices.editor_undo = Some(ActiveEditorUndo {
                id,
                workspace: workspace.clone(),
                editor: editor.clone(),
                undo,
            });
            let (editor, workspace, active) = (editor.clone(), workspace.clone(), active.clone());
            shell.set_notice_callbacks(
                id,
                MobileNoticeCallbacks {
                    on_close: Some(Box::new(move |closed, shell, _| {
                        if active.get() == Some((undo, closed.id)) {
                            active.set(None);
                        }
                        if shell
                            .notices
                            .editor_undo
                            .as_ref()
                            .is_some_and(|current| current.id == closed.id)
                        {
                            shell.notices.editor_undo = None;
                        }
                    })),
                    on_action: Some(Box::new(move |key, shell, window, cx| {
                        if key != EDITOR_UNDO_ACTION {
                            return;
                        }
                        let Some(view) = editor.upgrade() else {
                            return;
                        };
                        if writable_notice_editor(shell, &workspace, &view, cx) {
                            let _ =
                                view.update(cx, |view, cx| view.undo_host_notice(undo, window, cx));
                        }
                    })),
                },
            );
        }
    }
}

fn writable_notice_editor(
    shell: &MobileShellView,
    workspace: &Scope,
    editor: &Entity<PlaygroundView>,
    cx: &App,
) -> bool {
    if shell.public_view.is_some() || shell.state.active_workspace().scope != *workspace {
        return false;
    }
    let MobileRoute::Page(doc_id) = &shell.state.route else {
        return false;
    };
    let pv = editor.read(cx);
    if shell.page_editor.entity() != Some(editor)
        || pv.active_page_id() != Some(doc_id.as_str())
        || shell.state.page_readonly(doc_id)
    {
        return false;
    }
    let edgeless = shell.state.page_view_mode(doc_id) == crate::state::DocMode::Edgeless
        || pv.mode() == playground::PlaygroundMode::Edgeless;
    !edgeless || shell.state.settings.enable_mobile_edgeless_editing
}

impl MobileShellView {
    /// Read the motion policy, advance the notifications and line toasts, keep the focus on
    /// an open detail dialog, and wake the shell at their next deadline.
    pub(super) fn step_notices(
        &mut self,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.motion_policy = if cx.reduce_motion() {
            MotionPolicy::REDUCED
        } else {
            MotionPolicy::LIVE
        };
        self.state.notifications.set_window_active(
            window.is_window_active(),
            now_ms,
            self.state.motion_policy,
        );
        if let Some(active) = &self.notices.editor_undo {
            let valid = active.editor.upgrade().is_some_and(|view| {
                writable_notice_editor(self, &active.workspace, &view, cx)
                    && view.read(cx).can_undo_host_notice(active.undo)
            });
            if !valid {
                self.dismiss_active_editor_undo(now_ms, cx);
            }
        }
        self.drain_closed_notices(now_ms, cx);
        self.sync_notice_focus(now_ms, window, cx);
        self.schedule_notice_wakeup(now_ms, cx);
    }

    fn drain_closed_notices(&mut self, now_ms: f64, cx: &mut Context<Self>) {
        for notice in self.state.advance_notices(now_ms) {
            if let Some(mut hooks) = self.notices.callbacks.remove(&notice.id)
                && let Some(on_close) = hooks.on_close.take()
            {
                on_close(notice, self, cx);
            }
        }
    }

    pub(super) fn dismiss_active_editor_undo(&mut self, now_ms: f64, cx: &mut Context<Self>) {
        let Some(active) = self.notices.editor_undo.take() else {
            return;
        };
        let dismissed = self.state.dismiss_notification(active.id, now_ms);
        self.drain_closed_notices(now_ms, cx);
        if let Some(editor) = active.editor.upgrade() {
            editor.update(cx, |pv, cx| pv.dismiss_host_undo_notice(cx));
        }
        if dismissed {
            self.schedule_notice_wakeup(now_ms, cx);
        }
    }

    /// Whether the detail dialog of a notification is mounted, also while it closes.
    pub(super) fn notice_detail_mounted(&self, now_ms: f64) -> bool {
        self.state.notifications.detail(now_ms).is_some()
    }

    /// While the detail dialog is mounted it holds the focus, so no key reaches the editor or a
    /// field under it. Once it unmounts, the focus goes back where it was.
    fn sync_notice_focus(&mut self, now_ms: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.notice_detail_mounted(now_ms) {
            if self.notices.focus_origin.is_none() {
                self.notices.focus_origin = Some(window.focused(cx));
            }
            if !self.notices.focus.is_focused(window) {
                window.focus(&self.notices.focus, cx);
            }
        } else if let Some(origin) = self.notices.focus_origin.take()
            && self.notices.focus.is_focused(window)
        {
            match origin {
                Some(origin) => window.focus(&origin, cx),
                None => window.blur(cx),
            }
        }
    }

    fn dismiss_notification(&mut self, id: NotificationId, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx);
        if self.state.dismiss_notification(id, now_ms) {
            self.schedule_notice_wakeup(now_ms, cx);
            cx.notify();
        }
    }

    pub(super) fn set_notice_callbacks(
        &mut self,
        id: NotificationId,
        callbacks: MobileNoticeCallbacks,
    ) {
        self.notices.callbacks.insert(id, callbacks);
    }

    /// Show a notification as the top pill at the current scheduler time.
    pub fn notify(&mut self, notification: Notification, cx: &mut Context<Self>) -> NotificationId {
        let now_ms = self.now_ms(cx);
        let id = self.state.notify(notification, now_ms);
        self.schedule_notice_wakeup(now_ms, cx);
        cx.notify();
        id
    }

    /// Show a line toast at the current scheduler time.
    pub fn show_line_toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx);
        self.state.show_line_toast(message, now_ms);
        self.schedule_notice_wakeup(now_ms, cx);
        cx.notify();
    }

    fn schedule_notice_wakeup(&mut self, now_ms: f64, cx: &mut Context<Self>) {
        let Some(wait_ms) = self.state.notices_next_wakeup_ms(now_ms) else {
            self.notices.wakeup = None;
            return;
        };
        let deadline = now_ms + wait_ms;
        if self
            .notices
            .wakeup
            .as_ref()
            .is_some_and(|(at, _)| (at - deadline).abs() < 0.5)
        {
            return;
        }
        // A duration that does not fit wakes nothing: the state wakes the shell at a later input.
        let Ok(wait) = Duration::try_from_secs_f64((wait_ms / 1000.0).max(0.0)) else {
            self.notices.wakeup = None;
            return;
        };
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(wait).await;
            let _ = view.update(cx, |shell, cx| {
                shell.notices.wakeup = None;
                cx.notify();
            });
        });
        self.notices.wakeup = Some((deadline, task));
    }

    /// The pill, its detail dialog, and the line toasts, above every sheet.
    ///
    /// `bottom_insets` holds the height of the bars at the window bottom
    /// ([`notice_bottom_chrome`]) and the keyboard height. The line toasts stay clear of both
    /// ([`line_toast_bottom`]).
    pub(super) fn render_notice_layers(
        &self,
        safe_area: (f32, f32),
        bottom_insets: (f32, f32),
        direction: Direction,
        now_ms: f64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mode = self.state.resolved_theme();
        let policy = self.state.motion_policy;
        let weak = cx.weak_entity();
        let notifications = MobileNotificationLayer::new(
            &self.state.notifications,
            notification_palette(mode),
            now_ms,
            policy,
        )
        .direction(direction)
        .safe_area(safe_area.0, safe_area.1)
        .snapshot_prefix(
            ui::snap_id!("mobile.notify."),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .on_event(move |event, window, app| {
            // The layer also reports presses while it paints, so the shell takes them after.
            let weak = weak.clone();
            let window_handle = window.window_handle();
            app.defer(move |app| {
                let _ = window_handle.update(app, |_, window, app| {
                    let _ = weak.update(app, |shell, cx| {
                        shell.handle_notice_event(event, window, cx);
                    });
                });
            });
        });
        let toasts = LineToastLayer::new(
            &self.state.line_toasts,
            LineToastPalette {
                background: theme_color(mode, "--affine-tooltip", Rgba::new(0, 0, 0, 255)),
                foreground: theme_color(mode, "--affine-white", Rgba::new(255, 255, 255, 255)),
                shadow: theme_shadow(mode, "--affine-float-button-shadow"),
            },
            now_ms,
        )
        .bottom(line_toast_bottom(bottom_insets.0, bottom_insets.1))
        .snapshot(
            ui::snap_id!("mobile.line_toast"),
            Some(ui::snap_id!("mobile.shell.root")),
        );
        let mut layers = div().absolute().inset_0();
        if self.notice_detail_mounted(now_ms) {
            layers = layers.track_focus(&self.notices.focus);
        }
        layers.child(toasts).child(notifications)
    }

    fn handle_notice_event(
        &mut self,
        event: MobileNotificationEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now_ms = self.now_ms(cx);
        let policy = self.state.motion_policy;
        let changed = match event {
            MobileNotificationEvent::PressStart(source) => {
                self.state.notifications.press(source, now_ms, policy)
            }
            MobileNotificationEvent::PressEnd(source) => self
                .state
                .notifications
                .release_source(source, now_ms, policy),
            MobileNotificationEvent::OpenDetail(id) => {
                self.state.notifications.open_detail(id, now_ms, policy)
            }
            MobileNotificationEvent::CloseDetail => {
                self.state.notifications.close_detail(now_ms, policy)
            }
            MobileNotificationEvent::Action(id, key) => {
                let triggered = self
                    .state
                    .notifications
                    .trigger_action(id, key, now_ms, policy);
                if triggered && let Some(hooks) = self.notices.callbacks.remove(&id) {
                    if let Some(on_action) = &hooks.on_action {
                        on_action(key, self, window, cx);
                    }
                    self.notices.callbacks.insert(id, hooks);
                }
                triggered
            }
        };
        if changed {
            self.schedule_notice_wakeup(now_ms, cx);
            cx.notify();
        }
    }
}

/// Height of the bars at the window bottom that a line toast keeps clear of: the tab bar over the
/// bottom safe area, and the keyboard toolbar of a document over the bottom safe area or the
/// keyboard while it shows.
pub(super) fn notice_bottom_chrome(
    safe_bottom: f32,
    tab_h: f32,
    keyboard: f32,
    keyboard_toolbar: bool,
) -> f32 {
    let tab_bar = safe_bottom + tab_h;
    if keyboard_toolbar {
        tab_bar.max(safe_bottom.max(keyboard) + KEYBOARD_TOOLBAR_HEIGHT)
    } else {
        tab_bar
    }
}

fn notification_palette(mode: ThemeMode) -> MobileNotificationPalette {
    let dark = mode == ThemeMode::Dark;
    let pick = |light: Rgba, dark_value: Rgba| if dark { dark_value } else { light };
    let color = |name, fallback| theme_color(mode, name, fallback);
    let warn = pick(Rgba::new(235, 67, 53, 255), Rgba::new(188, 54, 42, 255));
    MobileNotificationPalette {
        card: NotificationPalette {
            background: color(
                "--affine-white",
                pick(Rgba::new(255, 255, 255, 255), Rgba::new(0, 0, 0, 255)),
            ),
            border: color("--affine-border-color", Rgba::new(227, 226, 228, 255)),
            foreground: color("--affine-text-primary-color", Rgba::new(18, 18, 18, 255)),
            icon_info: color(
                "--affine-processing-color",
                pick(Rgba::new(39, 118, 255, 255), Rgba::new(31, 94, 204, 255)),
            ),
            icon_success: color(
                "--affine-success-color",
                pick(Rgba::new(16, 203, 134, 255), Rgba::new(13, 162, 107, 255)),
            ),
            icon_warning: color("--affine-warning-color", warn),
            icon_error: color("--affine-error-color", warn),
            close_icon: color("--affine-icon-color", Rgba::new(119, 117, 125, 255)),
            hover: color("--affine-hover-color", Rgba::new(0, 0, 0, 10)),
            shadow: theme_shadow(mode, "--affine-shadow-1").into(),
        },
        panel: color(
            "--affine-background-overlay-panel-color",
            pick(Rgba::new(251, 251, 252, 255), Rgba::new(30, 30, 30, 255)),
        ),
        panel_shadow: theme_shadow(mode, "--affine-popover-shadow"),
        mask: color(
            "--affine-v2-layer-background-mobile-modal",
            Rgba::new(0, 0, 0, 43),
        ),
        button: color(
            "--affine-v2-button-secondary",
            Rgba::new(255, 255, 255, 255),
        ),
        button_border: color(
            "--affine-v2-layer-insideBorder-blackBorder",
            Rgba::new(0, 0, 0, 26),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, time::Duration};

    use affine_client::{DirectKind, Origin};
    use affine_i18n::Key;
    use ui::{
        AppContext, Application, ApplicationHandle, HeadlessPlatform, HeadlessWindow, Keystroke,
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        TouchEvent, TouchId, TouchPhase, WindowHandle, WindowOptions, point, px,
    };
    use ui::{Edges, WindowInsets};
    use ui_kit::notification::{CloseCause, LINE_TOAST_EDGE_PX, NotificationAction, PressSource};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        BackOutcome, Locale, MobileBackCoordinator, MobileSheet, seed_showcase_state,
        state::{DocMode, TAB_BAR_HEIGHT},
    };

    struct Shell {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        view: WindowHandle<MobileShellView>,
        window: HeadlessWindow,
    }

    impl Shell {
        fn new() -> Self {
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
            });
            let view = app.update(|cx| {
                let options = WindowOptions {
                    window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                        point(ui::px(0.0), ui::px(0.0)),
                        ui::size(ui::px(390.0), ui::px(844.0)),
                    ))),
                    ..Default::default()
                };
                cx.open_window(options, |_, cx| {
                    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-14");
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap()
            });
            let window = platform.windows().into_iter().next().unwrap();
            let shell = Self {
                platform,
                app,
                view,
                window,
            };
            shell.frame();
            shell
        }

        fn update<R>(
            &self,
            f: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> R,
        ) -> R {
            let out = self
                .app
                .update(|cx| {
                    self.view.update(cx, |view, _, cx| {
                        let out = f(view, cx);
                        cx.notify();
                        out
                    })
                })
                .unwrap();
            self.frame();
            out
        }

        fn frame(&self) {
            self.platform.run_until_parked();
            self.window.request_frame();
            self.platform.run_until_parked();
        }

        fn advance(&self, ms: u64) {
            self.platform.advance_clock(Duration::from_millis(ms));
            self.frame();
        }

        /// Center of a painted element.
        fn bounds(&self, id: &str) -> Option<(f32, f32)> {
            self.app
                .update(|cx| {
                    self.view.update(cx, |_, window, _| {
                        let snapshot = window.frame_snapshot();
                        let b = snapshot.elements.get(id)?.bounds;
                        Some((b.x + b.width / 2.0, b.y + b.height / 2.0))
                    })
                })
                .unwrap()
        }

        /// Bounds `(x, y, width, height)` of a painted element.
        fn rect(&self, id: &str) -> Option<(f32, f32, f32, f32)> {
            self.app
                .update(|cx| {
                    self.view.update(cx, |_, window, _| {
                        let snapshot = window.frame_snapshot();
                        let b = snapshot.elements.get(id)?.bounds;
                        Some((b.x, b.y, b.width, b.height))
                    })
                })
                .unwrap()
        }

        fn mouse(&self, input: PlatformInput) {
            self.window.dispatch_input(input);
        }

        fn touch(&self, phase: TouchPhase, (x, y): (f32, f32)) {
            self.window.dispatch_input(PlatformInput::Touch(TouchEvent {
                id: TouchId(1),
                phase,
                position: point(px(x), px(y)),
                ..TouchEvent::default()
            }));
            self.frame();
        }

        fn notify(&self, notification: Notification) {
            self.update(|view, cx| {
                view.notify(notification, cx);
            });
        }

        fn tap(&self, id: &str) {
            let (x, y) = self
                .bounds(id)
                .unwrap_or_else(|| panic!("{id} is not painted"));
            let at = point(ui::px(x), ui::px(y));
            self.window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            self.window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }));
            self.frame();
        }
    }

    #[test]
    fn a_detail_opened_before_the_deadline_keeps_the_notification_until_it_closes_once() {
        let shell = Shell::new();
        // A real entry: `Default to Edgeless mode` shows the success pill with its message.
        shell.update(|view, cx| {
            let ws = view.state.active_workspace_id().to_string();
            let now = view.now_ms(cx);
            assert!(view.set_doc_primary_mode_action(&ws, "doc-arch", DocMode::Edgeless, now));
        });
        shell.advance(400);
        assert!(shell.bounds("mobile.notify.pill").is_some());
        shell.advance(3_500);
        shell.tap("mobile.notify.pill");
        assert!(shell.bounds("mobile.notify.detail").is_some());
        assert!(shell.bounds("mobile.notify.pill").is_none());
        // Far past the first deadline the paused notification and its dialog stay.
        shell.advance(5_000);
        shell.update(|view, _| {
            assert!(view.state.notifications.detail_id().is_some());
            assert_eq!(view.state.notifications.active_count(), 1);
        });
        let outcome = shell.update(|view, cx| {
            let now = view.now_ms(cx);
            MobileBackCoordinator::handle_back(&mut view.state, now)
        });
        assert_eq!(outcome, BackOutcome::ClosedNotificationDetail);
        shell.update(|view, cx| {
            let now = view.now_ms(cx);
            assert_eq!(view.state.notifications.active_count(), 0);
            assert!(
                !view
                    .state
                    .notifications
                    .close_detail(now, view.state.motion_policy)
            );
            assert!(view.state.advance_notices(now).is_empty());
        });
        shell.advance(1_000);
        assert!(shell.bounds("mobile.notify.detail").is_none());
        shell.update(|view, _| assert!(view.state.notifications.is_empty()));
    }

    #[test]
    fn an_action_runs_past_its_deadline_and_an_external_dismiss_closes_the_dialog_at_once() {
        for external in [false, true] {
            let shell = Shell::new();
            let closed = Rc::new(std::cell::RefCell::new(Vec::new()));
            shell.update(|view, cx| {
                let now = view.now_ms(cx);
                view.state.notify_keyed(
                    "undo",
                    Notification::info("Block deleted")
                        .message("Undo restores the block.")
                        .action(NotificationAction::new("undo", "Undo")),
                    now,
                );
            });
            shell.advance(3_990);
            shell.tap("mobile.notify.pill");
            shell.advance(4_000);
            let log = closed.clone();
            shell.app.update(|cx| {
                shell
                    .view
                    .update(cx, |view, window, cx| {
                        let now = view.now_ms(cx);
                        let id = view
                            .state
                            .notifications
                            .detail_id()
                            .expect("the dialog shows");
                        if external {
                            assert!(view.state.dismiss_notification_keyed("undo", now));
                        } else {
                            view.handle_notice_event(
                                MobileNotificationEvent::Action(id, "undo"),
                                window,
                                cx,
                            );
                        }
                        assert_eq!(view.state.notifications.detail_id(), None);
                        log.borrow_mut()
                            .extend(view.state.advance_notices(now).into_iter().map(|n| n.cause));
                        // The same close never reports again.
                        view.handle_notice_event(MobileNotificationEvent::CloseDetail, window, cx);
                        log.borrow_mut()
                            .extend(view.state.advance_notices(now).into_iter().map(|n| n.cause));
                        cx.notify();
                    })
                    .unwrap();
            });
            let expected = if external {
                CloseCause::Programmatic
            } else {
                CloseCause::ActionDismiss
            };
            assert_eq!(*closed.borrow(), [expected], "external: {external}");
            shell.advance(500);
            assert!(shell.bounds("mobile.notify.detail").is_none());
        }
    }

    #[test]
    fn a_line_toast_clears_the_tab_bar_and_keeps_the_js_offset_without_it() {
        let long =
            "Removed from favourites, and the workspace sync status is waiting for a network";
        let above_tab_bar = |safe: f32| (safe + TAB_BAR_HEIGHT + LINE_TOAST_EDGE_PX).max(78.0);
        // (route, bottom safe area, keyboard, message, expected toast bottom from window bottom)
        let cases = [
            (
                MobileRoute::Home,
                34.0,
                0.0,
                "Removed from favourites",
                above_tab_bar(34.0),
            ),
            (
                MobileRoute::Home,
                0.0,
                0.0,
                "Removed from favourites",
                above_tab_bar(0.0),
            ),
            (MobileRoute::Home, 34.0, 0.0, long, above_tab_bar(34.0)),
            (
                MobileRoute::Explorer,
                34.0,
                0.0,
                "Moved to trash",
                above_tab_bar(34.0),
            ),
            (MobileRoute::Home, 34.0, 336.0, "Moved to trash", 414.0),
            (MobileRoute::Settings, 34.0, 0.0, "Moved to trash", 78.0),
            (MobileRoute::Settings, 0.0, 0.0, long, 78.0),
        ];
        for (route, safe_bottom, keyboard, message, expected) in cases {
            let shell = Shell::new();
            shell.update(|view, cx| {
                view.set_insets_override(Some(WindowInsets {
                    safe_area: Edges {
                        top: px(47.0),
                        bottom: px(safe_bottom),
                        ..Default::default()
                    },
                    ime: Edges {
                        bottom: px(keyboard),
                        ..Default::default()
                    },
                    ..Default::default()
                }));
                view.state.route = route.clone();
                view.show_line_toast(message, cx);
            });
            shell.advance(400);
            let case = format!("{route:?} safe {safe_bottom} keyboard {keyboard} {message}");
            let (_, y, _, h) = shell.rect("mobile.line_toast").expect(&case);
            assert!(
                (844.0 - (y + h) - expected).abs() < 0.5,
                "{case}: {y} + {h}"
            );
            let tab_bar = shell.rect("mobile.tabbar");
            assert_eq!(
                tab_bar.is_some(),
                route.shows_tabbar(keyboard > 0.0),
                "{case}"
            );
            if let Some((_, tab_top, _, _)) = tab_bar {
                assert!(y + h + LINE_TOAST_EDGE_PX <= tab_top + 0.5, "{case}");
            }
        }
    }

    #[test]
    fn the_bottom_bars_of_a_line_toast_hold_the_tab_bar_or_the_keyboard_toolbar() {
        let toolbar = KEYBOARD_TOOLBAR_HEIGHT;
        // (safe area, tab bar, keyboard, keyboard toolbar, bars)
        for (safe, tab, keyboard, shows_toolbar, bars) in [
            (34.0, TAB_BAR_HEIGHT, 0.0, false, 34.0 + TAB_BAR_HEIGHT),
            (34.0, 0.0, 0.0, false, 34.0),
            (34.0, 0.0, 0.0, true, 34.0 + toolbar),
            (0.0, 0.0, 0.0, true, toolbar),
            (34.0, 0.0, 336.0, true, 336.0 + toolbar),
        ] {
            let chrome = notice_bottom_chrome(safe, tab, keyboard, shows_toolbar);
            assert_eq!(chrome, bars, "{safe} {tab} {keyboard} {shows_toolbar}");
            let bottom = line_toast_bottom(chrome, keyboard);
            assert!(bottom >= chrome + LINE_TOAST_EDGE_PX, "{chrome} {bottom}");
        }
        // A document toolbar that stays after `Dismiss` over a 34 px safe area.
        assert_eq!(
            line_toast_bottom(notice_bottom_chrome(34.0, 0.0, 0.0, true), 0.0),
            34.0 + toolbar + LINE_TOAST_EDGE_PX
        );
        assert_eq!(
            line_toast_bottom(notice_bottom_chrome(34.0, 0.0, 336.0, true), 336.0),
            414.0
        );
    }

    #[test]
    fn moving_a_document_to_trash_shows_a_line_toast_for_three_seconds() {
        let shell = Shell::new();
        shell.update(|view, cx| {
            let ws = view.state.active_workspace_id().to_string();
            let now = view.now_ms(cx);
            assert!(view.move_doc_to_trash_action(&ws, "doc-arch", now));
        });
        shell.update(|view, cx| {
            let now = view.now_ms(cx);
            assert_eq!(view.state.line_toasts.message(now), Some("Moved to trash"));
        });
        shell.advance(3_300);
        shell.update(|view, _| assert!(view.state.line_toasts.is_empty()));
    }

    #[test]
    fn the_doc_actions_favorite_shows_one_line_toast_and_a_card_star_shows_none() {
        let toast = |favorited: bool| {
            if favorited {
                Key::ShellToastRemovedFromFavorites
            } else {
                Key::ShellToastAddedToFavorites
            }
            .t(Locale::En)
        };
        let favorited = |shell: &Shell| {
            shell.update(|view, _| {
                view.state
                    .active_workspace()
                    .doc("doc-arch")
                    .expect("document")
                    .is_favorite
            })
        };
        let messages = |shell: &Shell| {
            shell.update(|view, cx| {
                let now = view.now_ms(cx);
                view.state
                    .line_toasts
                    .views(now)
                    .into_iter()
                    .map(|toast| toast.message.to_string())
                    .collect::<Vec<_>>()
            })
        };
        let shell = Shell::new();
        // The star of a document card toggles without a toast, as in `0.27.5`.
        let before = favorited(&shell);
        shell.update(|view, cx| {
            let ws = view.state.active_workspace_id().to_string();
            let now = view.now_ms(cx);
            assert!(view.toggle_favorite_action(&ws, "doc-arch", now));
        });
        assert_ne!(favorited(&shell), before);
        assert!(messages(&shell).is_empty());

        for _ in 0..2 {
            let before = favorited(&shell);
            shell.update(|view, cx| {
                view.state
                    .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                cx.notify();
            });
            shell.frame();
            shell.tap("mobile.page.more_btn");
            shell.advance(600);
            shell.tap("mobile.sheet.doc_action.favorite");
            assert_ne!(favorited(&shell), before);
            assert_eq!(messages(&shell), [toast(before)]);
            shell.advance(3_600);
        }
        assert!(messages(&shell).is_empty());
    }

    #[test]
    fn a_press_ends_on_any_release_and_a_held_finger_keeps_the_pill_past_its_deadline() {
        // A mouse press that leaves the pill and ends before the next frame still ends.
        let shell = Shell::new();
        shell.notify(Notification::info("Saved"));
        shell.advance(400);
        let (x, y) = shell.bounds("mobile.notify.pill").expect("the pill shows");
        let (out_x, out_y) = (x, 600.0);
        shell.mouse(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        shell.mouse(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(out_x), px(out_y)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
        shell.mouse(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(out_x), px(out_y)),
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        shell.frame();
        shell.update(|view, _| assert!(!view.state.notifications.is_pressed()));
        shell.advance(3_700);
        shell.update(|view, _| assert_eq!(view.state.notifications.active_count(), 0));

        // A finger on the pill holds it past its deadline until the touch ends or is cancelled.
        for end in [TouchPhase::Ended, TouchPhase::Cancelled] {
            let shell = Shell::new();
            shell.notify(Notification::info("Saved"));
            shell.advance(400);
            let pill = shell.bounds("mobile.notify.pill").expect("the pill shows");
            shell.touch(TouchPhase::Started, pill);
            shell.update(|view, _| {
                assert_eq!(
                    view.state.notifications.pressed_by(),
                    Some(PressSource::Touch),
                    "{end:?}"
                );
            });
            shell.advance(6_000);
            shell.update(|view, _| assert_eq!(view.state.notifications.active_count(), 1));
            shell.touch(end, pill);
            shell.update(|view, _| assert!(!view.state.notifications.is_pressed(), "{end:?}"));
            shell.advance(3_700);
            shell.update(|view, _| {
                assert_eq!(view.state.notifications.active_count(), 0, "{end:?}");
            });
        }
    }

    #[test]
    fn a_pill_that_leaves_never_repeats_the_snapshot_id_of_the_next_one() {
        let shell = Shell::new();
        shell.notify(Notification::info("First"));
        shell.advance(400);
        shell.notify(Notification::info("Second"));
        for step in [0, 50, 100, 150] {
            shell.advance(step);
            let (repeated, text) = shell
                .app
                .update(|cx| {
                    shell.view.update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let text = frame
                            .elements
                            .get("mobile.notify.pill")
                            .and_then(|e| e.text.clone());
                        (frame.repeated_ids().len(), text)
                    })
                })
                .unwrap();
            assert_eq!(repeated, 0, "{step}");
            assert_eq!(text.as_deref(), Some("Second"), "{step}");
        }
    }

    #[test]
    fn the_open_dialog_keeps_gestures_keys_and_presses_from_what_it_covers() {
        // A swipe down over the dialog never reaches the sheet under it.
        let shell = Shell::new();
        shell.update(|view, _| {
            view.state.open_sheet(MobileSheet::Notifications, 0.0);
            view.state.settle_animations(1_000.0);
        });
        shell.notify(Notification::info("Saved").message("Synced."));
        shell.advance(400);
        shell.tap("mobile.notify.pill");
        shell.advance(400);
        for (phase, y) in [
            (TouchPhase::Started, 300.0),
            (TouchPhase::Moved, 500.0),
            (TouchPhase::Moved, 760.0),
            (TouchPhase::Ended, 760.0),
        ] {
            shell.touch(phase, (195.0, y));
        }
        shell.advance(500);
        shell.update(|view, _| {
            assert_eq!(view.state.active_sheet, MobileSheet::Notifications);
            assert!(view.state.notifications.detail_id().is_some());
        });

        // Keys go to the dialog, not to the editor that had the focus, which gets it back.
        let shell = Shell::new();
        shell.update(|view, _| {
            view.state
                .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        });
        shell.advance(500);
        // Input goes through the window, never inside an update of the shell, as on a device.
        let in_window = |shell: &Shell, f: &dyn Fn(&mut ui::Window, &mut ui::App)| {
            shell
                .app
                .update(|cx| ui::AnyWindowHandle::from(shell.view).update(cx, |_, w, cx| f(w, cx)))
                .unwrap();
            shell.frame();
        };
        let editor = shell
            .app
            .update(|cx| {
                shell
                    .view
                    .update(cx, |view, _, _| view.page_editor().cloned())
            })
            .unwrap()
            .expect("the page editor");
        let focus_editor = |shell: &Shell| {
            in_window(shell, &|window, cx| {
                editor.update(cx, |editor, cx| editor.focus_editor(window, cx));
            });
        };
        let editor_state = |shell: &Shell| {
            shell
                .app
                .update(|cx| {
                    shell.view.update(cx, |view, window, cx| {
                        let editor = view.page_editor().cloned().expect("the page editor");
                        let editor = editor.read(cx);
                        (
                            editor.editor_input_is_focused(window),
                            editor.local_commits(),
                        )
                    })
                })
                .unwrap()
        };
        focus_editor(&shell);
        let (focused, commits) = editor_state(&shell);
        assert!(focused);
        shell.notify(Notification::info("Saved").message("Synced."));
        shell.advance(400);
        shell.tap("mobile.notify.pill");
        assert!(!editor_state(&shell).0);
        in_window(&shell, &|window, cx| {
            for key in ["x", "y", "backspace"] {
                window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
            }
        });
        assert_eq!(editor_state(&shell), (false, commits));
        let outcome = shell.update(|view, cx| {
            let now = view.now_ms(cx);
            MobileBackCoordinator::handle_back(&mut view.state, now)
        });
        assert_eq!(outcome, BackOutcome::ClosedNotificationDetail);
        shell.advance(500);
        assert_eq!(editor_state(&shell), (true, commits));

        // While the dialog closes, a press on the tab bar under it does nothing.
        let shell = Shell::new();
        let tab = shell
            .bounds("mobile.tab.explorer")
            .expect("the tab bar shows");
        shell.notify(Notification::info("Saved").message("Synced."));
        shell.advance(400);
        shell.tap("mobile.notify.pill");
        shell.advance(400);
        shell.update(|view, cx| {
            let now = view.now_ms(cx);
            MobileBackCoordinator::handle_back(&mut view.state, now);
        });
        shell.advance(50);
        assert!(shell.bounds("mobile.notify.detail").is_none());
        let tab_before = shell.update(|view, _| view.state.active_tab);
        for input in [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(tab.0), px(tab.1)),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(tab.0), px(tab.1)),
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
        ] {
            shell.mouse(input);
        }
        shell.frame();
        shell.update(|view, _| assert_eq!(view.state.active_tab, tab_before));
        shell.advance(500);
        shell.tap("mobile.tab.explorer");
        shell.update(|view, _| assert_ne!(view.state.active_tab, tab_before));
    }

    #[test]
    fn a_notice_after_an_idle_while_shows_at_the_time_of_its_action() {
        let shell = Shell::new();
        let start = shell.update(|view, cx| view.now_ms(cx));
        // No frame reads the clock while the shell stays idle.
        shell.platform.advance_clock(Duration::from_millis(6_000));
        shell.update(|view, _| {
            let ws = view.state.active_workspace_id().to_string();
            assert!(view.set_doc_primary_mode_action(
                &ws,
                "doc-arch",
                DocMode::Edgeless,
                start + 6_000.0
            ));
        });
        shell.advance(400);
        assert!(shell.bounds("mobile.notify.pill").is_some());
    }

    fn note_display_mode(
        editor: &playground::PlaygroundView,
    ) -> blocksuite_playground_doc::read::NoteDisplayMode {
        match &editor
            .page_snapshot()
            .expect("page snapshot")
            .block("note-root")
            .expect("note-root")
            .content
        {
            blocksuite_playground_doc::read::BlockContent::Note { display_mode, .. } => {
                *display_mode
            }
            other => panic!("expected Note block, got {other:?}"),
        }
    }

    fn setup_edgeless_doc_and_toggle_note(
        shell: &Shell,
    ) -> (
        ui::Entity<playground::PlaygroundView>,
        blocksuite_playground_doc::read::NoteDisplayMode,
    ) {
        shell.update(|view, _| {
            view.state.settings.enable_mobile_edgeless_editing = true;
            view.state
                .set_page_view_mode("doc-arch", DocMode::Edgeless, 0.0);
            view.state
                .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        });
        shell.advance(400);
        let editor = shell
            .app
            .update(|cx| {
                shell
                    .view
                    .update(cx, |view, _, _| view.page_editor().cloned())
            })
            .unwrap()
            .expect("the page editor");
        let before = shell.app.update(|cx| {
            editor.update(cx, |pv, cx| {
                let before = note_display_mode(pv);
                pv.edgeless_set_selection(["note-root".to_owned()], cx);
                pv.apply_edgeless_element_action(
                    playground::edgeless::EdgelessElementAction::ToggleNoteDisplayMode,
                    cx,
                );
                assert_ne!(note_display_mode(pv), before);
                before
            })
        });
        shell.advance(400);
        (editor, before)
    }

    #[test]
    fn editor_undo_notice_undoes_active_document_and_dismisses() {
        let shell = Shell::new();
        let (editor, before) = setup_edgeless_doc_and_toggle_note(&shell);

        assert!(shell.bounds("mobile.notify.pill").is_some());
        shell.update(|view, _| assert_eq!(view.state.notifications.active_count(), 1));

        shell.tap("mobile.notify.pill");
        shell.advance(400);
        assert!(shell.bounds("mobile.notify.detail").is_some());
        assert!(shell.bounds("mobile.notify.detail.action.undo").is_some());
        assert!(
            shell
                .bounds("mobile.notify.detail.action.view-in-toc")
                .is_none()
        );

        shell.tap("mobile.notify.detail.action.undo");
        shell.advance(400);

        shell.update(|view, cx| {
            assert_eq!(view.state.notifications.active_count(), 0);
            assert_eq!(note_display_mode(editor.read(cx)), before);
        });
        assert!(shell.bounds("mobile.notify.detail").is_none());
        assert!(shell.bounds("mobile.notify.pill").is_none());
    }

    #[test]
    fn leaving_page_or_switching_doc_dismisses_editor_undo_notice() {
        for case in ["switch doc", "leave page"] {
            let shell = Shell::new();
            let (editor, before) = setup_edgeless_doc_and_toggle_note(&shell);
            let toggled = shell
                .app
                .update(|cx| editor.read_with(cx, |pv, _| note_display_mode(pv)));
            assert_ne!(toggled, before, "{case}");
            assert!(shell.bounds("mobile.notify.pill").is_some(), "{case}");

            shell.update(|view, _| match case {
                "switch doc" => {
                    view.state
                        .open_doc("doc-sync", Origin::Direct(DirectKind::Home));
                }
                "leave page" => {
                    view.state.navigate_target(
                        affine_client::NavTarget::Home,
                        Origin::Direct(DirectKind::Home),
                    );
                }
                _ => unreachable!(),
            });
            shell.advance(400);

            shell.update(|view, _| {
                assert_eq!(view.state.notifications.active_count(), 0, "{case}");
            });
            assert!(shell.bounds("mobile.notify.pill").is_none(), "{case}");
            if case == "leave page" {
                shell.app.update(|cx| {
                    assert_eq!(
                        note_display_mode(editor.read(cx)),
                        toggled,
                        "{case}: leaving page must not undo the document"
                    );
                });
            }
        }
    }

    #[test]
    fn public_reader_dismisses_open_editor_undo_detail_without_reviving() {
        let shell = Shell::new();
        let (editor, before) = setup_edgeless_doc_and_toggle_note(&shell);

        shell.tap("mobile.notify.pill");
        shell.advance(400);
        assert!(shell.bounds("mobile.notify.detail").is_some());

        shell.update(|view, cx| {
            view.open_public_doc(
                affine_client::remote::PublicDocAddress {
                    origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                    workspace_id: "ws-public".into(),
                    doc_id: "doc-public".into(),
                },
                cx,
            );
        });
        shell.frame();
        shell.update(|view, _| view.close_public_doc());
        shell.advance(400);

        shell.update(|view, cx| {
            assert_eq!(view.state.notifications.active_count(), 0);
            assert!(view.notices.callbacks.is_empty());
            assert!(view.notices.editor_undo.is_none());
            assert_ne!(note_display_mode(editor.read(cx)), before);
        });
        assert!(shell.bounds("mobile.notify.detail").is_none());
        assert!(shell.bounds("mobile.notify.pill").is_none());
    }

    #[test]
    fn edgeless_write_gate_and_cloud_fence_block_stale_editor_undo_without_frame() {
        for case in ["edgeless disabled", "cloud write fence"] {
            let shell = Shell::new();
            let (editor, before) = setup_edgeless_doc_and_toggle_note(&shell);

            shell.app.update(|cx| {
                shell
                    .view
                    .update(cx, |view, window, cx| {
                        let id = view
                            .notices
                            .editor_undo
                            .as_ref()
                            .expect("active editor undo")
                            .id;
                        match case {
                            "edgeless disabled" => {
                                view.state.settings.enable_mobile_edgeless_editing = false;
                            }
                            "cloud write fence" => {
                                view.state.cloud.local_write_fenced_ws_id =
                                    Some(view.state.active_workspace_id().to_owned());
                            }
                            _ => unreachable!(),
                        }
                        // Dispatch directly before any frame refreshes editor gates.
                        view.handle_notice_event(
                            MobileNotificationEvent::Action(id, "undo"),
                            window,
                            cx,
                        );
                        assert_ne!(
                            note_display_mode(editor.read(cx)),
                            before,
                            "{case}: stale undo must not mutate the document"
                        );
                    })
                    .unwrap();
            });
        }
    }
}

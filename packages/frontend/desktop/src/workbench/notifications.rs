//! Desktop shell integration for [`ui_kit::notification`].
//!
//! `DesktopShellView` owns [`DesktopNotificationHost`] directly, advances deadlines and close
//! hooks at the start of `render`, schedules a single wakeup timer from the `next_wakeup_ms` of
//! the card stack and the line toasts, and mounts [`DesktopNotificationLayer`] and
//! [`LineToastLayer`] with read-only state access.
//!
//! Note: desktop does not currently expose a browser `visibilitychange` signal, so
//! `set_window_hidden` is intentionally not wired to `Window::is_window_active()`.

use std::{borrow::Cow, cell::Cell, collections::HashMap, rc::Rc, time::Duration};

use affine_store::{directory::DocMode, workspace_db::FavoriteRef};
use playground::{HostNotice, NOTICE_ACTION_VIEW_IN_TOC, PlaygroundView};
use ui::{
    App, Context, Direction, Entity, IntoElement, KeyDownEvent, SharedString, Task, WeakEntity,
    Window,
};
use ui_kit::notification::{
    ClosedNotice, DesktopNotificationEvent, DesktopNotificationLayer, DesktopNotificationState,
    LineToastLayer, LineToastPalette, LineToastState, Notification, NotificationAction,
    NotificationCheck, NotificationId, NotificationPalette,
};
use ui_tokens::{Rgba, ThemeMode};

use crate::{motion, split_view::PaneId, theme_color, theme_shadow, theme_tokens_for};

use super::DesktopShellView;

const EDITOR_UNDO_ACTION: &str = "undo";

fn open_outline_for_notice_pane(
    pane: Option<PaneId>,
    workspace: &str,
    shell: &mut DesktopShellView,
    window: &Window,
    cx: &App,
) {
    if let Some(pane) = pane
        && shell.state.store.active_workspace().id == workspace
        && !shell.workbench_input_blocked(window, cx)
        && let Some(index) = shell.state.split.panes.iter().position(|p| p.id == pane)
    {
        shell.state.split.focus_pane(index);
        shell.state.inspector_tab = Some(crate::DocInspectorTab::Outline);
    }
}

fn deliver_editor_notice(
    event: HostNotice,
    pane: Option<PaneId>,
    workspace: &Rc<str>,
    editor: &WeakEntity<PlaygroundView>,
    active: &Rc<Cell<Option<(playground::UndoNotice, NotificationId)>>>,
    shell: &mut DesktopShellView,
    cx: &mut Context<DesktopShellView>,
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
            if pane.is_none() {
                notification
                    .actions
                    .retain(|action| action.key != NOTICE_ACTION_VIEW_IN_TOC);
            }
            let has_toc = notification
                .actions
                .iter()
                .any(|action| action.key == NOTICE_ACTION_VIEW_IN_TOC);
            let id = shell.notify(notification, cx);
            if has_toc {
                let workspace = workspace.clone();
                shell.set_notification_callbacks(
                    id,
                    NotificationCallbacks {
                        on_action: Some(Box::new(move |key, shell, window, cx| {
                            if key == NOTICE_ACTION_VIEW_IN_TOC {
                                open_outline_for_notice_pane(pane, &workspace, shell, window, cx);
                            }
                        })),
                        ..Default::default()
                    },
                );
            }
        }
        HostNotice::Show {
            mut notification,
            undo: Some(undo),
        } => {
            if !editor.upgrade().is_some_and(|view| {
                writable_notice_editor(shell, pane, workspace, &view, cx)
                    && view.read(cx).can_undo_host_notice(undo)
            }) {
                return;
            }
            if pane.is_none() {
                notification
                    .actions
                    .retain(|action| action.key != NOTICE_ACTION_VIEW_IN_TOC);
            }
            let label = affine_i18n::Key::SettingsGeneralShortcutUndo.t(shell.state.locale());
            notification
                .actions
                .insert(0, NotificationAction::new(EDITOR_UNDO_ACTION, label));
            let id = shell.notify(notification, cx);
            active.set(Some((undo, id)));
            let (editor, workspace, active) = (editor.clone(), workspace.clone(), active.clone());
            shell.set_notification_callbacks(
                id,
                NotificationCallbacks {
                    on_close: Some(Box::new(move |closed, _, _| {
                        if active.get() == Some((undo, closed.id)) {
                            active.set(None);
                        }
                    })),
                    on_action: Some(Box::new(move |key, shell, window, cx| {
                        if key == NOTICE_ACTION_VIEW_IN_TOC {
                            open_outline_for_notice_pane(pane, &workspace, shell, window, cx);
                            return;
                        }
                        if key != EDITOR_UNDO_ACTION {
                            return;
                        }
                        let Some(view) = editor.upgrade() else { return };
                        if writable_notice_editor(shell, pane, &workspace, &view, cx) {
                            let _ =
                                view.update(cx, |view, cx| view.undo_host_notice(undo, window, cx));
                        }
                    })),
                    ..Default::default()
                },
            );
        }
    }
}

/// Host-owned desktop notification state, deduplicated single wakeup task, and callback map.
#[derive(Default)]
pub(crate) struct DesktopNotificationHost {
    pub(crate) state: DesktopNotificationState,
    pub(crate) line_toasts: LineToastState,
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
    pub on_action: Option<
        Box<
            dyn Fn(
                &'static str,
                &mut DesktopShellView,
                &mut Window,
                &mut Context<DesktopShellView>,
            ),
        >,
    >,
    pub on_check: Option<Box<dyn Fn(bool, &mut DesktopShellView, &mut Context<DesktopShellView>)>>,
}

pub(crate) fn bind_editor_notices(
    view: &mut PlaygroundView,
    pane: Option<PaneId>,
    workspace: &str,
    shell: WeakEntity<DesktopShellView>,
    cx: &mut Context<PlaygroundView>,
) {
    let editor = cx.weak_entity();
    let workspace: Rc<str> = workspace.into();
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
                    deliver_editor_notice(event, pane, &workspace, &editor, &active, shell, cx);
                });
            });
        }),
        cx,
    );
}

fn writable_notice_editor(
    shell: &DesktopShellView,
    pane: Option<PaneId>,
    workspace: &str,
    editor: &Entity<PlaygroundView>,
    cx: &App,
) -> bool {
    if shell.state.store.active_workspace().id != workspace {
        return false;
    }
    let Some(doc_id) = editor.read(cx).active_page_id() else {
        return false;
    };
    if let Some(pane) = pane {
        shell.live_pane(pane).is_some_and(|live| {
            live.editor_id == editor.entity_id() && live.scope.doc_id == doc_id && !live.readonly
        })
    } else {
        shell.editor_host().peek_entity().as_ref() == Some(editor)
            && shell.state.peek_view.doc_id.as_deref() == Some(doc_id)
            && shell.can_edit_doc(doc_id)
    }
}

impl DesktopShellView {
    fn dismiss_notification(&mut self, id: NotificationId, cx: &mut Context<Self>) {
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        if self.notifications.state.dismiss(id, now, policy) {
            self.schedule_notification_wakeup(now, policy, cx);
            cx.notify();
        }
    }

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

    /// Show the localized default-mode change success notification card.
    pub(crate) fn notify_default_mode_changed(
        &mut self,
        mode: DocMode,
        cx: &mut Context<Self>,
    ) -> NotificationId {
        let locale = self.state.locale();
        let message = match mode {
            DocMode::Edgeless => affine_i18n::Key::DocDefaultModeNotifyEdgelessMessage.t(locale),
            DocMode::Page => affine_i18n::Key::DocDefaultModeNotifyPageMessage.t(locale),
        };
        self.notify(
            Notification::success(affine_i18n::Key::DocDefaultModeNotifyTitle.t(locale))
                .message(message),
            cx,
        )
    }

    /// Show the localized sidebar folder deletion success notification card.
    pub(crate) fn notify_folder_deleted(
        &mut self,
        folder_name: &str,
        cx: &mut Context<Self>,
    ) -> NotificationId {
        let locale = self.state.locale();
        let display_name = if folder_name.is_empty() {
            affine_i18n::Key::ShellWorkbenchUntitled.t(locale)
        } else {
            folder_name
        };
        let title = affine_i18n::desktop_sidebar_delete_folder_notify_title(locale, &display_name);
        let message = affine_i18n::Key::DesktopSidebarDeleteFolderNotifyMessage.t(locale);
        self.notify(Notification::success(title).message(message), cx)
    }

    /// Show the localized "Copied as Markdown" success notification card.
    pub(crate) fn notify_export_copied_markdown(
        &mut self,
        cx: &mut Context<Self>,
    ) -> NotificationId {
        let title = affine_i18n::Key::DocExportCopiedAsMarkdown.t(self.state.locale());
        self.notify_success(title, cx)
    }

    /// Show the localized export success notification card.
    pub(crate) fn notify_export_success(&mut self, cx: &mut Context<Self>) -> NotificationId {
        let locale = self.state.locale();
        self.notify(
            Notification::success(affine_i18n::Key::DocExportSuccessTitle.t(locale))
                .message(affine_i18n::Key::DocExportSuccessMessage.t(locale)),
            cx,
        )
    }

    /// Show the localized export failure notification card.
    pub(crate) fn notify_export_error(&mut self, cx: &mut Context<Self>) -> NotificationId {
        let locale = self.state.locale();
        self.notify(
            Notification::error(affine_i18n::Key::DocExportErrorTitle.t(locale))
                .message(affine_i18n::Key::DocExportErrorMessage.t(locale)),
            cx,
        )
    }

    /// Show the localized enable-cloud failure notification card.
    pub(crate) fn notify_enable_cloud_failed(&mut self, cx: &mut Context<Self>) -> NotificationId {
        let title = affine_i18n::Key::CloudEnableCloudFailed.t(self.state.locale());
        self.notify(Notification::error(title), cx)
    }

    /// Show the localized workspace removal success notification card.
    pub(crate) fn notify_workspace_removed(&mut self, cx: &mut Context<Self>) -> NotificationId {
        let title = affine_i18n::Key::DesktopWorkspaceDeletedSuccess.t(self.state.locale());
        self.notify_success(title, cx)
    }

    /// Show the localized workspace removal failure notification card.
    pub(crate) fn notify_workspace_remove_failed(
        &mut self,
        cx: &mut Context<Self>,
    ) -> NotificationId {
        let title = affine_i18n::Key::DesktopWorkspaceDeletedFailed.t(self.state.locale());
        self.notify(Notification::error(title), cx)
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

    /// Show a line toast, the desktop form of the `0.27.5` `toast(message)`.
    pub fn show_line_toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        self.notifications.line_toasts.show(message, now, policy);
        self.schedule_notification_wakeup(now, policy, cx);
        cx.notify();
    }

    /// Toggle the favorite of `target` and show the line toast of the `0.27.5` `useFavorite`.
    pub(crate) fn toggle_favorite_with_toast(
        &mut self,
        target: &FavoriteRef,
        cx: &mut Context<Self>,
    ) {
        let favorite = self.state.store.is_favorite(target);
        if self.state.store.toggle_favorite_target(target) == favorite {
            return;
        }
        let key = if favorite {
            affine_i18n::Key::ShellToastRemovedFromFavorites
        } else {
            affine_i18n::Key::ShellToastAddedToFavorites
        };
        self.show_line_toast(key.t(self.state.locale()), cx);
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
            && self.notifications.line_toasts.is_empty()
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
        self.notifications.line_toasts.advance(now);
        motion::drive_frame_if_active(
            self.notifications.state.is_animating(now, policy)
                || self.notifications.line_toasts.is_animating(now),
            window,
        );
        self.schedule_notification_wakeup(now, policy, cx);
    }

    pub(super) fn render_notification_layer(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let now = motion::now_ms(cx);
        let policy = motion::policy(cx);
        let palette = notification_palette_for(self.state.theme);
        let weak = cx.weak_entity();
        DesktopNotificationLayer::new(&self.notifications.state, palette, now, policy)
            .direction(Direction::Ltr)
            .snapshot_prefix(
                ui::snap_id!("desktop.notify.card."),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .on_event(move |event, window, app| {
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
                    shell.handle_notification_event(event, window, cx);
                });
            })
    }

    pub(super) fn render_line_toast_layer(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = theme_tokens_for(self.state.theme);
        let palette = LineToastPalette {
            background: theme_color(t, "--affine-tooltip", t.text_primary),
            foreground: theme_color(t, "--affine-white", Rgba::new(255, 255, 255, 255)),
            shadow: theme_shadow(self.state.theme, "--affine-float-button-shadow"),
        };
        LineToastLayer::new(&self.notifications.line_toasts, palette, motion::now_ms(cx)).snapshot(
            ui::snap_id!("desktop.line_toast"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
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
        window: &mut Window,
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
                            on_action(action_key, self, window, cx);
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
        let wait_ms = [
            self.notifications.state.next_wakeup_ms(now, policy),
            self.notifications.line_toasts.next_wakeup_ms(now),
        ]
        .into_iter()
        .flatten()
        .min_by(f64::total_cmp);
        let Some(wait_ms) = wait_ms else {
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
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };
    use playground::{
        HostNotice, NOTICE_ACTION_VIEW_IN_TOC, PlaygroundView, edgeless::EdgelessElementAction,
    };
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, Modifiers, MouseButton, MouseDownEvent,
        MouseUpEvent, PlatformInput, WindowBounds, WindowOptions, point, px, size,
    };
    use ui_kit::{
        MotionPolicy,
        notification::{CloseCause, DesktopNotificationEvent, Notification, NotificationAction},
    };
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, DesktopShellView, register_desktop_fonts, set_desktop_motion_policy,
    };

    use super::{NotificationCallbacks, deliver_editor_notice};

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

    fn frame_references(view: &PlaygroundView) -> usize {
        view.page_snapshot()
            .and_then(|page| page.block("note-board"))
            .map_or(0, |note| {
                note.children.iter().filter(|block| {
                    matches!(&block.content, BlockContent::SurfaceRef { reference, .. } if reference == "frame-workbench")
                }).count()
            })
    }

    fn insert_frame(view: &mut PlaygroundView, cx: &mut ui::Context<PlaygroundView>) {
        view.edgeless_set_selection(["frame-workbench".to_owned()], cx);
        view.apply_edgeless_element_action(EdgelessElementAction::InsertFrameIntoPage, cx);
    }

    fn edit_board(view: &mut PlaygroundView, cx: &mut ui::Context<PlaygroundView>) {
        view.edit_page(cx, |page| {
            page.add_block(
                "new-edit",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Keep this edit".into(),
                },
                Some("note-board"),
                None,
                0,
            )
        })
        .unwrap();
    }

    #[test]
    fn editor_undo_notice_restores_or_closes_after_history_and_document_changes() {
        for (change, references_after, active_after) in [
            ("click", 0, 0),
            ("edit", 1, 0),
            ("stale click", 1, 0),
            ("undo", 0, 0),
            ("empty redo", 1, 1),
            ("clear", 1, 0),
            ("sync", 1, 0),
            ("render sync", 1, 0),
            ("navigate", 0, 0),
            ("leave page", 1, 0),
            ("split edit", 1, 0),
            ("insert again", 2, 1),
        ] {
            let (_platform, app, handle, headless) = start_test_shell(MotionPolicy::INSTANT);
            app.update(|app| {
                handle
                    .update(app, |shell, _, cx| {
                        shell.state.open_doc_in_active_pane("doc-board");
                        if change == "split edit" {
                            shell.state.open_split_edgeless_for_active_doc();
                        }
                        cx.notify();
                    })
                    .unwrap();
            });
            headless.request_frame();
            let editor = app.update(|app| {
                handle
                    .update(app, |shell, _, cx| {
                        let editor = shell
                            .editor_host()
                            .pane_entity(shell.state.split.panes[0].id)
                            .unwrap();
                        editor.update(cx, |view, cx| {
                            assert_eq!(frame_references(view), 0, "{change}");
                            insert_frame(view, cx);
                            assert_eq!(frame_references(view), 1, "{change}");
                        });
                        assert_eq!(shell.notification_state().active_count(), 0, "{change}");
                        editor
                    })
                    .unwrap()
            });
            headless.request_frame();
            let (id, center) = app.update(|app| {
                handle
                    .update(app, |shell, window, cx| {
                        let entries = shell
                            .notification_state()
                            .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                        assert_eq!(entries.len(), 1, "{change}");
                        assert_eq!(entries[0].notification.actions[0].label.as_ref(), "Undo");
                        let bounds =
                            window.frame_snapshot().elements["desktop.notify.card.0"].bounds;
                        (
                            entries[0].id,
                            point(
                                px(bounds.x + bounds.width - 44.0),
                                px(bounds.y + bounds.height - 31.0),
                            ),
                        )
                    })
                    .unwrap()
            });

            if change == "click" {
                headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
                headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }));
            } else {
                app.update(|app| {
                    handle
                        .update(app, |shell, window, cx| {
                            match change {
                                "edit" | "stale click" => {
                                    editor.update(cx, edit_board);
                                    if change == "stale click" {
                                        // The click reaches the card before the editor's dismissal.
                                        assert_eq!(shell.notification_state().active_count(), 1);
                                        shell.handle_notification_event(
                                            DesktopNotificationEvent::Action(id, "undo"),
                                            window,
                                            cx,
                                        );
                                    }
                                }
                                "undo" | "empty redo" => editor.update(cx, |view, cx| {
                                    view.history(change == "empty redo", window, cx).unwrap();
                                }),
                                "split edit" => {
                                    let right = shell
                                        .editor_host()
                                        .pane_entity(shell.state.split.panes[1].id)
                                        .unwrap();
                                    assert_ne!(right, editor);
                                    assert_eq!(frame_references(right.read(cx)), 1);
                                    right.update(cx, edit_board);
                                }
                                "insert again" => editor.update(cx, insert_frame),
                                "clear" => editor.update(cx, |view, cx| {
                                    view.edit_document(cx, |doc| {
                                        let page = doc.workspace.page_mut("doc-board").unwrap();
                                        let history = page.undo_stack_id();
                                        page.inner_mut()
                                            .clear_stack_history(history, true, true)
                                            .unwrap();
                                    });
                                }),
                                "sync" | "render sync" => {
                                    shell
                                        .state
                                        .store
                                        .append_paragraph("doc-board", "Another replica edit", 10)
                                        .unwrap();
                                    if change == "sync" {
                                        shell.sync_editors(cx);
                                    } else {
                                        cx.notify();
                                    }
                                    assert_eq!(
                                        shell.notification_state().active_count(),
                                        1,
                                        "Dismiss must be deferred during sync"
                                    );
                                }
                                "navigate" => {
                                    shell.state.open_doc_in_active_pane("doc-sync");
                                    cx.notify();
                                }
                                "leave page" => {
                                    shell
                                        .state
                                        .navigate_active_pane(crate::DesktopRoute::AllDocs);
                                    cx.notify();
                                }
                                _ => unreachable!(),
                            }
                        })
                        .unwrap();
                });
            }
            headless.request_frame();
            app.update(|app| {
                handle
                    .update(app, |shell, window, cx| {
                        assert_eq!(
                            shell.notification_state().active_count(),
                            active_after,
                            "{change}"
                        );
                        assert_eq!(
                            frame_references(editor.read(cx)),
                            references_after,
                            "{change}"
                        );
                        if change == "empty redo" {
                            let entries = shell
                                .notification_state()
                                .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                            assert_eq!(entries[0].id, id);
                            return;
                        }
                        let commits = editor.read(cx).local_commits();
                        shell.handle_notification_event(
                            DesktopNotificationEvent::Action(id, "undo"),
                            window,
                            cx,
                        );
                        assert_eq!(editor.read(cx).local_commits(), commits, "{change}");
                        assert_eq!(
                            frame_references(editor.read(cx)),
                            references_after,
                            "{change}"
                        );
                        if change == "insert again" {
                            let entries = shell
                                .notification_state()
                                .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                            let next = entries[0].id;
                            assert_ne!(next, id);
                            shell.handle_notification_event(
                                DesktopNotificationEvent::Action(next, "undo"),
                                window,
                                cx,
                            );
                            assert_eq!(frame_references(editor.read(cx)), 1);
                            assert_eq!(shell.notification_state().active_count(), 0);
                        }
                        if matches!(change, "edit" | "stale click" | "split edit") {
                            assert!(
                                editor
                                    .read(cx)
                                    .page_snapshot()
                                    .unwrap()
                                    .block("new-edit")
                                    .is_some()
                            );
                        }
                    })
                    .unwrap();
            });
        }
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
                        window,
                        cx,
                    );
                    assert!(view.hide_split_folder_warning);
                    assert!(view.show_split_folder_warning(cx).is_none());

                    // Unchecking before dismissal re-enables the warning.
                    view.handle_notification_event(
                        ui_kit::notification::DesktopNotificationEvent::ToggleCheck(first_id),
                        window,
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

    #[test]
    fn desktop_action_notifications_use_expected_tones_and_locales() {
        use affine_store::directory::DocMode;
        use ui_kit::notification::Tone;

        let (_platform, app, handle, window) = start_test_shell(MotionPolicy::INSTANT);
        for (
            lang,
            default_title,
            edgeless_msg,
            page_msg,
            folder_title,
            folder_msg,
            copied_md,
            export_ok_title,
            export_ok_msg,
            export_err_title,
            export_err_msg,
            enable_cloud_err,
            ws_removed_ok,
            ws_removed_err,
        ) in [
            (
                "en",
                "Default mode has changed",
                "The default mode for this document has been changed to Edgeless mode",
                "The default mode for this document has been changed to Page mode",
                "Delete Projects",
                "Delete the folder will not delete any docs, tags, or collections.",
                "Copied as Markdown",
                "Exported successfully",
                "Please open the download folder to check.",
                "Export failed due to an unexpected error",
                "Please try it again later.",
                "Failed to turn on AFFiNE Sync. Please try again.",
                "Successfully deleted",
                "Failed to delete workspace",
            ),
            (
                "zh-Hans",
                "默认模式已更改",
                "该文档的默认模式已更改为无界模式",
                "该文档的默认模式已更改为页面模式",
                "删除 Projects",
                "删除文件夹不会删除任何文档、标签或精选。",
                "已复制为 Markdown",
                "导出成功",
                "请打开下载文件夹以查看。",
                "未知错误引发导出失败",
                "请稍后再试。",
                "开启 AFFiNE 同步失败，请稍后重试。",
                "成功删除",
                "删除工作区失败",
            ),
        ] {
            let checks: Vec<(
                Tone,
                &str,
                Option<&str>,
                Box<dyn FnOnce(&mut DesktopShellView, &mut ui::Context<DesktopShellView>)>,
            )> = vec![
                (
                    Tone::Success,
                    default_title,
                    Some(edgeless_msg),
                    Box::new(|v, cx| {
                        v.notify_default_mode_changed(DocMode::Edgeless, cx);
                    }),
                ),
                (
                    Tone::Success,
                    default_title,
                    Some(page_msg),
                    Box::new(|v, cx| {
                        v.notify_default_mode_changed(DocMode::Page, cx);
                    }),
                ),
                (
                    Tone::Success,
                    folder_title,
                    Some(folder_msg),
                    Box::new(|v, cx| {
                        v.notify_folder_deleted("Projects", cx);
                    }),
                ),
                (
                    Tone::Success,
                    copied_md,
                    None,
                    Box::new(|v, cx| {
                        v.notify_export_copied_markdown(cx);
                    }),
                ),
                (
                    Tone::Success,
                    export_ok_title,
                    Some(export_ok_msg),
                    Box::new(|v, cx| {
                        v.notify_export_success(cx);
                    }),
                ),
                (
                    Tone::Error,
                    export_err_title,
                    Some(export_err_msg),
                    Box::new(|v, cx| {
                        v.notify_export_error(cx);
                    }),
                ),
                (
                    Tone::Error,
                    enable_cloud_err,
                    None,
                    Box::new(|v, cx| {
                        v.notify_enable_cloud_failed(cx);
                    }),
                ),
                (
                    Tone::Success,
                    ws_removed_ok,
                    None,
                    Box::new(|v, cx| {
                        v.notify_workspace_removed(cx);
                    }),
                ),
                (
                    Tone::Error,
                    ws_removed_err,
                    None,
                    Box::new(|v, cx| {
                        v.notify_workspace_remove_failed(cx);
                    }),
                ),
            ];
            for (expected_tone, expected_title, expected_msg, emit) in checks {
                app.update(|cx| {
                    handle
                        .update(cx, |view, _, cx| {
                            view.state.display_language = lang.to_owned();
                            emit(view, cx);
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
                            assert_eq!(entries[0].notification.tone, expected_tone);
                            assert_eq!(entries[0].notification.title.as_ref(), expected_title);
                            assert_eq!(entries[0].notification.message.as_deref(), expected_msg);
                        })
                        .unwrap();
                });
            }
        }
    }

    #[test]
    fn default_mode_switch_and_copy_markdown_emit_notification_cards() {
        let (platform, app, handle, window) = start_test_shell(MotionPolicy::INSTANT);
        let frame = || {
            window.request_frame();
            platform.run_until_parked();
        };
        let click = |id: &str| {
            let center = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let b = window.frame_snapshot().elements[id].bounds;
                        point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                    })
                    .unwrap()
            });
            window.simulate_click(center);
            frame();
        };

        frame();
        click("desktop.topbar.more");
        click("desktop.header.menu.switch_mode");
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let entries = view
                        .notification_state()
                        .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                    assert_eq!(
                        entries[0].notification.title.as_ref(),
                        "Default mode has changed"
                    );
                    assert_eq!(
                        entries[0].notification.message.as_deref(),
                        Some(
                            "The default mode for this document has been changed to Edgeless mode"
                        )
                    );
                })
                .unwrap();
        });

        click("desktop.topbar.more");
        click("desktop.header.menu.export");
        click("desktop.header.export.copy_markdown");
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let entries = view
                        .notification_state()
                        .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                    assert_eq!(entries[0].notification.title.as_ref(), "Copied as Markdown");
                    assert_eq!(entries[0].notification.message.as_deref(), None);
                })
                .unwrap();
        });
    }

    #[test]
    fn editor_note_display_mode_notice_opens_outline_and_undoes() {
        let (_platform, app, handle, headless) = start_test_shell(MotionPolicy::INSTANT);
        app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    shell.state.open_doc_in_active_pane("doc-board");
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        let editor = app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    let editor = shell
                        .editor_host()
                        .pane_entity(shell.state.split.panes[0].id)
                        .unwrap();
                    editor.update(cx, |view, cx| {
                        view.edgeless_set_selection(["note-board".to_owned()], cx);
                        view.apply_edgeless_element_action(
                            EdgelessElementAction::ToggleNoteDisplayMode,
                            cx,
                        );
                    });
                    editor
                })
                .unwrap()
        });
        headless.request_frame();
        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let entries = shell
                        .notification_state()
                        .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                    assert_eq!(entries.len(), 1);
                    assert_eq!(
                        entries[0].notification.title.as_ref(),
                        "Note removed from Page Mode"
                    );
                    assert_eq!(entries[0].notification.actions.len(), 2);
                    assert_eq!(entries[0].notification.actions[0].key, "undo");
                    assert_eq!(
                        entries[0].notification.actions[1].key,
                        NOTICE_ACTION_VIEW_IN_TOC
                    );

                    shell.handle_notification_event(
                        DesktopNotificationEvent::Action(entries[0].id, NOTICE_ACTION_VIEW_IN_TOC),
                        window,
                        cx,
                    );
                    assert_eq!(
                        shell.state.inspector_tab,
                        Some(crate::DocInspectorTab::Outline)
                    );
                })
                .unwrap();
        });
        headless.request_frame();
        app.update(|app| {
            handle
                .update(app, |_shell, _, cx| {
                    editor.update(cx, |view, cx| {
                        view.edgeless_set_selection(["note-board".to_owned()], cx);
                        view.apply_edgeless_element_action(
                            EdgelessElementAction::ToggleNoteDisplayMode,
                            cx,
                        );
                    });
                })
                .unwrap();
        });
        headless.request_frame();
        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let entries = shell
                        .notification_state()
                        .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                    assert_eq!(entries.len(), 1);
                    assert_eq!(
                        entries[0].notification.title.as_ref(),
                        "Note displayed in Page Mode"
                    );
                    shell.handle_notification_event(
                        DesktopNotificationEvent::Action(entries[0].id, "undo"),
                        window,
                        cx,
                    );
                    assert_eq!(shell.notification_state().active_count(), 0);
                })
                .unwrap();
        });
        app.update(|app| {
            editor.read_with(app, |view, _| {
                assert!(matches!(
                    view.page_snapshot()
                        .unwrap()
                        .block("note-board")
                        .unwrap()
                        .content,
                    BlockContent::Note {
                        display_mode:
                            blocksuite_playground_doc::read::NoteDisplayMode::EdgelessOnly,
                        ..
                    }
                ));
            });
        });
    }

    #[test]
    fn editor_notice_without_undo_still_opens_outline_on_view_in_toc() {
        let (_platform, app, handle, headless) = start_test_shell(MotionPolicy::INSTANT);
        app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    shell.state.open_doc_in_active_pane("doc-board");
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let pane_id = shell.state.split.panes[0].id;
                    let workspace: Rc<str> =
                        shell.state.store.active_workspace().id.as_str().into();
                    let editor = shell
                        .editor_host()
                        .pane_entity(pane_id)
                        .unwrap()
                        .downgrade();
                    let active = Rc::new(Cell::new(None));
                    let notification = Notification::success("Note removed from Page Mode")
                        .message("Content removed from your page.")
                        .action(NotificationAction::new(
                            NOTICE_ACTION_VIEW_IN_TOC,
                            "View in Toc",
                        ));
                    deliver_editor_notice(
                        HostNotice::Show {
                            notification,
                            undo: None,
                        },
                        Some(pane_id),
                        &workspace,
                        &editor,
                        &active,
                        shell,
                        cx,
                    );
                    let entries = shell
                        .notification_state()
                        .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                    assert_eq!(entries.len(), 1);
                    assert_eq!(entries[0].notification.actions.len(), 1);
                    assert_eq!(
                        entries[0].notification.actions[0].key,
                        NOTICE_ACTION_VIEW_IN_TOC
                    );
                    shell.handle_notification_event(
                        DesktopNotificationEvent::Action(entries[0].id, NOTICE_ACTION_VIEW_IN_TOC),
                        window,
                        cx,
                    );
                    assert_eq!(
                        shell.state.inspector_tab,
                        Some(crate::DocInspectorTab::Outline)
                    );
                })
                .unwrap();
        });
    }
}

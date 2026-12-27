//! Notifications and line toasts of the shell: the `notify` pill and the `toast` line of
//! `0.27.5` mobile.

use affine_i18n::Key;
use ui::SharedString;
use ui_kit::notification::{ClosedNotice, Notification, NotificationId};

use super::MobileAppState;

impl MobileAppState {
    /// Show a line toast, the mobile form of the `0.27.5` `toast(message)`.
    pub fn show_line_toast(&mut self, message: impl Into<SharedString>, now_ms: f64) {
        self.line_toasts.show(message, now_ms, self.motion_policy);
    }

    /// Show the line toast of the `0.27.5` `useFavorite` for the favorite state that `doc_id`
    /// of `ws_id` has after a toggle.
    pub(crate) fn show_favorite_toast_for(&mut self, ws_id: &str, doc_id: &str, now_ms: f64) {
        let ws = self.active_workspace();
        if ws.scope.workspace_id != ws_id {
            return;
        }
        let key = if ws.doc(doc_id).is_some_and(|doc| doc.is_favorite) {
            Key::ShellToastAddedToFavorites
        } else {
            Key::ShellToastRemovedFromFavorites
        };
        self.show_line_toast(key.t(self.locale()), now_ms);
    }

    /// Show a notification as the top pill, the mobile form of the `0.27.5` `notify`.
    pub fn notify(&mut self, notification: Notification, now_ms: f64) -> NotificationId {
        self.notifications
            .notify(notification, now_ms, self.motion_policy)
    }

    /// Show a keyed notification, or update the active one with the same key in place.
    pub fn notify_keyed(
        &mut self,
        key: &'static str,
        notification: Notification,
        now_ms: f64,
    ) -> NotificationId {
        self.notifications
            .notify_keyed(key, notification, now_ms, self.motion_policy)
    }

    /// Close the active notification `id`, and its detail dialog when it shows.
    pub fn dismiss_notification(&mut self, id: NotificationId, now_ms: f64) -> bool {
        self.notifications.dismiss(id, now_ms, self.motion_policy)
    }

    /// Close the active notification with `key`, and its detail dialog when it shows.
    pub fn dismiss_notification_keyed(&mut self, key: &str, now_ms: f64) -> bool {
        self.notifications
            .dismiss_keyed(key, now_ms, self.motion_policy)
    }

    /// Advance the notifications and line toasts to `now_ms`. Returns each notification that
    /// closed since the last call, once.
    pub(crate) fn advance_notices(&mut self, now_ms: f64) -> Vec<ClosedNotice> {
        self.line_toasts.advance(now_ms);
        self.notifications.advance(now_ms, self.motion_policy)
    }

    pub(crate) fn notices_animating(&self, now_ms: f64) -> bool {
        self.notifications.is_animating(now_ms, self.motion_policy)
            || self.line_toasts.is_animating(now_ms)
    }

    /// Milliseconds until a notification or a line toast needs a frame without input.
    pub(crate) fn notices_next_wakeup_ms(&self, now_ms: f64) -> Option<f64> {
        [
            self.notifications
                .next_wakeup_ms(now_ms, self.motion_policy),
            self.line_toasts.next_wakeup_ms(now_ms),
        ]
        .into_iter()
        .flatten()
        .min_by(f64::total_cmp)
    }
}

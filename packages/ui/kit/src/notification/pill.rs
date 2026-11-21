//! Pure scheduler-driven state of the phone notification pill and its detail dialog.
//!
//! The newest notification shows as a pill at the top center. The pill fades and slides down
//! over 400 ms and widens from 44 px to the viewport width over 800 ms
//! ([`crate::motion::PILL_EXPAND`]). Older notifications stay mounted behind it without showing
//! and keep counting down. A press on the pill pauses every countdown and scales the pill to 0.97.
//!
//! A tap opens the detail dialog of the notification and hides its pill. While the dialog shows,
//! only the countdown of that notification pauses. The close button, the mask, the back gesture,
//! an action, and a dismiss by the program all close the notification exactly once.

use ui::Motion;

use crate::{
    PresenceTransition, ScalarTransition,
    motion::{
        DIALOG_SLIDE_BOTTOM, EASE, MotionPolicy, MotionPreset, NOTIFICATION_SLIDE, PILL_EXPAND,
    },
};

use super::{CloseCause, ClosedNotice, Notification, NotificationId, UNMOUNT_DELAY_MS};

/// Width of the pill before it widens, in pixels.
pub const PILL_COLLAPSED_WIDTH_PX: f32 = 44.0;
/// Distance from the top safe area to the pill, in pixels.
pub const PILL_TOP_OFFSET_PX: f32 = 16.0;
/// Scale of a pressed pill.
const PILL_PRESSED_SCALE: f32 = 0.97;
/// A pressed pill scales over 100 ms.
const PILL_PRESS: MotionPreset = MotionPreset {
    duration_ms: 100.0,
    curve: EASE,
};

#[derive(Clone, Debug)]
struct PillEntry {
    id: NotificationId,
    key: Option<&'static str>,
    notification: Notification,
    shown_at_ms: f64,
    /// Time when the entry became the front pill.
    front_since_ms: f64,
    remaining_ms: f64,
    counting_since_ms: Option<f64>,
    /// Set once a tap opened the detail dialog; the pill then stays hidden.
    detail_opened: bool,
    exit: Option<PillExit>,
}

#[derive(Clone, Copy, Debug)]
struct PillExit {
    at_ms: f64,
    was_front: bool,
    opacity: f32,
    offset_fraction: f32,
}

impl PillEntry {
    fn is_active(&self) -> bool {
        self.exit.is_none()
    }

    fn expires_at(&self) -> Option<f64> {
        let since = self.counting_since_ms?;
        self.remaining_ms
            .is_finite()
            .then_some(since + self.remaining_ms)
    }

    fn pause(&mut self, now_ms: f64) {
        if let Some(since) = self.counting_since_ms.take() {
            self.remaining_ms = (self.remaining_ms - (now_ms - since)).max(0.0);
        }
    }

    fn resume(&mut self, now_ms: f64) {
        if self.counting_since_ms.is_none() && self.is_active() {
            self.counting_since_ms = Some(now_ms);
        }
    }

    fn enter_progress(&self, now_ms: f64, policy: MotionPolicy) -> (f32, f32) {
        let opacity = sample(NOTIFICATION_SLIDE, self.front_since_ms, now_ms, policy);
        let offset = if self.front_since_ms == self.shown_at_ms {
            opacity - 1.0
        } else {
            0.0
        };
        (opacity, offset)
    }
}

fn sample(preset: MotionPreset, start_ms: f64, now_ms: f64, policy: MotionPolicy) -> f32 {
    Motion::new(
        0.0,
        1.0,
        preset.curve,
        start_ms,
        f64::from(policy.resolve_duration_ms(preset.duration_ms)),
    )
    .value_at(now_ms) as f32
}

fn unmount_delay(policy: MotionPolicy) -> f64 {
    if policy.animates() {
        UNMOUNT_DELAY_MS
    } else {
        0.0
    }
}

/// What holds a press on the pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressSource {
    /// A mouse or pen button, released by the button.
    Pointer,
    /// A finger, released when the last touch ends or the system cancels it.
    Touch,
}

/// Evaluated paint values of the pill that shows.
#[derive(Clone, Debug, PartialEq)]
pub struct MobilePillView<'a> {
    pub id: NotificationId,
    pub notification: &'a Notification,
    /// Whether a tap on the pill opens its detail dialog.
    pub accepts_input: bool,
    pub opacity: f32,
    /// Vertical offset as a share of the pill height (`-1.0` is one pill height above).
    pub offset_fraction: f32,
    /// Share of the widening from 44 px to the viewport width (`0.0..=1.0`).
    pub expand_progress: f32,
    pub scale: f32,
}

/// Evaluated paint values of the detail dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct MobileNotificationDetailView<'a> {
    pub id: NotificationId,
    pub notification: &'a Notification,
    pub accepts_input: bool,
    /// Open share of the dialog (`0.0` closed, `1.0` open).
    pub progress: f32,
}

/// Pure scheduler-driven state of the phone notification pill and its detail dialog.
#[derive(Debug, Default)]
pub struct MobileNotificationState {
    next_id: u64,
    /// Mounted entries, newest first.
    entries: Vec<PillEntry>,
    pressed: Option<PressSource>,
    /// Set while the window does not have the focus: no press starts.
    window_inactive: bool,
    press: ScalarTransition,
    detail: PresenceTransition<(NotificationId, Notification)>,
    pending_closed: Vec<ClosedNotice>,
}

impl MobileNotificationState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Show a notification as the front pill.
    pub fn notify(
        &mut self,
        notification: Notification,
        now_ms: f64,
        _policy: MotionPolicy,
    ) -> NotificationId {
        self.insert(None, notification, now_ms)
    }

    /// Show a keyed notification, or update the active one with the same key in place.
    ///
    /// The update restarts its countdown, unless its detail dialog shows.
    pub fn notify_keyed(
        &mut self,
        key: &'static str,
        notification: Notification,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> NotificationId {
        let detail_id = self.detail_id();
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.is_active() && entry.key == Some(key))
        {
            entry.remaining_ms = notification.duration_ms;
            entry.counting_since_ms = None;
            entry.notification = notification;
            if detail_id == Some(entry.id) {
                let content = (entry.id, entry.notification.clone());
                self.detail
                    .open(content, now_ms, DIALOG_SLIDE_BOTTOM, policy);
            }
            let id = entry.id;
            self.sync_countdowns(now_ms);
            return id;
        }
        self.insert(Some(key), notification, now_ms)
    }

    fn insert(
        &mut self,
        key: Option<&'static str>,
        notification: Notification,
        now_ms: f64,
    ) -> NotificationId {
        self.next_id += 1;
        let id = NotificationId(self.next_id);
        self.entries.insert(
            0,
            PillEntry {
                id,
                key,
                remaining_ms: notification.duration_ms,
                notification,
                shown_at_ms: now_ms,
                front_since_ms: now_ms,
                counting_since_ms: None,
                detail_opened: false,
                exit: None,
            },
        );
        self.sync_countdowns(now_ms);
        id
    }

    /// Close a notification by the program. Returns `false` when it is not active.
    pub fn dismiss(&mut self, id: NotificationId, now_ms: f64, policy: MotionPolicy) -> bool {
        self.close(id, CloseCause::Programmatic, now_ms, policy)
    }

    /// Close the active notification with `key` by the program.
    pub fn dismiss_keyed(&mut self, key: &str, now_ms: f64, policy: MotionPolicy) -> bool {
        let Some(id) = self
            .entries
            .iter()
            .find(|entry| entry.is_active() && entry.key == Some(key))
            .map(|entry| entry.id)
        else {
            return false;
        };
        self.close(id, CloseCause::Programmatic, now_ms, policy)
    }

    /// Open the detail dialog of an active notification and pause only its countdown.
    pub fn open_detail(&mut self, id: NotificationId, now_ms: f64, policy: MotionPolicy) -> bool {
        if self.detail.accepts_input() {
            return false;
        }
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.is_active())
        else {
            return false;
        };
        entry.detail_opened = true;
        let content = (entry.id, entry.notification.clone());
        self.pressed = None;
        self.press.animate_to(1.0, now_ms, PILL_PRESS, policy);
        self.detail
            .open(content, now_ms, DIALOG_SLIDE_BOTTOM, policy);
        self.sync_countdowns(now_ms);
        true
    }

    /// Close the detail dialog and its notification, from the close button, the mask, or the
    /// back gesture. Returns `false` when no dialog shows.
    pub fn close_detail(&mut self, now_ms: f64, policy: MotionPolicy) -> bool {
        match self.detail_id() {
            Some(id) => self.close(id, CloseCause::UserDismiss, now_ms, policy),
            None => false,
        }
    }

    /// Run an action of an active notification. An action that closes on use closes the
    /// notification and its detail dialog. Returns `false` when the action does not exist.
    pub fn trigger_action(
        &mut self,
        id: NotificationId,
        action_key: &str,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        let Some(auto_close) = self
            .entries
            .iter()
            .find(|entry| entry.id == id && entry.is_active())
            .and_then(|entry| {
                entry
                    .notification
                    .actions
                    .iter()
                    .find(|action| action.key == action_key)
            })
            .map(|action| action.auto_close)
        else {
            return false;
        };
        if auto_close {
            self.close(id, CloseCause::ActionDismiss, now_ms, policy);
        }
        true
    }

    /// Hold a press on the front pill. A held press pauses every countdown until
    /// [`Self::release_source`] with the same source or [`Self::release`]. Returns `true` when
    /// the press started. No press starts while the window does not have the focus.
    pub fn press(&mut self, source: PressSource, now_ms: f64, policy: MotionPolicy) -> bool {
        if self.window_inactive
            || self.pressed.is_some()
            || self.front_active().is_none()
            || self.detail.is_mounted()
        {
            return false;
        }
        self.pressed = Some(source);
        self.press
            .animate_to(PILL_PRESSED_SCALE, now_ms, PILL_PRESS, policy);
        self.sync_countdowns(now_ms);
        true
    }

    /// End a press that `source` holds. A mouse button that goes up never ends a touch press.
    /// Returns `true` when a press ended.
    pub fn release_source(
        &mut self,
        source: PressSource,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        self.pressed == Some(source) && self.release(now_ms, policy)
    }

    /// Track whether the window has the focus. A window that loses it ends any press, and no
    /// press starts until it has the focus again.
    pub fn set_window_active(&mut self, active: bool, now_ms: f64, policy: MotionPolicy) {
        self.window_inactive = !active;
        if !active {
            self.release(now_ms, policy);
        }
    }

    /// End a held press, whatever holds it. Returns `true` when a press ended.
    pub fn release(&mut self, now_ms: f64, policy: MotionPolicy) -> bool {
        if self.pressed.take().is_none() {
            return false;
        }
        self.press.animate_to(1.0, now_ms, PILL_PRESS, policy);
        self.sync_countdowns(now_ms);
        true
    }

    fn close(
        &mut self,
        id: NotificationId,
        cause: CloseCause,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        let front = self.front_active();
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && entry.is_active())
        else {
            return false;
        };
        let entry = &mut self.entries[index];
        entry.pause(now_ms);
        let (opacity, offset_fraction) = entry.enter_progress(now_ms, policy);
        let was_front = front == Some(id) && !entry.detail_opened;
        entry.exit = Some(PillExit {
            at_ms: now_ms,
            was_front,
            opacity,
            offset_fraction,
        });
        self.pending_closed.push(ClosedNotice {
            id,
            key: entry.key,
            cause,
        });
        if self.detail_id() == Some(id) {
            self.detail.close(now_ms, DIALOG_SLIDE_BOTTOM, policy);
        }
        if front == Some(id) {
            if let Some(next) = self.entries.iter_mut().find(|entry| entry.is_active()) {
                next.front_since_ms = now_ms;
            }
            self.pressed = None;
            self.press.animate_to(1.0, now_ms, PILL_PRESS, policy);
        }
        self.sync_countdowns(now_ms);
        true
    }

    /// Advance countdowns and exits to `now_ms`.
    ///
    /// Returns every notification that closed since the previous call, each one once, so the
    /// host runs its close callback outside `render`. Brings the dialog and the press in line
    /// with the entries: a dialog whose notification is gone closes, and an empty state resets.
    pub fn advance(&mut self, now_ms: f64, policy: MotionPolicy) -> Vec<ClosedNotice> {
        while let Some(id) = self
            .entries
            .iter()
            .filter(|entry| entry.is_active())
            .filter_map(|entry| entry.expires_at().map(|at| (entry.id, at)))
            .filter(|(_, at)| *at <= now_ms)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
        {
            let at = self
                .entries
                .iter()
                .find(|entry| entry.id == id)
                .and_then(PillEntry::expires_at)
                .unwrap_or(now_ms);
            self.close(id, CloseCause::AutoClose, at, policy);
        }
        let delay = unmount_delay(policy);
        self.entries.retain(|entry| match entry.exit {
            Some(exit) => now_ms < exit.at_ms + delay,
            None => true,
        });
        if let Some(id) = self.detail_id()
            && !self
                .entries
                .iter()
                .any(|entry| entry.id == id && entry.is_active())
        {
            self.detail.close(now_ms, DIALOG_SLIDE_BOTTOM, policy);
        }
        self.detail.advance(now_ms);
        if self.entries.is_empty() {
            if self.detail.accepts_input() {
                self.detail.close(now_ms, DIALOG_SLIDE_BOTTOM, policy);
                self.detail.advance(now_ms);
            }
            if self.pressed.take().is_some() {
                self.press.snap_to(1.0);
            }
        }
        std::mem::take(&mut self.pending_closed)
    }

    /// Returns `true` when closed notices wait for [`Self::advance`].
    pub fn has_pending_closed(&self) -> bool {
        !self.pending_closed.is_empty()
    }

    /// Milliseconds until the next countdown ends, an exiting pill unmounts, or a closing
    /// detail dialog unmounts.
    pub fn next_wakeup_ms(&self, now_ms: f64, policy: MotionPolicy) -> Option<f64> {
        let delay = unmount_delay(policy);
        self.entries
            .iter()
            .filter_map(|entry| match entry.exit {
                Some(exit) => Some(exit.at_ms + delay),
                None => entry.expires_at(),
            })
            .chain(self.detail.closing_ends_at_ms())
            .filter(|at| at.is_finite())
            .map(|at| (at - now_ms).max(0.0))
            .min_by(f64::total_cmp)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && !self.detail.is_mounted()
    }

    pub fn active_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.is_active())
            .count()
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.is_some()
    }

    /// What holds the press on the pill, if anything does.
    pub fn pressed_by(&self) -> Option<PressSource> {
        self.pressed
    }

    /// The notification whose detail dialog shows and takes input.
    pub fn detail_id(&self) -> Option<NotificationId> {
        self.detail
            .accepts_input()
            .then(|| self.detail.item().map(|(id, _)| *id))
            .flatten()
    }

    /// Remaining countdown of an active notification in milliseconds.
    pub fn remaining_ms(&self, id: NotificationId, now_ms: f64) -> Option<f64> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == id && entry.is_active())?;
        Some(match entry.counting_since_ms {
            Some(since) => (entry.remaining_ms - (now_ms - since)).max(0.0),
            None => entry.remaining_ms,
        })
    }

    pub fn is_animating(&self, now_ms: f64, policy: MotionPolicy) -> bool {
        if !policy.animates() {
            return false;
        }
        let expand = f64::from(PILL_EXPAND.duration_ms);
        let slide = f64::from(NOTIFICATION_SLIDE.duration_ms);
        let exiting = self.entries.iter().any(|entry| {
            entry
                .exit
                .is_some_and(|exit| exit.was_front && now_ms < exit.at_ms + UNMOUNT_DELAY_MS)
        });
        // Only the pill that shows animates: a pill behind the front or under its open dialog
        // paints nothing.
        let front = self
            .entries
            .iter()
            .find(|entry| entry.is_active())
            .filter(|entry| !entry.detail_opened)
            .is_some_and(|entry| {
                self.press.is_active(now_ms)
                    || now_ms < entry.shown_at_ms + expand
                    || now_ms < entry.front_since_ms + slide
            });
        self.detail.is_active(now_ms) || exiting || front
    }

    /// The pills that paint, back to front: exiting front pills, then the active front pill.
    pub fn pills(&self, now_ms: f64, policy: MotionPolicy) -> Vec<MobilePillView<'_>> {
        let delay = unmount_delay(policy);
        let scale = self.press.sample(now_ms).clamp(PILL_PRESSED_SCALE, 1.0);
        let expand = |entry: &PillEntry| sample(PILL_EXPAND, entry.shown_at_ms, now_ms, policy);
        let mut views: Vec<_> = self
            .entries
            .iter()
            .filter_map(|entry| {
                let exit = entry.exit?;
                if !exit.was_front || now_ms >= exit.at_ms + delay {
                    return None;
                }
                let t = sample(NOTIFICATION_SLIDE, exit.at_ms, now_ms, policy);
                Some(MobilePillView {
                    id: entry.id,
                    notification: &entry.notification,
                    accepts_input: false,
                    opacity: exit.opacity * (1.0 - t),
                    offset_fraction: exit.offset_fraction + (-1.0 - exit.offset_fraction) * t,
                    expand_progress: expand(entry),
                    scale: 1.0,
                })
            })
            .collect();
        views.reverse();
        if let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.is_active())
            .filter(|entry| !entry.detail_opened)
        {
            let (opacity, offset_fraction) = entry.enter_progress(now_ms, policy);
            views.push(MobilePillView {
                id: entry.id,
                notification: &entry.notification,
                accepts_input: !self.detail.is_mounted(),
                opacity,
                offset_fraction,
                expand_progress: expand(entry),
                scale,
            });
        }
        views
    }

    /// The detail dialog while it is mounted, including while it closes.
    pub fn detail(&self, now_ms: f64) -> Option<MobileNotificationDetailView<'_>> {
        let (id, notification) = self.detail.item()?;
        Some(MobileNotificationDetailView {
            id: *id,
            notification,
            accepts_input: self.detail.accepts_input(),
            progress: self.detail.progress(now_ms),
        })
    }

    fn front_active(&self) -> Option<NotificationId> {
        self.entries
            .iter()
            .find(|entry| entry.is_active())
            .map(|entry| entry.id)
    }

    /// Pause the countdown of the notification whose dialog shows, and every countdown while
    /// the pill is pressed; run all others.
    fn sync_countdowns(&mut self, now_ms: f64) {
        let detail_id = self.detail_id();
        let pressed = self.pressed.is_some();
        for entry in &mut self.entries {
            if pressed || detail_id == Some(entry.id) || !entry.is_active() {
                entry.pause(now_ms);
            } else {
                entry.resume(now_ms);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notification::NotificationAction;

    const LIVE: MotionPolicy = MotionPolicy::LIVE;

    fn closed_ids(notices: &[ClosedNotice]) -> Vec<(u64, CloseCause)> {
        notices.iter().map(|n| (n.id.0, n.cause)).collect()
    }

    #[test]
    fn the_pill_slides_in_widens_and_closes_at_its_deadline() {
        let mut state = MobileNotificationState::new();
        let id = state.notify(Notification::success("Saved"), 0.0, LIVE);
        for (now, opacity, offset, expand) in [
            (0.0, 0.0, -1.0, 0.0),
            (200.0, 0.8024, -0.1976, 0.5481),
            (400.0, 1.0, 0.0, 0.8692),
            (800.0, 1.0, 0.0, 1.0),
        ] {
            let pills = state.pills(now, LIVE);
            let pill = &pills[0];
            assert!((pill.opacity - opacity).abs() < 1e-3, "{now}: {pill:?}");
            assert!(
                (pill.offset_fraction - offset).abs() < 1e-3,
                "{now}: {pill:?}"
            );
            assert!(
                (pill.expand_progress - expand).abs() < 1e-3,
                "{now}: {pill:?}"
            );
        }
        assert!(state.advance(3_999.0, LIVE).is_empty());
        assert_eq!(state.next_wakeup_ms(3_999.0, LIVE), Some(1.0));
        assert_eq!(
            closed_ids(&state.advance(4_000.0, LIVE)),
            [(id.0, CloseCause::AutoClose)]
        );
        let exiting = &state.pills(4_100.0, LIVE)[0];
        assert!(!exiting.accepts_input);
        let t = EASE.sample(0.25) as f32;
        assert!((exiting.offset_fraction + t).abs() < 1e-3);
        assert!((exiting.opacity - (1.0 - t)).abs() < 1e-3);
        assert!(state.advance(4_200.0, LIVE).is_empty());
        assert!(state.is_empty());
    }

    #[test]
    fn the_detail_dialog_pauses_only_its_own_countdown() {
        let mut state = MobileNotificationState::new();
        let undo = state.notify(
            Notification::info("Moved").action(NotificationAction::new("undo", "Undo")),
            0.0,
            LIVE,
        );
        let other = state.notify(Notification::info("Other"), 500.0, LIVE);
        assert!(state.open_detail(other, 3_900.0, LIVE));
        assert!(!state.open_detail(undo, 3_900.0, LIVE));
        // The countdown of the other notification stops 600 ms before its deadline.
        assert_eq!(state.remaining_ms(other, 3_900.0), Some(600.0));
        assert_eq!(
            closed_ids(&state.advance(4_000.0, LIVE)),
            [(undo.0, CloseCause::AutoClose)]
        );
        assert!(state.advance(9_000.0, LIVE).is_empty());
        assert_eq!(state.detail_id(), Some(other));
        assert_eq!(state.remaining_ms(other, 9_000.0), Some(600.0));
        assert!(state.pills(9_000.0, LIVE).is_empty());
    }

    #[test]
    fn every_close_path_closes_the_dialog_and_reports_once() {
        type Close = fn(&mut MobileNotificationState, NotificationId, f64) -> bool;
        let cases: [(&str, Close, CloseCause); 5] = [
            (
                "close",
                |s, _, t| s.close_detail(t, LIVE),
                CloseCause::UserDismiss,
            ),
            (
                "action",
                |s, id, t| s.trigger_action(id, "undo", t, LIVE),
                CloseCause::ActionDismiss,
            ),
            (
                "dismiss",
                |s, id, t| s.dismiss(id, t, LIVE),
                CloseCause::Programmatic,
            ),
            (
                "dismiss_keyed",
                |s, _, t| s.dismiss_keyed("undo", t, LIVE),
                CloseCause::Programmatic,
            ),
            (
                "both",
                |s, id, t| s.close_detail(t, LIVE) | s.dismiss(id, t, LIVE),
                CloseCause::UserDismiss,
            ),
        ];
        for (name, close, cause) in cases {
            let mut state = MobileNotificationState::new();
            let id = state.notify_keyed(
                "undo",
                Notification::info("Deleted").action(NotificationAction::new("undo", "Undo")),
                0.0,
                LIVE,
            );
            assert!(state.open_detail(id, 3_990.0, LIVE), "{name}");
            // Past the first deadline the paused notification still runs its action.
            assert!(state.advance(6_000.0, LIVE).is_empty(), "{name}");
            assert!(close(&mut state, id, 6_000.0), "{name}");
            assert_eq!(state.detail_id(), None, "{name}");
            assert!(!state.close_detail(6_001.0, LIVE), "{name}");
            assert!(!state.dismiss(id, 6_001.0, LIVE), "{name}");
            assert_eq!(
                closed_ids(&state.advance(6_001.0, LIVE)),
                [(id.0, cause)],
                "{name}"
            );
            assert!(state.advance(7_000.0, LIVE).is_empty(), "{name}");
            assert!(state.is_empty(), "{name}");
        }
    }

    #[test]
    fn a_press_pauses_every_countdown_and_an_empty_state_resets() {
        let mut state = MobileNotificationState::new();
        let first = state.notify(Notification::info("First"), 0.0, LIVE);
        let second = state.notify(Notification::info("Second"), 1_000.0, LIVE);
        assert!(state.press(PressSource::Pointer, 2_000.0, LIVE));
        assert!(state.advance(10_000.0, LIVE).is_empty());
        assert_eq!(state.remaining_ms(first, 10_000.0), Some(2_000.0));
        assert!((state.pills(2_100.0, LIVE)[0].scale - PILL_PRESSED_SCALE).abs() < 1e-3);
        assert!(state.release(10_000.0, LIVE));
        assert_eq!(
            closed_ids(&state.advance(12_000.0, LIVE)),
            [(first.0, CloseCause::AutoClose)]
        );
        assert_eq!(
            closed_ids(&state.advance(13_000.0, LIVE)),
            [(second.0, CloseCause::AutoClose)]
        );
        assert!(!state.press(PressSource::Touch, 13_000.0, LIVE));
        assert!(state.advance(13_200.0, LIVE).is_empty());
        assert!(state.is_empty());
        assert!(!state.is_pressed());
    }

    #[test]
    fn one_press_at_a_time_holds_until_release_and_never_under_a_dialog() {
        let mut state = MobileNotificationState::new();
        let id = state.notify(Notification::info("Saved"), 0.0, LIVE);
        assert!(state.press(PressSource::Touch, 100.0, LIVE));
        assert!(!state.press(PressSource::Pointer, 150.0, LIVE));
        assert_eq!(state.pressed_by(), Some(PressSource::Touch));
        // A finger held past the deadline keeps the pill.
        assert!(state.advance(9_000.0, LIVE).is_empty());
        assert!(state.release(9_000.0, LIVE));
        assert!(!state.release(9_000.0, LIVE));
        assert_eq!(state.remaining_ms(id, 9_000.0), Some(3_900.0));
        assert!(state.open_detail(id, 9_000.0, LIVE));
        assert!(!state.press(PressSource::Pointer, 9_100.0, LIVE));
        // The closing dialog wakes the host when it unmounts, after the pill.
        assert!(state.close_detail(9_500.0, LIVE));
        assert_eq!(state.next_wakeup_ms(9_500.0, LIVE), Some(200.0));
        assert_eq!(state.advance(9_700.0, LIVE).len(), 1);
        assert_eq!(state.next_wakeup_ms(9_700.0, LIVE), Some(30.0));
        assert!(state.advance(9_730.0, LIVE).is_empty());
        assert!(state.is_empty());
    }

    #[test]
    fn only_the_source_or_a_lost_focus_ends_a_press() {
        let mut state = MobileNotificationState::new();
        let id = state.notify(Notification::info("Saved"), 0.0, LIVE);
        assert!(state.press(PressSource::Touch, 100.0, LIVE));
        // A mouse button that goes up elsewhere keeps the finger's press.
        assert!(!state.release_source(PressSource::Pointer, 200.0, LIVE));
        assert_eq!(state.pressed_by(), Some(PressSource::Touch));
        assert!(state.release_source(PressSource::Touch, 1_000.0, LIVE));
        assert_eq!(state.remaining_ms(id, 1_000.0), Some(3_900.0));
        // A window without the focus ends the press and takes no new one, also from a touch
        // that never ended, so the countdown runs out.
        assert!(state.press(PressSource::Touch, 1_000.0, LIVE));
        state.set_window_active(false, 1_100.0, LIVE);
        assert!(!state.is_pressed());
        for now in [1_200.0, 1_300.0] {
            assert!(!state.press(PressSource::Touch, now, LIVE));
            assert!(state.advance(now, LIVE).is_empty());
        }
        assert!(state.advance(4_999.0, LIVE).is_empty());
        assert_eq!(
            closed_ids(&state.advance(5_000.0, LIVE)),
            [(id.0, CloseCause::AutoClose)]
        );
        state.set_window_active(true, 5_000.0, LIVE);
        let next = state.notify(Notification::info("Next"), 5_000.0, LIVE);
        assert!(state.press(PressSource::Pointer, 5_100.0, LIVE));
        assert_eq!(state.remaining_ms(next, 5_100.0), Some(3_900.0));
    }

    #[test]
    fn a_keyed_update_keeps_its_place_and_restarts_its_countdown() {
        let mut state = MobileNotificationState::new();
        let id = state.notify_keyed("sync", Notification::info("Syncing"), 0.0, LIVE);
        let same = state.notify_keyed("sync", Notification::success("Synced"), 3_000.0, LIVE);
        assert_eq!(id, same);
        assert_eq!(state.active_count(), 1);
        assert_eq!(state.remaining_ms(id, 3_000.0), Some(4_000.0));
        assert_eq!(state.pills(3_000.0, LIVE)[0].notification.title, "Synced");
        assert!(state.advance(6_999.0, LIVE).is_empty());
        assert_eq!(closed_ids(&state.advance(7_000.0, LIVE)).len(), 1);
    }
}

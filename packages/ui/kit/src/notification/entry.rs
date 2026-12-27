//! Per-entry lifecycle, swipe gesture, and motion state for [`super::DesktopNotificationState`].

use ui::{Motion, MotionCurve};

use crate::motion::{EASE, MotionPolicy, NOTIFICATION_SLIDE, ScalarTransition};

use super::{Notification, NotificationId, UNMOUNT_DELAY_MS};

/// Non-frontmost collapsed exit duration in milliseconds.
const NON_FRONT_EXIT_DURATION_MS: f64 = 500.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwipeAxis {
    Undecided,
    Down,
    InlineEnd,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SwipeGesture {
    pub id: NotificationId,
    pub start_pos: (f32, f32),
    pub start_ms: f64,
    pub axis: SwipeAxis,
    pub offset: (f32, f32),
    pub inline_sign: f32,
}

#[derive(Debug)]
pub(super) enum EntryPhase {
    Active {
        remaining_ms: f64,
        counting_since_ms: Option<f64>,
        enter: ScalarTransition,
    },
    Exiting {
        started_at_ms: f64,
        unmount_at_ms: f64,
        was_front: bool,
        was_visible: bool,
        exit_motion: Motion,
        exit_start_offset: (f32, f32),
        exit_swipe_axis: Option<SwipeAxis>,
        exit_inline_sign: f32,
    },
}

#[derive(Debug)]
pub(super) struct StackEntry {
    pub id: NotificationId,
    pub key: Option<&'static str>,
    pub notification: Notification,
    pub phase: EntryPhase,
    pub measured_height: f32,
    pub bottom_motion: ScalarTransition,
    pub scale_motion: ScalarTransition,
}

impl StackEntry {
    pub(super) fn is_active(&self) -> bool {
        matches!(self.phase, EntryPhase::Active { .. })
    }

    pub(super) fn expires_at(&self) -> Option<f64> {
        match self.phase {
            EntryPhase::Active {
                remaining_ms,
                counting_since_ms: Some(since),
                ..
            } if remaining_ms.is_finite() => Some(since + remaining_ms),
            _ => None,
        }
    }

    pub(super) fn pause(&mut self, now_ms: f64) {
        if let EntryPhase::Active {
            remaining_ms,
            counting_since_ms,
            ..
        } = &mut self.phase
            && let Some(since) = counting_since_ms.take()
            && remaining_ms.is_finite()
        {
            *remaining_ms = (since + *remaining_ms - now_ms).max(0.0);
        }
    }

    pub(super) fn resume(&mut self, now_ms: f64) {
        if let EntryPhase::Active {
            remaining_ms,
            counting_since_ms,
            ..
        } = &mut self.phase
            && counting_since_ms.is_none()
            && remaining_ms.is_finite()
        {
            *counting_since_ms = Some(now_ms);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_exit(
        &mut self,
        at_ms: f64,
        was_front: bool,
        was_visible: bool,
        exit_start_offset: (f32, f32),
        exit_swipe_axis: Option<SwipeAxis>,
        exit_inline_sign: f32,
        policy: MotionPolicy,
    ) {
        if !self.is_active() {
            return;
        }
        if !policy.animates() || !was_visible {
            self.phase = EntryPhase::Exiting {
                started_at_ms: at_ms,
                unmount_at_ms: at_ms,
                was_front,
                was_visible,
                exit_motion: Motion::new(1.0, 1.0, MotionCurve::Linear, at_ms, 0.0),
                exit_start_offset,
                exit_swipe_axis,
                exit_inline_sign,
            };
            return;
        }
        let duration_ms = if was_front || exit_swipe_axis.is_some() {
            f64::from(NOTIFICATION_SLIDE.duration_ms)
        } else {
            NON_FRONT_EXIT_DURATION_MS
        };
        self.phase = EntryPhase::Exiting {
            started_at_ms: at_ms,
            unmount_at_ms: at_ms + UNMOUNT_DELAY_MS,
            was_front,
            was_visible,
            exit_motion: Motion::new(0.0, 1.0, EASE, at_ms, duration_ms),
            exit_start_offset,
            exit_swipe_axis,
            exit_inline_sign,
        };
    }

    pub(super) fn is_animating(&self, now_ms: f64, policy: MotionPolicy) -> bool {
        if !policy.animates() {
            return false;
        }
        let slot_moving =
            self.bottom_motion.is_active(now_ms) || self.scale_motion.is_active(now_ms);
        let phase_moving = match self.phase {
            EntryPhase::Active { enter, .. } => enter.is_active(now_ms),
            EntryPhase::Exiting {
                unmount_at_ms,
                was_visible,
                ..
            } => was_visible && now_ms < unmount_at_ms,
        };
        slot_moving || phase_moving
    }
}

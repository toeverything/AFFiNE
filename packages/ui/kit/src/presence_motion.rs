//! Timed presence states for hover cards and overlay scrollbars.
//!
//! Each state depends only on scheduler time. While a state waits for a deadline, it
//! reports `is_animating == false` and gives the remaining time through `next_wakeup_ms`, so
//! that the host sets one timer instead of drawing frames.

use ui::{Motion, MotionCurve};

use crate::motion::{
    MotionPolicy, PresenceTransition, SCROLLBAR_FADE_IN, SCROLLBAR_FADE_OUT, SCROLLBAR_HOLD_MS,
    TOOLTIP_FADE_IN, TOOLTIP_FADE_OUT,
};

/// A hover card that opens after a delay and closes when the pointer leaves.
///
/// When the pointer moves to a new target of the same group while a card is open, or less than
/// `warm_handoff_ms` after a card started to close, the new card opens without the delay.
#[derive(Debug)]
pub struct DelayedHoverPresence<Id> {
    pub delay_ms: f64,
    pub warm_handoff_ms: f64,
    pending: Option<(Id, f64)>,
    presence: PresenceTransition<Id>,
    closed_at_ms: Option<f64>,
}

impl<Id> Default for DelayedHoverPresence<Id> {
    fn default() -> Self {
        Self {
            delay_ms: 400.0,
            warm_handoff_ms: 150.0,
            pending: None,
            presence: PresenceTransition::default(),
            closed_at_ms: None,
        }
    }
}

impl<Id: Clone + PartialEq> DelayedHoverPresence<Id> {
    pub fn pointer_enter(&mut self, id: Id, now_ms: f64, policy: MotionPolicy) {
        if self.presence.accepts_input() && self.presence.item() == Some(&id) {
            self.pending = None;
            return;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            return;
        }
        let warm = self.presence.accepts_input()
            || self
                .closed_at_ms
                .is_some_and(|closed_at| now_ms - closed_at <= self.warm_handoff_ms);
        if warm {
            self.pending = None;
            self.presence.open(id, now_ms, TOOLTIP_FADE_IN, policy);
        } else {
            self.pending = Some((id, now_ms + self.delay_ms.max(0.0)));
        }
    }

    pub fn pointer_leave(&mut self, now_ms: f64, policy: MotionPolicy) {
        self.advance(now_ms, policy);
        self.pending = None;
        if self.presence.accepts_input() {
            self.presence.close(now_ms, TOOLTIP_FADE_OUT, policy);
            self.closed_at_ms = Some(now_ms);
        }
    }

    /// Run before each frame and at each wakeup. A card whose delay ended opens with its fade-in
    /// anchored at the end of the delay, so a late wakeup does not change the fade.
    pub fn advance(&mut self, now_ms: f64, policy: MotionPolicy) {
        if let Some((id, open_at)) = self.pending.take_if(|(_, open_at)| now_ms >= *open_at) {
            self.presence.open(id, open_at, TOOLTIP_FADE_IN, policy);
        }
        self.presence.advance(now_ms);
    }

    /// The card to draw. This includes a card that closes.
    pub fn item(&self) -> Option<&Id> {
        self.presence.item()
    }

    pub fn accepts_input(&self) -> bool {
        self.presence.accepts_input()
    }

    pub fn opacity(&self, now_ms: f64) -> f32 {
        self.presence.progress(now_ms)
    }

    /// True only while the card fades, or when a delay ended and `advance` did not run yet.
    pub fn is_animating(&self, now_ms: f64, _policy: MotionPolicy) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(_, open_at)| now_ms >= *open_at)
            || self.presence.is_active(now_ms)
    }

    /// The time that remains until a delayed card opens.
    pub fn next_wakeup_ms(&self, now_ms: f64, _policy: MotionPolicy) -> Option<f64> {
        self.pending
            .as_ref()
            .map(|(_, open_at)| (open_at - now_ms).max(0.0))
    }
}

/// An overlay scrollbar that fades in on scroll, stays, and then fades out.
///
/// While the pointer is over the scrollbar or drags it, the scrollbar stays fully visible.
#[derive(Clone, Copy, Debug)]
pub struct ScrollbarFadeState {
    fade_in: Motion,
    hold_until_ms: Option<f64>,
    pointer_over: bool,
    dragging: bool,
}

impl Default for ScrollbarFadeState {
    fn default() -> Self {
        Self {
            fade_in: Motion::new(0.0, 0.0, MotionCurve::Linear, 0.0, 0.0),
            hold_until_ms: None,
            pointer_over: false,
            dragging: false,
        }
    }
}

impl ScrollbarFadeState {
    pub fn on_scroll(&mut self, now_ms: f64, policy: MotionPolicy) {
        self.show(now_ms, policy);
    }

    pub fn set_pointer_over(&mut self, pointer_over: bool, now_ms: f64, policy: MotionPolicy) {
        self.pointer_over = pointer_over;
        self.update_lock(now_ms, policy);
    }

    pub fn set_dragging(&mut self, dragging: bool, now_ms: f64, policy: MotionPolicy) {
        self.dragging = dragging;
        self.update_lock(now_ms, policy);
    }

    pub fn opacity(&self, now_ms: f64, policy: MotionPolicy) -> f32 {
        let value = match self.fade_out(policy) {
            Some(fade_out) if now_ms >= fade_out.start_ms => fade_out.value_at(now_ms),
            _ => self.fade_in.value_at(now_ms),
        };
        value.clamp(0.0, 1.0) as f32
    }

    /// True only while the scrollbar fades in or out. The hold time draws no frames.
    pub fn is_animating(&self, now_ms: f64, policy: MotionPolicy) -> bool {
        let fading_out = self
            .fade_out(policy)
            .is_some_and(|fade_out| now_ms >= fade_out.start_ms && !fade_out.is_finished(now_ms));
        fading_out || !self.fade_in.is_finished(now_ms)
    }

    /// The time that remains until the fade-out starts, or `None` while a lock keeps the
    /// scrollbar visible or no fade-out comes.
    pub fn next_wakeup_ms(&self, now_ms: f64, _policy: MotionPolicy) -> Option<f64> {
        self.hold_until_ms
            .filter(|hold_until| now_ms < *hold_until)
            .map(|hold_until| hold_until - now_ms)
    }

    fn fade_out(&self, policy: MotionPolicy) -> Option<Motion> {
        self.hold_until_ms.map(|hold_until| {
            Motion::new(
                1.0,
                0.0,
                SCROLLBAR_FADE_OUT.curve,
                hold_until,
                f64::from(policy.resolve_duration_ms(SCROLLBAR_FADE_OUT.duration_ms)),
            )
        })
    }

    /// A lock shows the scrollbar. When the last lock ends, the hold starts only if the scrollbar
    /// is visible.
    fn update_lock(&mut self, now_ms: f64, policy: MotionPolicy) {
        if self.pointer_over || self.dragging || self.opacity(now_ms, policy) > 0.0 {
            self.show(now_ms, policy);
        }
    }

    /// Fade in from the current opacity, scaled by the distance to full opacity, then hold
    /// unless a lock keeps the scrollbar visible.
    fn show(&mut self, now_ms: f64, policy: MotionPolicy) {
        let from = f64::from(self.opacity(now_ms, policy));
        let full_ms = f64::from(policy.resolve_duration_ms(SCROLLBAR_FADE_IN.duration_ms));
        let duration_ms = full_ms * (1.0 - from);
        self.fade_in = Motion::new(from, 1.0, SCROLLBAR_FADE_IN.curve, now_ms, duration_ms);
        self.hold_until_ms = (!self.pointer_over && !self.dragging)
            .then_some(now_ms + duration_ms + SCROLLBAR_HOLD_MS);
    }
}

//! Pure scheduler-clock motion primitives (`EaseOut` and popover `Presence`).

use ui::{Motion, MotionCurve};

use super::OVERLAY_MOTION_MS;

/// Ease-out cubic of a normalized time `t`.
pub fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// A scalar transition from `from` to `to` over [`OVERLAY_MOTION_MS`], eased out cubically
/// and evaluated as a pure function of scheduler time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EaseOut {
    from: f64,
    to: f64,
    clock: Motion,
}

impl EaseOut {
    pub fn new(from: f64, to: f64, start_ms: f64) -> Self {
        Self::with_duration(from, to, start_ms, OVERLAY_MOTION_MS)
    }

    pub fn with_duration(from: f64, to: f64, start_ms: f64, duration_ms: f64) -> Self {
        Self {
            from,
            to,
            clock: Motion::new(0.0, 1.0, MotionCurve::Linear, start_ms, duration_ms),
        }
    }

    pub fn value_at(&self, now_ms: f64) -> f64 {
        if self.clock.is_finished(now_ms) {
            return self.to;
        }
        self.from + (self.to - self.from) * ease_out_cubic(self.clock.value_at(now_ms))
    }

    pub fn is_finished(&self, now_ms: f64) -> bool {
        self.clock.is_finished(now_ms)
    }
}

/// Fade of a popover: in while it opens, out once it is dismissed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Presence {
    pub fade: EaseOut,
    pub closing: bool,
}

impl Presence {
    pub fn opening(now_ms: f64) -> Self {
        Self {
            fade: EaseOut::new(0.0, 1.0, now_ms),
            closing: false,
        }
    }

    /// Open again from wherever a fade-out got to.
    pub fn reopened(self, now_ms: f64) -> Self {
        if self.closing {
            Self {
                fade: EaseOut::new(self.fade.value_at(now_ms), 1.0, now_ms),
                closing: false,
            }
        } else {
            self
        }
    }

    pub fn close(&mut self, now_ms: f64) {
        if !self.closing {
            *self = Self {
                fade: EaseOut::new(self.fade.value_at(now_ms), 0.0, now_ms),
                closing: true,
            };
        }
    }

    pub fn progress(&self, now_ms: f64) -> f32 {
        self.fade.value_at(now_ms) as f32
    }

    pub fn in_flight(&self, now_ms: f64) -> bool {
        !self.fade.is_finished(now_ms)
    }

    pub fn gone(&self, now_ms: f64) -> bool {
        self.closing && self.fade.is_finished(now_ms)
    }
}

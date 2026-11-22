//! Unified subpixel scrolling core for Page, code/table/database horizontal containers,
//! popover lists, docked keyboard toolbars, record sheets, and database view tabs.
//!
//! All stored offsets remain unrounded `f32` logical pixels so high-frequency Magic Trackpad
//! and touch subpixel deltas (`0.2–0.5 px`) accumulate losslessly. Snapping to the device
//! pixel grid happens strictly at paint time via [`snap_device_pixel`].

use ui::{ScrollEvent, ScrollSource, TouchPhase, px};

/// Shared logical pixels per discrete wheel line across the editor and playground.
pub const SCROLL_LINE_PX: f32 = 20.0;

/// Idle timeout (scheduler milliseconds) after which [`AxisLatch`] resets its locked axis.
pub const AXIS_LATCH_IDLE_MS: f64 = 160.0;

/// Horizontal-to-vertical ratio above which a gesture locks to the horizontal axis.
pub const AXIS_LATCH_RATIO: f32 = 1.2;

/// Minimum accumulated movement (logical px) before locking a precise gesture to one axis.
const AXIS_LATCH_THRESHOLD_PX: f32 = 4.0;

/// Convert a [`ScrollEvent`] delta to logical `(dx, dy)` pixels using the shared [`SCROLL_LINE_PX`].
///
/// `viewport_height` is accepted for page-mode scaling consistency.
pub fn wheel_delta(event: &ScrollEvent, _viewport_height: f32) -> (f32, f32) {
    let d = event.delta.pixel_delta(px(SCROLL_LINE_PX));
    (f32::from(d.x), f32::from(d.y))
}

/// Select the dominant-axis delta (`dx` when `|dx| >= |dy|`, otherwise `dy`) so minor
/// cross-axis trackpad noise never overrides an intentional scroll gesture.
#[inline]
pub fn dominant_axis_delta(dx: f32, dy: f32) -> f32 {
    if dx.abs() >= dy.abs() { dx } else { dy }
}

/// The delta for a horizontal strip. A wheel turns it with either axis. A vertical finger drag
/// leaves it alone, because that drag scrolls the page under the strip.
pub fn strip_delta(event: &ScrollEvent) -> f32 {
    let (dx, dy) = wheel_delta(event, 0.0);
    if event.source == ScrollSource::Touch && dy.abs() > dx.abs() {
        return 0.0;
    }
    dominant_axis_delta(dx, dy)
}

/// Snap a logical coordinate to the nearest physical device pixel at paint time.
#[inline]
pub fn snap_device_pixel(value: f32, scale_factor: f32) -> f32 {
    let scale = scale_factor.max(1.0);
    (value * scale).round() / scale
}

/// Subpixel 1D scroll axis (`offset` in `0.0..=max`).
///
/// Follows the platform scroll convention where a positive delta moves content down/right
/// (decreasing `offset`) and a negative delta moves content up/left (increasing `offset`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollAxis {
    pub offset: f32,
    pub max: f32,
}

impl ScrollAxis {
    /// Create a clamped scroll axis with `max >= 0.0` and `offset` in `0.0..=max`.
    #[inline]
    pub fn new(offset: f32, max: f32) -> Self {
        let max = max.max(0.0);
        Self {
            offset: offset.clamp(0.0, max),
            max,
        }
    }

    /// Apply a signed scroll `delta`, returning `(consumed_delta, remaining_delta)`.
    ///
    /// Never rounds `self.offset` and never discards subpixel deltas.
    #[inline]
    pub fn scroll_by(&mut self, delta: f32) -> (f32, f32) {
        if delta == 0.0 || !delta.is_finite() {
            return (0.0, 0.0);
        }
        let prev = self.offset;
        let next = (prev - delta).clamp(0.0, self.max);
        self.offset = next;
        let consumed = prev - next;
        (consumed, delta - consumed)
    }

    /// Apply a signed scroll `delta` and return whether `offset` changed.
    #[inline]
    pub fn apply(&mut self, delta: f32) -> bool {
        let prev = self.offset;
        let _ = self.scroll_by(delta);
        self.offset != prev
    }
}

/// Locked dominant axis for a precise touch or trackpad scroll gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAxisLock {
    Horizontal,
    Vertical,
}

/// Stateful axis latch shared by `ScrollSource::Touch` and precise trackpad (`delta.precise()`)
/// scroll streams. Discrete wheel notches (`ScrollDelta::Lines`) bypass latching.
///
/// Driven strictly by scheduler time (`now_ms`), never by the system wall clock.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AxisLatch {
    locked: Option<ScrollAxisLock>,
    from_touch: bool,
    last_event_ms: Option<f64>,
    accum_x: f32,
    accum_y: f32,
}

impl AxisLatch {
    /// Reset any active axis lock.
    pub fn reset(&mut self) {
        self.locked = None;
        self.from_touch = false;
        self.last_event_ms = None;
        self.accum_x = 0.0;
        self.accum_y = 0.0;
    }

    /// Reset the axis lock only when it was established by a touch gesture, leaving active
    /// desktop trackpad latches intact across render frames.
    pub fn reset_touch(&mut self) {
        if self.from_touch {
            self.reset();
        }
    }

    /// Currently locked axis, if any.
    pub fn locked(&self) -> Option<ScrollAxisLock> {
        self.locked
    }

    /// Filter `(dx, dy)` through the axis latch for `event` at scheduler time `now_ms`.
    ///
    /// - Discrete wheel events (`!precise && source != Touch`) pass through unlatched.
    /// - Touch gestures lock to one axis (`|dx| > 1.2 * |dy|` -> `Horizontal`, else `Vertical`)
    ///   once movement reaches `4 px`, resetting on `Started`/`Ended`/`Cancelled` or after
    ///   `160 ms` idle.
    /// - Precise trackpad gestures (`delta.precise()`) lock when one axis dominates while the
    ///   orthogonal axis stays below threshold, preventing stray trackpad jitter from jerking
    ///   code blocks during vertical scrolls, while still allowing intentional diagonal scrolls
    ///   and resetting after `160 ms` idle.
    pub fn filter(&mut self, event: &ScrollEvent, dx: f32, dy: f32, now_ms: f64) -> (f32, f32) {
        let is_touch = event.source == ScrollSource::Touch;
        let is_precise = is_touch || event.delta.precise();
        if !is_precise {
            return (dx, dy);
        }

        if self
            .last_event_ms
            .is_some_and(|prev| now_ms - prev > AXIS_LATCH_IDLE_MS)
            || (self.locked.is_some() && self.from_touch != is_touch)
        {
            self.locked = None;
            self.from_touch = false;
            self.accum_x = 0.0;
            self.accum_y = 0.0;
        }
        self.from_touch = is_touch;

        match event.touch_phase {
            TouchPhase::Started => {
                self.locked = None;
                self.accum_x = 0.0;
                self.accum_y = 0.0;
                self.last_event_ms = Some(now_ms);
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.locked = None;
                self.accum_x = 0.0;
                self.accum_y = 0.0;
                self.last_event_ms = None;
            }
            TouchPhase::Moved => {
                self.last_event_ms = Some(now_ms);
            }
        }

        if self.locked.is_none() {
            self.accum_x += dx.abs();
            self.accum_y += dy.abs();
            if is_touch {
                if self.accum_x >= AXIS_LATCH_THRESHOLD_PX
                    || self.accum_y >= AXIS_LATCH_THRESHOLD_PX
                {
                    self.locked = Some(if self.accum_x > self.accum_y * AXIS_LATCH_RATIO {
                        ScrollAxisLock::Horizontal
                    } else {
                        ScrollAxisLock::Vertical
                    });
                }
            } else if self.accum_x >= AXIS_LATCH_THRESHOLD_PX
                && self.accum_y < AXIS_LATCH_THRESHOLD_PX
                && self.accum_x > self.accum_y * AXIS_LATCH_RATIO
            {
                self.locked = Some(ScrollAxisLock::Horizontal);
            } else if self.accum_y >= AXIS_LATCH_THRESHOLD_PX
                && self.accum_x < AXIS_LATCH_THRESHOLD_PX
                && self.accum_x <= self.accum_y * AXIS_LATCH_RATIO
            {
                self.locked = Some(ScrollAxisLock::Vertical);
            }
        }

        if !is_touch {
            const AXIS_LATCH_BREAK_PX: f32 = 16.0;
            match self.locked {
                Some(ScrollAxisLock::Horizontal)
                    if dy.abs() >= AXIS_LATCH_BREAK_PX
                        && dy.abs() > dx.abs() * AXIS_LATCH_RATIO =>
                {
                    self.locked = Some(ScrollAxisLock::Vertical);
                }
                Some(ScrollAxisLock::Vertical)
                    if dx.abs() >= AXIS_LATCH_BREAK_PX
                        && dx.abs() > dy.abs() * AXIS_LATCH_RATIO =>
                {
                    self.locked = Some(ScrollAxisLock::Horizontal);
                }
                _ => {}
            }
        }

        match self.locked {
            Some(ScrollAxisLock::Horizontal) => (dx, 0.0),
            Some(ScrollAxisLock::Vertical) => (0.0, dy),
            None => (dx, dy),
        }
    }
}

#[cfg(test)]
mod tests {
    use ui::{Modifiers, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px};

    use super::*;

    fn precise_event(dx: f32, dy: f32, source: ScrollSource, phase: TouchPhase) -> ScrollEvent {
        ScrollEvent {
            position: Point::default(),
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            modifiers: Modifiers::default(),
            touch_phase: phase,
            source,
        }
    }

    #[test]
    fn subpixel_scroll_axis_accumulates_without_rounding_loss() {
        let mut axis = ScrollAxis::new(0.0, 200.0);
        for _ in 0..20 {
            let (consumed, rem) = axis.scroll_by(-0.25);
            assert!((consumed + 0.25).abs() < 1e-6);
            assert!(rem.abs() < 1e-6);
        }
        assert!((axis.offset - 5.0).abs() < 1e-5);
        assert_eq!(snap_device_pixel(axis.offset, 2.0), 5.0);

        // Mixed subpixel sequence sums exactly.
        let mut sum_axis = ScrollAxis::new(0.0, 500.0);
        let deltas = [-0.3_f32, -0.6, -2.0, -0.25, -0.35];
        for d in deltas {
            assert!(sum_axis.apply(d));
        }
        assert!((sum_axis.offset - 3.5).abs() < 1e-5);
        assert_eq!(snap_device_pixel(0.3, 2.0), 0.5);
        assert_eq!(snap_device_pixel(0.3, 1.0), 0.0);
    }

    #[test]
    fn scroll_axis_reports_remaining_delta_at_edges() {
        let mut axis = ScrollAxis::new(98.0, 100.0);
        let (consumed, rem) = axis.scroll_by(-5.0);
        assert!((consumed + 2.0).abs() < 1e-6);
        assert!((rem + 3.0).abs() < 1e-6);
        assert_eq!(axis.offset, 100.0);

        let (consumed2, rem2) = axis.scroll_by(-4.0);
        assert_eq!(consumed2, 0.0);
        assert_eq!(rem2, -4.0);
    }

    #[test]
    fn axis_latch_locks_precise_trackpad_and_resets_after_idle() {
        let mut latch = AxisLatch::default();
        // Mostly vertical trackpad gesture locks Vertical.
        let ev1 = precise_event(-0.4, -6.0, ScrollSource::Pointer, TouchPhase::Moved);
        assert_eq!(latch.filter(&ev1, -0.4, -6.0, 100.0), (0.0, -6.0));
        assert_eq!(latch.locked(), Some(ScrollAxisLock::Vertical));

        // Noisy cross-axis event during same gesture is suppressed on X.
        let ev2 = precise_event(-2.0, -1.0, ScrollSource::Pointer, TouchPhase::Moved);
        assert_eq!(latch.filter(&ev2, -2.0, -1.0, 140.0), (0.0, -1.0));

        // After > 160 ms scheduler idle, latch resets and accepts horizontal gesture.
        let ev3 = precise_event(-8.0, -0.5, ScrollSource::Pointer, TouchPhase::Moved);
        assert_eq!(latch.filter(&ev3, -8.0, -0.5, 320.0), (-8.0, 0.0));
        assert_eq!(latch.locked(), Some(ScrollAxisLock::Horizontal));

        // Intentional diagonal gesture after idle keeps both axes unlocked.
        let ev4 = precise_event(-8.0, -6.0, ScrollSource::Pointer, TouchPhase::Moved);
        assert_eq!(latch.filter(&ev4, -8.0, -6.0, 600.0), (-8.0, -6.0));
        assert_eq!(latch.locked(), None);
    }

    #[test]
    fn dominant_axis_picks_larger_magnitude() {
        let cases = [
            (0.1_f32, -8.0_f32, -8.0_f32),
            (-6.0, -2.0, -6.0),
            (0.0, 3.5, 3.5),
            (-4.0, 4.0, -4.0),
        ];
        for (dx, dy, expected) in cases {
            assert_eq!(dominant_axis_delta(dx, dy), expected);
        }
    }

    #[test]
    fn a_vertical_finger_drag_does_not_move_a_strip() {
        for (source, dx, dy, expected) in [
            (ScrollSource::Touch, 1.0, -8.0, 0.0),
            (ScrollSource::Touch, -6.0, 2.0, -6.0),
            (ScrollSource::Pointer, 1.0, -8.0, -8.0),
            (ScrollSource::Pointer, -6.0, 2.0, -6.0),
        ] {
            let event = precise_event(dx, dy, source, TouchPhase::Moved);
            assert_eq!(strip_delta(&event), expected, "{source:?} {dx} {dy}");
        }
    }
}

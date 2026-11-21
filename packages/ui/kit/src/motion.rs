//! Motion presets, transitions, and paint effects driven by scheduler time.

use std::f64::consts::TAU;

use ui::{Hsla, Motion, MotionCurve, TransformationMatrix, Window};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionPreset {
    pub duration_ms: f32,
    pub curve: MotionCurve,
}

pub(crate) const EASE: MotionCurve = MotionCurve::CubicBezier {
    x1: 0.25,
    y1: 0.1,
    x2: 0.25,
    y2: 1.0,
};

const EASE_IN_OUT: MotionCurve = MotionCurve::CubicBezier {
    x1: 0.42,
    y1: 0.0,
    x2: 0.58,
    y2: 1.0,
};

pub const PANEL_SLIDE: MotionPreset = MotionPreset {
    duration_ms: 300.0,
    curve: EASE,
};
/// A desktop notification card slides over 400 ms with the CSS default `ease` curve.
pub const NOTIFICATION_SLIDE: MotionPreset = MotionPreset {
    duration_ms: 400.0,
    curve: EASE,
};
pub const SEGMENT_SLIDE: MotionPreset = MotionPreset {
    duration_ms: 250.0,
    curve: MotionCurve::CubicBezier {
        x1: 0.18,
        y1: 0.22,
        x2: 0.0,
        y2: 1.0,
    },
};
pub const TOGGLE_KNOB: MotionPreset = MotionPreset {
    duration_ms: 200.0,
    curve: MotionCurve::CubicBezier {
        x1: 0.27,
        y1: 0.2,
        x2: 0.25,
        y2: 1.51,
    },
};
/// A disclosure arrow turns over 200 ms with the CSS default `ease` curve.
pub const CHEVRON_ROTATE: MotionPreset = MotionPreset {
    duration_ms: 200.0,
    curve: EASE,
};
/// A tree row arrow turns over 200 ms with the CSS `ease-in-out` curve.
pub const ROW_CHEVRON_ROTATE: MotionPreset = MotionPreset {
    duration_ms: 200.0,
    curve: EASE_IN_OUT,
};
pub const MODAL_FADE_SCALE: MotionPreset = MotionPreset {
    duration_ms: 150.0,
    curve: EASE_IN_OUT,
};
pub const QUICK_PANEL_FADE_SCALE: MotionPreset = MotionPreset {
    duration_ms: 120.0,
    curve: EASE_IN_OUT,
};
pub const POPOVER_SLIDE_FADE: MotionPreset = MODAL_FADE_SCALE;
/// A modal backdrop fades in over 150 ms with the CSS default `ease` curve.
pub const MASK_FADE: MotionPreset = MotionPreset {
    duration_ms: 150.0,
    curve: EASE,
};
pub const HOVER_TRANSITION: MotionPreset = MotionPreset {
    duration_ms: 120.0,
    curve: EASE,
};
pub const TOOLTIP_FADE_IN: MotionPreset = MotionPreset {
    duration_ms: 120.0,
    curve: EASE,
};
pub const TOOLTIP_FADE_OUT: MotionPreset = MotionPreset {
    duration_ms: 80.0,
    curve: EASE,
};
pub const SCROLLBAR_FADE_IN: MotionPreset = MotionPreset {
    duration_ms: 100.0,
    curve: EASE,
};
/// The time that a scrollbar stays fully visible after its fade-in ends.
pub const SCROLLBAR_HOLD_MS: f64 = 800.0;
pub const SCROLLBAR_FADE_OUT: MotionPreset = MotionPreset {
    duration_ms: 250.0,
    curve: EASE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionPolicy {
    pub reduced_motion: bool,
    pub instant_settle: bool,
}

impl MotionPolicy {
    pub const LIVE: Self = Self {
        reduced_motion: false,
        instant_settle: false,
    };
    pub const INSTANT: Self = Self {
        reduced_motion: false,
        instant_settle: true,
    };
    pub const REDUCED: Self = Self {
        reduced_motion: true,
        instant_settle: false,
    };

    /// Whether this policy shows motion. Without motion, values settle at once and loops stop.
    pub const fn animates(self) -> bool {
        !self.reduced_motion && !self.instant_settle
    }

    pub const fn resolve_duration_ms(self, duration_ms: f32) -> f32 {
        if self.reduced_motion || self.instant_settle || duration_ms <= 0.0 {
            0.0
        } else {
            duration_ms
        }
    }
}

/// A scalar transition driven by scheduler timestamps in milliseconds.
#[derive(Clone, Copy, Debug)]
pub struct ScalarTransition {
    motion: Motion,
    initialized: bool,
}

impl Default for ScalarTransition {
    fn default() -> Self {
        Self {
            motion: Motion::new(0.0, 0.0, MotionCurve::Linear, 0.0, 0.0),
            initialized: false,
        }
    }
}

impl ScalarTransition {
    /// Set the initial value at once. After that, animate changes to the target.
    pub fn set_target(
        &mut self,
        target: f32,
        now_ms: f64,
        preset: MotionPreset,
        policy: MotionPolicy,
    ) {
        if self.initialized {
            self.animate_to(target, now_ms, preset, policy);
        } else {
            self.snap_to(target);
        }
    }

    pub fn snap_to(&mut self, value: f32) {
        let value = f64::from(value);
        self.motion = Motion::new(value, value, MotionCurve::Linear, 0.0, 0.0);
        self.initialized = true;
    }

    /// Animate from the current value, or from zero before the first update.
    pub fn animate_to(
        &mut self,
        target: f32,
        now_ms: f64,
        preset: MotionPreset,
        policy: MotionPolicy,
    ) {
        let mut duration_ms = f64::from(policy.resolve_duration_ms(preset.duration_ms));
        if duration_ms == 0.0 {
            self.snap_to(target);
            return;
        }

        let target = f64::from(target);
        let motion = self.motion;
        if target == motion.to {
            self.initialized = true;
            return;
        }

        let from = motion.value_at(now_ms);
        if self.is_active(now_ms) && (target < motion.to) == (motion.from < motion.to) {
            let distance = (target - from).abs();
            let previous_distance = (motion.to - motion.from).abs();
            duration_ms *= (distance / previous_distance).clamp(0.25, 1.0);
        }

        if from == target {
            duration_ms = 0.0;
        }
        self.motion = Motion::new(from, target, preset.curve, now_ms, duration_ms);
        self.initialized = true;
    }

    pub fn sample(&self, now_ms: f64) -> f32 {
        self.motion.value_at(now_ms) as f32
    }

    pub fn is_active(&self, now_ms: f64) -> bool {
        !self.motion.is_finished(now_ms)
    }
}

/// Keeps a closed item mounted for the duration of its exit transition.
#[derive(Debug)]
pub struct PresenceTransition<T> {
    open: Option<T>,
    closing: Option<T>,
    progress: ScalarTransition,
}

impl<T> Default for PresenceTransition<T> {
    fn default() -> Self {
        Self {
            open: None,
            closing: None,
            progress: ScalarTransition::default(),
        }
    }
}

impl<T> PresenceTransition<T> {
    /// Mount the item and animate from the current progress.
    pub fn open(&mut self, item: T, now_ms: f64, preset: MotionPreset, policy: MotionPolicy) {
        self.closing = None;
        self.open = Some(item);
        self.progress.animate_to(1.0, now_ms, preset, policy);
    }

    /// Disable input at once and keep the item mounted while it closes.
    pub fn close(&mut self, now_ms: f64, preset: MotionPreset, policy: MotionPolicy) {
        if self.open.is_some() {
            self.closing = self.open.take();
        }
        if self.closing.is_some() {
            self.progress.animate_to(0.0, now_ms, preset, policy);
            self.advance(now_ms);
        }
    }

    /// Run before each frame to remove a closed item when its transition ends.
    pub fn advance(&mut self, now_ms: f64) {
        if !self.is_active(now_ms) {
            self.closing = None;
        }
    }

    /// The mounted item, including an item that is closing.
    pub fn item(&self) -> Option<&T> {
        self.open.as_ref().or(self.closing.as_ref())
    }

    pub fn is_mounted(&self) -> bool {
        self.item().is_some()
    }

    pub fn accepts_input(&self) -> bool {
        self.open.is_some()
    }

    pub fn progress(&self, now_ms: f64) -> f32 {
        self.progress.sample(now_ms).clamp(0.0, 1.0)
    }

    pub fn is_active(&self, now_ms: f64) -> bool {
        self.progress.is_active(now_ms)
    }
}

/// Interpolates two colors and keeps the visible color of a transparent end.
///
/// A transparent end takes the hue, saturation and lightness of the other end, so that a fade
/// from or to transparent changes only the alpha and shows no dark fringe. The hue moves along
/// the shorter way around the color wheel.
pub fn lerp_hsla(from: Hsla, to: Hsla, t: f32) -> Hsla {
    const CLEAR_ALPHA: f32 = 1e-4;
    let t = t.clamp(0.0, 1.0);
    let alpha = from.a + (to.a - from.a) * t;
    let (from, to) = if from.a <= CLEAR_ALPHA && to.a > CLEAR_ALPHA {
        (to, to)
    } else if to.a <= CLEAR_ALPHA && from.a > CLEAR_ALPHA {
        (from, from)
    } else {
        (from, to)
    };
    let hue_delta = (to.h - from.h + 0.5).rem_euclid(1.0) - 0.5;
    let hue = (from.h + hue_delta * t).rem_euclid(1.0);
    Hsla {
        h: if hue < 1.0 { hue } else { 0.0 },
        s: from.s + (to.s - from.s) * t,
        l: from.l + (to.l - from.l) * t,
        a: alpha,
    }
}

/// The hover progress of one element, from `0.0` (normal) to `1.0` (hovered).
///
/// A change of the hover state starts from the current progress, so a reversal is smooth.
#[derive(Clone, Copy, Debug, Default)]
pub struct HoverTransition {
    progress: ScalarTransition,
    hovered: bool,
}

impl HoverTransition {
    pub fn set_hovered(&mut self, hovered: bool, now_ms: f64, policy: MotionPolicy) {
        self.hovered = hovered;
        let target = if hovered { 1.0 } else { 0.0 };
        self.progress
            .animate_to(target, now_ms, HOVER_TRANSITION, policy);
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    pub fn progress(&self, now_ms: f64, policy: MotionPolicy) -> f32 {
        if !policy.animates() {
            return if self.hovered { 1.0 } else { 0.0 };
        }
        self.progress.sample(now_ms).clamp(0.0, 1.0)
    }

    pub fn is_animating(&self, now_ms: f64, policy: MotionPolicy) -> bool {
        policy.animates() && self.progress.is_active(now_ms)
    }

    pub fn color(&self, normal: Hsla, hovered: Hsla, now_ms: f64, policy: MotionPolicy) -> Hsla {
        lerp_hsla(normal, hovered, self.progress(now_ms, policy))
    }
}

/// A loading placeholder pulse that all placeholders share, so that they stay in phase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkeletonPulse {
    pub period_ms: f64,
    pub min_alpha: f32,
    pub max_alpha: f32,
}

impl Default for SkeletonPulse {
    fn default() -> Self {
        Self {
            period_ms: 2000.0,
            min_alpha: 0.5,
            max_alpha: 1.0,
        }
    }
}

impl SkeletonPulse {
    /// The alpha at `now_ms`, a cosine wave from `min_alpha` at phase zero to `max_alpha` at
    /// half the period. Without motion, the alpha stays at the middle value.
    pub fn alpha(&self, now_ms: f64, policy: MotionPolicy) -> f32 {
        let span = self.max_alpha - self.min_alpha;
        if !self.is_animating(policy) {
            return self.min_alpha + 0.5 * span;
        }
        let phase = now_ms.rem_euclid(self.period_ms) / self.period_ms;
        let wave = 0.5 - 0.5 * (TAU * phase).cos();
        self.min_alpha + span * wave as f32
    }

    pub fn is_animating(&self, policy: MotionPolicy) -> bool {
        policy.animates() && self.period_ms > 0.0
    }
}

/// Applies a transform and opacity to child paint operations.
#[derive(Clone, Copy, Debug)]
pub struct TransformOpacityLayer {
    pub transform: TransformationMatrix,
    pub opacity: f32,
    pub is_active: bool,
}

impl TransformOpacityLayer {
    /// Paint the child directly when the layer is idle and has no effect.
    pub fn paint<R>(self, window: &mut Window, paint_child: impl FnOnce(&mut Window) -> R) -> R {
        if self.is_active || self.opacity < 1.0 || self.transform != TransformationMatrix::unit() {
            window.with_paint_transformation(self.transform, |window| {
                window.with_element_opacity(Some(self.opacity), paint_child)
            })
        } else {
            paint_child(window)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINEAR: MotionPreset = MotionPreset {
        duration_ms: 100.0,
        curve: MotionCurve::Linear,
    };

    #[test]
    fn presets_match_their_duration_and_curve() {
        for (preset, duration_ms, [x1, y1, x2, y2]) in [
            (PANEL_SLIDE, 300.0, [0.25, 0.1, 0.25, 1.0]),
            (SEGMENT_SLIDE, 250.0, [0.18, 0.22, 0.0, 1.0]),
            (TOGGLE_KNOB, 200.0, [0.27, 0.2, 0.25, 1.51]),
            (CHEVRON_ROTATE, 200.0, [0.25, 0.1, 0.25, 1.0]),
            (ROW_CHEVRON_ROTATE, 200.0, [0.42, 0.0, 0.58, 1.0]),
            (MODAL_FADE_SCALE, 150.0, [0.42, 0.0, 0.58, 1.0]),
            (QUICK_PANEL_FADE_SCALE, 120.0, [0.42, 0.0, 0.58, 1.0]),
            (POPOVER_SLIDE_FADE, 150.0, [0.42, 0.0, 0.58, 1.0]),
            (MASK_FADE, 150.0, [0.25, 0.1, 0.25, 1.0]),
        ] {
            assert_eq!(preset.duration_ms, duration_ms);
            assert_eq!(preset.curve, MotionCurve::CubicBezier { x1, y1, x2, y2 });
        }
    }

    #[test]
    fn mask_and_modal_fades_follow_their_curves_at_the_midpoint() {
        for (preset, midpoint) in [(MASK_FADE, 0.8024), (MODAL_FADE_SCALE, 0.5)] {
            let mut transition = ScalarTransition::default();
            transition.animate_to(1.0, 0.0, preset, MotionPolicy::LIVE);
            assert_eq!(transition.sample(0.0), 0.0);
            assert!((transition.sample(75.0) - midpoint).abs() < 1e-3);
            assert_eq!(transition.sample(150.0), 1.0);
        }
    }

    #[test]
    fn toggle_scalar_overshoots_and_finishes_at_the_target() {
        let mut transition = ScalarTransition::default();
        transition.animate_to(1.0, 0.0, TOGGLE_KNOB, MotionPolicy::LIVE);
        assert!(transition.sample(150.0) > 1.0);
        assert_eq!(transition.sample(200.0), 1.0);
        assert!(!transition.is_active(200.0));
    }

    #[test]
    fn policy_resolves_positive_and_nonpositive_durations() {
        for (policy, expected) in [
            (MotionPolicy::LIVE, 100.0),
            (MotionPolicy::INSTANT, 0.0),
            (MotionPolicy::REDUCED, 0.0),
        ] {
            assert_eq!(policy.resolve_duration_ms(100.0), expected);
            assert_eq!(policy.resolve_duration_ms(0.0), 0.0);
            assert_eq!(policy.resolve_duration_ms(-100.0), 0.0);
        }
    }

    #[test]
    fn first_target_settles_and_repeated_targets_keep_the_same_deadline() {
        let mut transition = ScalarTransition::default();
        transition.set_target(0.5, 10.0, LINEAR, MotionPolicy::LIVE);
        assert_eq!(transition.sample(10.0), 0.5);
        assert!(!transition.is_active(10.0));

        transition.set_target(1.0, 20.0, LINEAR, MotionPolicy::LIVE);
        transition.set_target(1.0, 70.0, LINEAR, MotionPolicy::LIVE);
        assert_eq!(transition.sample(70.0), 0.75);
        assert!(!transition.is_active(120.0));
    }

    #[test]
    fn reversal_keeps_the_current_value_and_scales_the_duration() {
        for (reverse_ms, duration_ms) in [(10.0, 25.0), (60.0, 60.0)] {
            let mut transition = ScalarTransition::default();
            transition.animate_to(1.0, 0.0, LINEAR, MotionPolicy::LIVE);
            let start = transition.sample(reverse_ms);
            transition.animate_to(0.0, reverse_ms, LINEAR, MotionPolicy::LIVE);
            assert_eq!(transition.sample(reverse_ms), start);
            assert_eq!(
                transition.sample(reverse_ms + duration_ms / 2.0),
                start / 2.0
            );
            assert!(!transition.is_active(reverse_ms + duration_ms));
        }

        let mut transition = ScalarTransition::default();
        transition.animate_to(1.0, 0.0, TOGGLE_KNOB, MotionPolicy::LIVE);
        let start = transition.sample(150.0);
        transition.animate_to(0.0, 150.0, LINEAR, MotionPolicy::LIVE);
        assert!(start > 1.0);
        assert_eq!(transition.sample(150.0), start);
        assert_eq!(transition.sample(200.0), start / 2.0);
        assert!(!transition.is_active(250.0));
    }

    #[test]
    fn closing_keeps_the_item_until_the_end_and_disables_input() {
        let mut presence = PresenceTransition::default();
        presence.open(String::from("item"), 0.0, LINEAR, MotionPolicy::LIVE);
        presence.close(100.0, LINEAR, MotionPolicy::LIVE);
        presence.advance(150.0);
        assert!(presence.is_mounted());
        assert!(!presence.accepts_input());
        assert_eq!(presence.item().map(String::as_str), Some("item"));
        assert_eq!(presence.progress(150.0), 0.5);
        presence.advance(200.0);
        assert!(!presence.is_mounted());
        assert!(!presence.is_active(200.0));
    }

    #[test]
    fn reopening_resumes_from_the_current_exit_progress() {
        let mut presence = PresenceTransition::default();
        presence.open("first", 0.0, LINEAR, MotionPolicy::LIVE);
        presence.close(100.0, LINEAR, MotionPolicy::LIVE);
        presence.open("second", 140.0, LINEAR, MotionPolicy::LIVE);
        assert_eq!(presence.progress(140.0), 0.6);
        assert_eq!(presence.progress(160.0), 0.8);
        assert_eq!(presence.progress(180.0), 1.0);
        presence.advance(180.0);
        assert!(!presence.is_active(180.0));
        assert!(presence.accepts_input());
        assert_eq!(presence.item(), Some(&"second"));
    }

    #[test]
    fn instant_and_reduced_policies_unmount_in_the_same_frame() {
        for policy in [MotionPolicy::INSTANT, MotionPolicy::REDUCED] {
            let mut presence = PresenceTransition::default();
            presence.open("item", 0.0, LINEAR, policy);
            assert_eq!(presence.progress(0.0), 1.0);
            presence.close(0.0, LINEAR, policy);
            assert!(!presence.is_mounted());
            assert!(!presence.accepts_input());
            assert!(!presence.is_active(0.0));
            assert_eq!(presence.progress(0.0), 0.0);
        }
    }
}

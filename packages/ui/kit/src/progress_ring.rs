//! A circular progress indicator with determinate and indeterminate modes.

use std::f32::consts::{FRAC_PI_2, TAU};

use ui::{
    Bounds, Canvas, Hsla, IntoElement, Path, PathBuilder, Pixels, Point, Styled, canvas, point, px,
};

use crate::motion::{EASE, MotionPolicy, MotionPreset, ScalarTransition};

/// The transition that a new determinate value uses.
pub const PROGRESS_RING_VALUE: MotionPreset = MotionPreset {
    duration_ms: 200.0,
    curve: EASE,
};
/// The time of one full turn of the indeterminate arc.
pub const PROGRESS_RING_TURN_MS: f64 = 1000.0;
/// The part of the circle that the indeterminate arc covers.
pub const PROGRESS_RING_INDETERMINATE_SPAN: f32 = 0.25;
/// The angle of the arc start: the top of the ring. Angles increase clockwise on the screen.
pub const PROGRESS_RING_START: f32 = -FRAC_PI_2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProgressRingMode {
    /// A fraction from `0.0` to `1.0`.
    Determinate(f32),
    Indeterminate,
}

/// The arc to draw, as a start angle and a clockwise sweep, both in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgressRingArc {
    pub start: f32,
    pub sweep: f32,
}

/// The mode and the value transition that one progress ring uses.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProgressRingState {
    indeterminate: bool,
    value: ScalarTransition,
}

impl ProgressRingState {
    /// Set the mode. A determinate value change animates from the current value. The first
    /// value and a change from the indeterminate mode settle at once.
    pub fn set_mode(&mut self, mode: ProgressRingMode, now_ms: f64, policy: MotionPolicy) {
        match mode {
            ProgressRingMode::Indeterminate => self.indeterminate = true,
            ProgressRingMode::Determinate(value) => {
                let value = if value.is_nan() {
                    0.0
                } else {
                    value.clamp(0.0, 1.0)
                };
                if std::mem::take(&mut self.indeterminate) {
                    self.value.snap_to(value);
                } else {
                    self.value
                        .set_target(value, now_ms, PROGRESS_RING_VALUE, policy);
                }
            }
        }
    }

    pub fn arc(&self, now_ms: f64, policy: MotionPolicy) -> ProgressRingArc {
        if !self.indeterminate {
            return ProgressRingArc {
                start: PROGRESS_RING_START,
                sweep: self.value.sample(now_ms).clamp(0.0, 1.0) * TAU,
            };
        }
        let turn = if policy.animates() {
            (now_ms.rem_euclid(PROGRESS_RING_TURN_MS) / PROGRESS_RING_TURN_MS) as f32
        } else {
            0.0
        };
        ProgressRingArc {
            start: PROGRESS_RING_START + turn * TAU,
            sweep: PROGRESS_RING_INDETERMINATE_SPAN * TAU,
        }
    }

    /// True while a value changes, and while the indeterminate arc turns.
    pub fn is_animating(&self, now_ms: f64, policy: MotionPolicy) -> bool {
        if self.indeterminate {
            policy.animates()
        } else {
            self.value.is_active(now_ms)
        }
    }
}

/// A ring element that draws a full track and the progress arc over it.
#[derive(Clone, Copy, Debug)]
pub struct ProgressRing {
    arc: ProgressRingArc,
    size: Pixels,
    stroke_width: Pixels,
    track_color: Hsla,
    color: Hsla,
}

impl ProgressRing {
    pub fn new(arc: ProgressRingArc, track_color: Hsla, color: Hsla) -> Self {
        Self {
            arc,
            size: px(24.0),
            stroke_width: px(2.0),
            track_color,
            color,
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    pub fn stroke_width(mut self, stroke_width: Pixels) -> Self {
        self.stroke_width = stroke_width;
        self
    }
}

impl IntoElement for ProgressRing {
    type Element = Canvas<()>;

    fn into_element(self) -> Self::Element {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let stroke = f32::from(self.stroke_width);
                let track = ProgressRingArc {
                    start: PROGRESS_RING_START,
                    sweep: TAU,
                };
                for (arc, color) in [(track, self.track_color), (self.arc, self.color)] {
                    if let Some(path) = ring_arc_path(bounds, stroke, arc) {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .size(self.size)
        .flex_none()
    }
}

/// Builds the stroke of `arc` centered in `bounds` from four cubic Bézier segments, each at
/// most a quarter turn. A full turn closes the contour.
pub fn ring_arc_path(
    bounds: Bounds<Pixels>,
    stroke: f32,
    arc: ProgressRingArc,
) -> Option<Path<Pixels>> {
    let sweep = arc.sweep.clamp(0.0, TAU);
    let radius = 0.5 * (f32::from(bounds.size.width).min(f32::from(bounds.size.height)) - stroke);
    if sweep <= 1e-4 || radius <= 0.0 || stroke <= 0.0 {
        return None;
    }
    let center = bounds.center();
    let at = |angle: f32, offset: f32| -> Point<Pixels> {
        let (sin, cos) = angle.sin_cos();
        point(
            center.x + px(radius * cos - offset * sin),
            center.y + px(radius * sin + offset * cos),
        )
    };
    let theta = sweep / 4.0;
    let handle = radius * (4.0 / 3.0) * (theta / 4.0).tan();
    let mut builder = PathBuilder::stroke(px(stroke));
    builder.move_to(at(arc.start, 0.0));
    for segment in 0..4 {
        let a0 = arc.start + theta * segment as f32;
        let a1 = a0 + theta;
        builder.cubic_bezier_to(at(a1, 0.0), at(a0, handle), at(a1, -handle));
    }
    if sweep >= TAU - 1e-4 {
        builder.close();
    }
    builder.build().ok()
}

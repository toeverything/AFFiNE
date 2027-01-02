//! Portable touch gesture recognizer driven strictly by caller-supplied monotonic timestamps.
//!
//! Zero wall-clock reads: every transition is a deterministic function of
//! `TouchEvent` inputs and monotonic millisecond timestamps (`now_ms: u64`).

use crate::{Direction, Pixels, Point, TouchEvent, TouchId, TouchPhase, point, px};
use smallvec::SmallVec;

/// Lifecycle phase of a direction-aware edge back gesture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BackPhase {
    /// Touch began in the logical inline-start edge zone and crossed pan slop inward.
    Start,
    /// Normalized back progress in `0.0..=1.0`.
    Progress(f32),
    /// Gesture was cancelled or released below commit criteria.
    Cancel,
    /// Gesture reached commit distance or inward velocity on release.
    Commit,
}

/// Locked scroll axis for single-finger pans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAxis {
    Horizontal,
    Vertical,
}

/// Nested scroll container handoff target for a single-finger pan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanHandoff {
    /// Current scroll container consumes the pan.
    Local,
    /// Current scroll container cannot scroll on the locked axis; hand off to parent.
    Parent,
}

/// High-level gesture emitted by [`TouchGestureRecognizer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchGesture {
    Tap {
        position: Point<Pixels>,
        count: u32,
    },
    DoubleTap {
        position: Point<Pixels>,
    },
    LongPress {
        position: Point<Pixels>,
    },
    LongPressDrag {
        position: Point<Pixels>,
    },
    LongPressEnd {
        position: Point<Pixels>,
    },
    PanStart {
        origin: Point<Pixels>,
        axis: Option<ScrollAxis>,
    },
    PanUpdate {
        position: Point<Pixels>,
        delta: Point<Pixels>,
        velocity: Point<Pixels>,
        axis: Option<ScrollAxis>,
        handoff: PanHandoff,
    },
    PanEnd {
        position: Point<Pixels>,
        velocity: Point<Pixels>,
        axis: Option<ScrollAxis>,
        cancelled: bool,
    },
    PinchStart {
        centroid: Point<Pixels>,
        distance: f32,
    },
    PinchUpdate {
        centroid: Point<Pixels>,
        translation: Point<Pixels>,
        scale_delta: f32,
        total_scale: f32,
    },
    PinchEnd {
        centroid: Point<Pixels>,
        total_scale: f32,
    },
    EdgeBack(BackPhase),
}

/// Threshold configuration for [`TouchGestureRecognizer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchGestureConfig {
    pub tap_slop_px: f32,
    pub double_tap_window_ms: u64,
    pub double_tap_slop_px: f32,
    pub long_press_duration_ms: u64,
    pub velocity_stale_ms: u64,
    pub edge_back_zone_px: f32,
    pub edge_back_commit_distance_px: f32,
    pub edge_back_commit_progress: f32,
    pub edge_back_commit_velocity_px_per_sec: f32,
    pub axis_lock_ratio: f32,
}

impl Default for TouchGestureConfig {
    fn default() -> Self {
        Self {
            tap_slop_px: 10.0,
            double_tap_window_ms: 300,
            double_tap_slop_px: 24.0,
            long_press_duration_ms: 500,
            velocity_stale_ms: 80,
            edge_back_zone_px: 24.0,
            edge_back_commit_distance_px: 96.0,
            edge_back_commit_progress: 0.45,
            edge_back_commit_velocity_px_per_sec: 420.0,
            axis_lock_ratio: 1.25,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ActiveTouch {
    id: TouchId,
    start_pos: Point<Pixels>,
    last_pos: Point<Pixels>,
    start_ms: u64,
    last_ms: u64,
    vel_anchor_pos: Point<Pixels>,
    vel_anchor_ms: u64,
    velocity: Point<Pixels>,
}

#[derive(Clone, Copy, Debug)]
struct LastTap {
    position: Point<Pixels>,
    end_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RecognizerMode {
    Idle,
    PossibleTap {
        edge_candidate: bool,
        long_press_fired: bool,
    },
    Panning {
        axis: Option<ScrollAxis>,
    },
    EdgeBack {
        direction: Direction,
        progress: f32,
    },
    Pinching {
        initial_distance: f32,
        last_distance: f32,
        last_centroid: Point<Pixels>,
        total_scale: f32,
    },
}

/// Deterministic touch gesture recognizer driven by scheduler timestamps (`now_ms`).
#[derive(Clone, Debug)]
pub struct TouchGestureRecognizer {
    config: TouchGestureConfig,
    touches: SmallVec<[ActiveTouch; 4]>,
    mode: RecognizerMode,
    last_tap: Option<LastTap>,
}

impl Default for TouchGestureRecognizer {
    fn default() -> Self {
        Self::new(TouchGestureConfig::default())
    }
}

impl TouchGestureRecognizer {
    pub fn new(config: TouchGestureConfig) -> Self {
        Self {
            config,
            touches: SmallVec::new(),
            mode: RecognizerMode::Idle,
            last_tap: None,
        }
    }

    /// Returns the active threshold configuration.
    #[inline]
    pub const fn config(&self) -> TouchGestureConfig {
        self.config
    }

    /// Number of currently active touch points.
    #[inline]
    pub fn active_touch_count(&self) -> usize {
        self.touches.len()
    }

    /// Returns whether `id` is part of the active gesture.
    #[inline]
    pub(crate) fn contains(&self, id: TouchId) -> bool {
        self.touches.iter().any(|t| t.id == id)
    }

    /// Cancels the active gesture and resets tracked gesture contacts to idle.
    pub(crate) fn cancel_active(
        &mut self,
        position: Option<Point<Pixels>>,
    ) -> Option<TouchGesture> {
        let fallback_pos = position
            .or_else(|| self.touches.first().map(|t| t.last_pos))
            .unwrap_or_default();
        let gesture = match self.mode {
            RecognizerMode::EdgeBack { .. } => Some(TouchGesture::EdgeBack(BackPhase::Cancel)),
            RecognizerMode::Pinching {
                last_centroid,
                total_scale,
                ..
            } => Some(TouchGesture::PinchEnd {
                centroid: last_centroid,
                total_scale,
            }),
            RecognizerMode::Panning { axis } => Some(TouchGesture::PanEnd {
                position: fallback_pos,
                velocity: Point::default(),
                axis,
                cancelled: true,
            }),
            RecognizerMode::PossibleTap { .. } | RecognizerMode::Idle => None,
        };
        self.touches.clear();
        self.mode = RecognizerMode::Idle;
        self.last_tap = None;
        gesture
    }

    /// Clears all active touch tracking and resets to idle.
    pub fn reset(&mut self) {
        self.touches.clear();
        self.mode = RecognizerMode::Idle;
        self.last_tap = None;
    }

    /// Feeds a [`TouchEvent`] at scheduler timestamp `now_ms` with both scroll axes enabled.
    pub fn feed(
        &mut self,
        event: &TouchEvent,
        now_ms: u64,
        direction: Direction,
        viewport_width: Pixels,
    ) -> SmallVec<[TouchGesture; 2]> {
        self.feed_with_scroll_bounds(event, now_ms, direction, viewport_width, true, true)
    }

    /// Feeds a [`TouchEvent`] at scheduler timestamp `now_ms` with explicit nested scroll capability.
    pub fn feed_with_scroll_bounds(
        &mut self,
        event: &TouchEvent,
        now_ms: u64,
        direction: Direction,
        viewport_width: Pixels,
        can_scroll_horizontal: bool,
        can_scroll_vertical: bool,
    ) -> SmallVec<[TouchGesture; 2]> {
        let mut out = SmallVec::new();
        match event.phase {
            TouchPhase::Started => {
                self.touches.retain(|t| t.id != event.id);
                self.touches.push(ActiveTouch {
                    id: event.id,
                    start_pos: event.position,
                    last_pos: event.position,
                    start_ms: now_ms,
                    last_ms: now_ms,
                    vel_anchor_pos: event.position,
                    vel_anchor_ms: now_ms,
                    velocity: Point::default(),
                });

                if self.touches.len() == 1 {
                    let edge_candidate = in_inline_start_edge(
                        event.position.x,
                        direction,
                        viewport_width,
                        self.config.edge_back_zone_px,
                    );
                    self.mode = RecognizerMode::PossibleTap {
                        edge_candidate,
                        long_press_fired: false,
                    };
                } else if self.touches.len() == 2 {
                    match self.mode {
                        RecognizerMode::EdgeBack { .. } => {
                            out.push(TouchGesture::EdgeBack(BackPhase::Cancel));
                        }
                        RecognizerMode::Panning { axis } => {
                            out.push(TouchGesture::PanEnd {
                                position: self.touches[0].last_pos,
                                velocity: Point::default(),
                                axis,
                                cancelled: true,
                            });
                        }
                        _ => {}
                    }
                    let (centroid, distance) =
                        pinch_metrics(self.touches[0].last_pos, self.touches[1].last_pos);
                    let safe_dist = distance.max(1.0);
                    self.mode = RecognizerMode::Pinching {
                        initial_distance: safe_dist,
                        last_distance: safe_dist,
                        last_centroid: centroid,
                        total_scale: 1.0,
                    };
                    out.push(TouchGesture::PinchStart {
                        centroid,
                        distance: safe_dist,
                    });
                }
            }
            TouchPhase::Moved => {
                let Some(idx) = self.touches.iter().position(|t| t.id == event.id) else {
                    return out;
                };
                let prev = self.touches[idx];
                let delta = point(
                    event.position.x - prev.last_pos.x,
                    event.position.y - prev.last_pos.y,
                );
                let sample_ms = now_ms.max(prev.last_ms);
                let (vel_anchor_pos, vel_anchor_ms) = if sample_ms > prev.last_ms {
                    (prev.last_pos, prev.last_ms)
                } else {
                    (prev.vel_anchor_pos, prev.vel_anchor_ms)
                };
                let dt_ms = sample_ms.saturating_sub(vel_anchor_ms);
                let velocity = if dt_ms > 0 {
                    let scale = 1000.0 / dt_ms as f32;
                    point(
                        px(f32::from(event.position.x - vel_anchor_pos.x) * scale),
                        px(f32::from(event.position.y - vel_anchor_pos.y) * scale),
                    )
                } else {
                    Point::default()
                };
                self.touches[idx].last_pos = event.position;
                self.touches[idx].last_ms = sample_ms;
                self.touches[idx].vel_anchor_pos = vel_anchor_pos;
                self.touches[idx].vel_anchor_ms = vel_anchor_ms;
                self.touches[idx].velocity = velocity;

                match self.mode {
                    RecognizerMode::PossibleTap {
                        edge_candidate,
                        long_press_fired,
                    } => {
                        if long_press_fired {
                            out.push(TouchGesture::LongPressDrag {
                                position: event.position,
                            });
                        } else {
                            let total_dx = f32::from(event.position.x - prev.start_pos.x);
                            let total_dy = f32::from(event.position.y - prev.start_pos.y);
                            let dist = total_dx.hypot(total_dy);
                            if dist > self.config.tap_slop_px {
                                let inward_dx = match direction {
                                    Direction::Ltr => total_dx,
                                    Direction::Rtl => -total_dx,
                                };
                                if edge_candidate
                                    && inward_dx > 0.0
                                    && inward_dx.abs()
                                        >= total_dy.abs() * self.config.axis_lock_ratio
                                {
                                    let progress = (inward_dx
                                        / self.config.edge_back_commit_distance_px)
                                        .clamp(0.0, 1.0);
                                    self.mode = RecognizerMode::EdgeBack {
                                        direction,
                                        progress,
                                    };
                                    out.push(TouchGesture::EdgeBack(BackPhase::Start));
                                    out.push(TouchGesture::EdgeBack(BackPhase::Progress(progress)));
                                } else {
                                    let axis =
                                        lock_axis(total_dx, total_dy, self.config.axis_lock_ratio);
                                    let handoff = resolve_handoff(
                                        axis,
                                        can_scroll_horizontal,
                                        can_scroll_vertical,
                                    );
                                    self.mode = RecognizerMode::Panning { axis };
                                    out.push(TouchGesture::PanStart {
                                        origin: prev.start_pos,
                                        axis,
                                    });
                                    out.push(TouchGesture::PanUpdate {
                                        position: event.position,
                                        delta,
                                        velocity,
                                        axis,
                                        handoff,
                                    });
                                }
                            } else if now_ms.saturating_sub(prev.start_ms)
                                >= self.config.long_press_duration_ms
                            {
                                self.mode = RecognizerMode::PossibleTap {
                                    edge_candidate,
                                    long_press_fired: true,
                                };
                                out.push(TouchGesture::LongPress {
                                    position: event.position,
                                });
                            }
                        }
                    }
                    RecognizerMode::Panning { axis } => {
                        let handoff =
                            resolve_handoff(axis, can_scroll_horizontal, can_scroll_vertical);
                        out.push(TouchGesture::PanUpdate {
                            position: event.position,
                            delta,
                            velocity,
                            axis,
                            handoff,
                        });
                    }
                    RecognizerMode::EdgeBack { direction: dir, .. } => {
                        let total_dx = f32::from(event.position.x - prev.start_pos.x);
                        let inward_dx = match dir {
                            Direction::Ltr => total_dx,
                            Direction::Rtl => -total_dx,
                        };
                        let progress =
                            (inward_dx / self.config.edge_back_commit_distance_px).clamp(0.0, 1.0);
                        self.mode = RecognizerMode::EdgeBack {
                            direction: dir,
                            progress,
                        };
                        out.push(TouchGesture::EdgeBack(BackPhase::Progress(progress)));
                    }
                    RecognizerMode::Pinching {
                        initial_distance,
                        last_distance,
                        last_centroid,
                        ..
                    } => {
                        if self.touches.len() >= 2 {
                            let (centroid, distance) =
                                pinch_metrics(self.touches[0].last_pos, self.touches[1].last_pos);
                            let safe_dist = distance.max(1.0);
                            let scale_delta = safe_dist / last_distance.max(1.0);
                            let total_scale = safe_dist / initial_distance.max(1.0);
                            let translation =
                                point(centroid.x - last_centroid.x, centroid.y - last_centroid.y);
                            self.mode = RecognizerMode::Pinching {
                                initial_distance,
                                last_distance: safe_dist,
                                last_centroid: centroid,
                                total_scale,
                            };
                            out.push(TouchGesture::PinchUpdate {
                                centroid,
                                translation,
                                scale_delta,
                                total_scale,
                            });
                        }
                    }
                    RecognizerMode::Idle => {}
                }
            }
            TouchPhase::Ended => {
                let removed = self
                    .touches
                    .iter()
                    .position(|t| t.id == event.id)
                    .map(|idx| self.touches.remove(idx));
                let Some(touch) = removed else {
                    return out;
                };
                let release_velocity =
                    if now_ms.saturating_sub(touch.last_ms) > self.config.velocity_stale_ms {
                        Point::default()
                    } else {
                        touch.velocity
                    };

                match self.mode {
                    RecognizerMode::PossibleTap {
                        long_press_fired, ..
                    } => {
                        if long_press_fired {
                            out.push(TouchGesture::LongPressEnd {
                                position: event.position,
                            });
                            self.mode = RecognizerMode::Idle;
                        } else {
                            let dist = distance_px(touch.start_pos, event.position);
                            let elapsed_long_press = now_ms.saturating_sub(touch.start_ms)
                                >= self.config.long_press_duration_ms;
                            if elapsed_long_press && dist <= self.config.tap_slop_px {
                                out.push(TouchGesture::LongPress {
                                    position: touch.start_pos,
                                });
                                out.push(TouchGesture::LongPressEnd {
                                    position: event.position,
                                });
                            } else if !elapsed_long_press && dist <= self.config.tap_slop_px {
                                let is_double = self.last_tap.is_some_and(|prev_tap| {
                                    now_ms.saturating_sub(prev_tap.end_ms)
                                        <= self.config.double_tap_window_ms
                                        && distance_px(prev_tap.position, event.position)
                                            <= self.config.double_tap_slop_px
                                });
                                if is_double {
                                    self.last_tap = None;
                                    out.push(TouchGesture::Tap {
                                        position: event.position,
                                        count: 2,
                                    });
                                    out.push(TouchGesture::DoubleTap {
                                        position: event.position,
                                    });
                                } else {
                                    self.last_tap = Some(LastTap {
                                        position: event.position,
                                        end_ms: now_ms,
                                    });
                                    out.push(TouchGesture::Tap {
                                        position: event.position,
                                        count: 1,
                                    });
                                }
                            }
                            self.mode = RecognizerMode::Idle;
                        }
                    }
                    RecognizerMode::Panning { axis } => {
                        out.push(TouchGesture::PanEnd {
                            position: event.position,
                            velocity: release_velocity,
                            axis,
                            cancelled: false,
                        });
                        if self.touches.is_empty() {
                            self.mode = RecognizerMode::Idle;
                        }
                    }
                    RecognizerMode::EdgeBack {
                        direction: dir,
                        progress,
                    } => {
                        let inward_vel = match dir {
                            Direction::Ltr => f32::from(release_velocity.x),
                            Direction::Rtl => -f32::from(release_velocity.x),
                        };
                        let commit = progress >= self.config.edge_back_commit_progress
                            || inward_vel >= self.config.edge_back_commit_velocity_px_per_sec;
                        out.push(TouchGesture::EdgeBack(if commit {
                            BackPhase::Commit
                        } else {
                            BackPhase::Cancel
                        }));
                        self.mode = RecognizerMode::Idle;
                    }
                    RecognizerMode::Pinching {
                        last_centroid,
                        total_scale,
                        ..
                    } => {
                        if self.touches.len() < 2 {
                            out.push(TouchGesture::PinchEnd {
                                centroid: last_centroid,
                                total_scale,
                            });
                            if let Some(rem) = self.touches.first_mut() {
                                rem.start_pos = rem.last_pos;
                                rem.start_ms = now_ms;
                                rem.last_ms = now_ms;
                                rem.vel_anchor_pos = rem.last_pos;
                                rem.vel_anchor_ms = now_ms;
                                rem.velocity = Point::default();
                                self.mode = RecognizerMode::Panning { axis: None };
                                out.push(TouchGesture::PanStart {
                                    origin: rem.last_pos,
                                    axis: None,
                                });
                            } else {
                                self.mode = RecognizerMode::Idle;
                            }
                        } else {
                            // Re-anchor remaining two fingers so scale does not jump.
                            let (centroid, distance) =
                                pinch_metrics(self.touches[0].last_pos, self.touches[1].last_pos);
                            let safe_dist = distance.max(1.0);
                            self.mode = RecognizerMode::Pinching {
                                initial_distance: (safe_dist / total_scale.max(1e-4)).max(1.0),
                                last_distance: safe_dist,
                                last_centroid: centroid,
                                total_scale,
                            };
                        }
                    }
                    RecognizerMode::Idle => {}
                }
            }
            TouchPhase::Cancelled => {
                if !self.contains(event.id) {
                    return out;
                }
                if let Some(gesture) = self.cancel_active(Some(event.position)) {
                    out.push(gesture);
                }
            }
        }
        out
    }

    /// Evaluates time-based gestures (such as `LongPress`) at scheduler timestamp `now_ms`.
    pub fn tick(&mut self, now_ms: u64) -> SmallVec<[TouchGesture; 2]> {
        let mut out = SmallVec::new();
        if let RecognizerMode::PossibleTap {
            edge_candidate,
            long_press_fired: false,
        } = self.mode
            && self.touches.len() == 1
        {
            let touch = self.touches[0];
            if now_ms.saturating_sub(touch.start_ms) >= self.config.long_press_duration_ms
                && distance_px(touch.start_pos, touch.last_pos) <= self.config.tap_slop_px
            {
                self.mode = RecognizerMode::PossibleTap {
                    edge_candidate,
                    long_press_fired: true,
                };
                out.push(TouchGesture::LongPress {
                    position: touch.last_pos,
                });
            }
        }
        out
    }
}

#[inline]
fn distance_px(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let dx = f32::from(b.x - a.x);
    let dy = f32::from(b.y - a.y);
    dx.hypot(dy)
}

#[inline]
fn pinch_metrics(a: Point<Pixels>, b: Point<Pixels>) -> (Point<Pixels>, f32) {
    let centroid = point(
        px((f32::from(a.x) + f32::from(b.x)) * 0.5),
        px((f32::from(a.y) + f32::from(b.y)) * 0.5),
    );
    (centroid, distance_px(a, b))
}

#[inline]
fn in_inline_start_edge(
    x: Pixels,
    direction: Direction,
    viewport_width: Pixels,
    zone_px: f32,
) -> bool {
    match direction {
        Direction::Ltr => f32::from(x) <= zone_px,
        Direction::Rtl => f32::from(viewport_width - x) <= zone_px,
    }
}

#[inline]
fn lock_axis(dx: f32, dy: f32, ratio: f32) -> Option<ScrollAxis> {
    let ax = dx.abs();
    let ay = dy.abs();
    if ax >= ay * ratio {
        Some(ScrollAxis::Horizontal)
    } else if ay >= ax * ratio {
        Some(ScrollAxis::Vertical)
    } else {
        None
    }
}

#[inline]
fn resolve_handoff(
    axis: Option<ScrollAxis>,
    can_scroll_horizontal: bool,
    can_scroll_vertical: bool,
) -> PanHandoff {
    match axis {
        Some(ScrollAxis::Horizontal) if !can_scroll_horizontal => PanHandoff::Parent,
        Some(ScrollAxis::Vertical) if !can_scroll_vertical => PanHandoff::Parent,
        _ => PanHandoff::Local,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TouchId, px};

    fn touch(id: u64, phase: TouchPhase, x: f32, y: f32) -> TouchEvent {
        TouchEvent {
            id: TouchId(id),
            phase,
            position: point(px(x), px(y)),
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }
    }

    #[test]
    fn coalesced_touch_timestamps_match_individual_fling_velocity_and_slop_return() {
        let samples: &[(f32, f32, u64)] = &[
            (100.0, 400.0, 1000),
            (100.0, 392.0, 1004),
            (100.0, 380.0, 1008),
            (100.0, 364.0, 1012),
            (100.0, 344.0, 1016),
            (100.0, 320.0, 1020),
        ];

        let mut recognizer = TouchGestureRecognizer::default();
        let dir = Direction::Ltr;
        let vw = px(390.0);
        let _ = recognizer.feed(
            &touch(1, TouchPhase::Started, samples[0].0, samples[0].1),
            samples[0].2,
            dir,
            vw,
        );
        for &(x, y, ts) in &samples[1..] {
            let _ = recognizer.feed(&touch(1, TouchPhase::Moved, x, y), ts, dir, vw);
        }
        let end_gestures =
            recognizer.feed(&touch(1, TouchPhase::Ended, 100.0, 320.0), 1024, dir, vw);
        let velocity_y = end_gestures
            .iter()
            .find_map(|g| match *g {
                TouchGesture::PanEnd { velocity, .. } => Some(f32::from(velocity.y)),
                _ => None,
            })
            .expect("expected PanEnd");
        assert!(
            velocity_y < -1000.0 && velocity_y > -8000.0,
            "upward fling velocity must stay negative and bounded, got {velocity_y}"
        );

        let mut slop_rec = TouchGestureRecognizer::default();
        let _ = slop_rec.feed(&touch(2, TouchPhase::Started, 100.0, 100.0), 2000, dir, vw);
        let _ = slop_rec.feed(&touch(2, TouchPhase::Moved, 100.0, 130.0), 2004, dir, vw);
        let _ = slop_rec.feed(&touch(2, TouchPhase::Moved, 100.0, 100.0), 2008, dir, vw);
        let ended = slop_rec.feed(&touch(2, TouchPhase::Ended, 100.0, 100.0), 2012, dir, vw);
        assert!(
            !ended.iter().any(|g| matches!(g, TouchGesture::Tap { .. })),
            "touch that exceeded slop and returned must not emit Tap: {ended:?}"
        );
    }

    #[test]
    fn two_finger_parallel_pan_produces_zero_false_pinch_zoom_in_both_orders() {
        let dir = Direction::Ltr;
        let vw = px(390.0);
        for a_first in [true, false] {
            let mut rec = TouchGestureRecognizer::default();
            let _ = rec.feed(&touch(1, TouchPhase::Started, 100.0, 200.0), 100, dir, vw);
            let _ = rec.feed(&touch(2, TouchPhase::Started, 200.0, 200.0), 100, dir, vw);

            let mut cumulative_scale = 1.0_f32;
            let mut clamped_zoom = 5.7_f32;
            for step in 1..=4 {
                let dy = step as f32 * 16.0;
                let ts = 100 + step as u64 * 16;
                let pair = if a_first {
                    [(1, 100.0, 200.0 + dy), (2, 200.0, 200.0 + dy)]
                } else {
                    [(2, 200.0, 200.0 + dy), (1, 100.0, 200.0 + dy)]
                };
                for (id, x, y) in pair {
                    let gestures = rec.feed(&touch(id, TouchPhase::Moved, x, y), ts, dir, vw);
                    for g in gestures {
                        if let TouchGesture::PinchUpdate { scale_delta, .. } = g {
                            cumulative_scale *= scale_delta;
                            clamped_zoom = (clamped_zoom * scale_delta).clamp(0.1, 6.0);
                        }
                    }
                }
                assert!(
                    (cumulative_scale - 1.0).abs() < 1e-5,
                    "a_first={a_first} step={step}: paired parallel pan must preserve 1.0 cumulative scale (got {cumulative_scale})"
                );
                assert!(
                    (clamped_zoom - 5.7).abs() < 1e-4,
                    "a_first={a_first} step={step}: paired parallel pan must not drift clamped zoom (got {clamped_zoom})"
                );
            }
        }
    }

    #[test]
    fn same_ms_coalesced_samples_recompute_velocity_from_prior_distinct_ms_anchor() {
        let dir = Direction::Ltr;
        let vw = px(390.0);

        // Case 1: rounded DOM timestamps collapse the last two samples to 1032ms.
        let mut rec = TouchGestureRecognizer::default();
        let _ = rec.feed(&touch(1, TouchPhase::Started, 100.0, 100.0), 1000, dir, vw);
        let _ = rec.feed(&touch(1, TouchPhase::Moved, 100.0, 120.0), 1016, dir, vw);
        for &(y, ts) in &[(124.0, 1020), (128.0, 1024), (127.5, 1032), (129.0, 1032)] {
            let _ = rec.feed(&touch(1, TouchPhase::Moved, 100.0, y), ts, dir, vw);
        }
        let ended = rec.feed(&touch(1, TouchPhase::Ended, 100.0, 129.0), 1036, dir, vw);
        let vel_y = ended
            .iter()
            .find_map(|g| match *g {
                TouchGesture::PanEnd { velocity, .. } => Some(f32::from(velocity.y)),
                _ => None,
            })
            .expect("expected PanEnd for rounded same-ms batch");
        assert!(
            (vel_y - 125.0).abs() < 1e-3,
            "rounded same-ms batch must recompute +125 px/s instead of stale -62.5, got {vel_y}"
        );

        // Case 2: all-zero child timestamps fall back to parent timestamp 1032ms.
        let mut rec2 = TouchGestureRecognizer::default();
        let _ = rec2.feed(&touch(2, TouchPhase::Started, 100.0, 100.0), 1000, dir, vw);
        let _ = rec2.feed(&touch(2, TouchPhase::Moved, 100.0, 120.0), 1016, dir, vw);
        for y in [119.0, 128.0, 136.0, 144.0] {
            let _ = rec2.feed(&touch(2, TouchPhase::Moved, 100.0, y), 1032, dir, vw);
        }
        let ended2 = rec2.feed(&touch(2, TouchPhase::Ended, 100.0, 144.0), 1036, dir, vw);
        let vel_y2 = ended2
            .iter()
            .find_map(|g| match *g {
                TouchGesture::PanEnd { velocity, .. } => Some(f32::from(velocity.y)),
                _ => None,
            })
            .expect("expected PanEnd for parent-ts fallback batch");
        assert!(
            (vel_y2 - 1500.0).abs() < 1e-3,
            "parent-ts fallback batch must recompute +1500 px/s instead of stale -62.5, got {vel_y2}"
        );
    }

    #[test]
    fn pinch_to_single_pan_handoff_resets_velocity_anchor_and_clamps_backward_ts() {
        let dir = Direction::Ltr;
        let vw = px(390.0);
        let mut rec = TouchGestureRecognizer::default();
        let _ = rec.feed(&touch(1, TouchPhase::Started, 100.0, 100.0), 1000, dir, vw);
        let _ = rec.feed(&touch(2, TouchPhase::Started, 200.0, 100.0), 1000, dir, vw);
        let _ = rec.feed(&touch(1, TouchPhase::Moved, 100.0, 180.0), 1016, dir, vw);
        // Lift second finger -> PinchEnd + PanStart with reset anchor at (100, 180)@1020.
        let _ = rec.feed(&touch(2, TouchPhase::Ended, 200.0, 100.0), 1020, dir, vw);

        // Out-of-order / backward timestamp must clamp to 1020 and keep zero velocity.
        let clamped = rec.feed(&touch(1, TouchPhase::Moved, 100.0, 185.0), 1010, dir, vw);
        let clamped_vel_y = clamped
            .iter()
            .find_map(|g| match *g {
                TouchGesture::PanUpdate { velocity, .. } => Some(f32::from(velocity.y)),
                _ => None,
            })
            .expect("expected PanUpdate on clamped move");
        assert_eq!(
            clamped_vel_y, 0.0,
            "backward timestamp right after handoff must not inherit pre-pinch velocity"
        );

        // Next forward tick computes velocity cleanly from post-handoff anchor.
        let next = rec.feed(&touch(1, TouchPhase::Moved, 100.0, 200.0), 1040, dir, vw);
        let next_vel_y = next
            .iter()
            .find_map(|g| match *g {
                TouchGesture::PanUpdate { velocity, .. } => Some(f32::from(velocity.y)),
                _ => None,
            })
            .expect("expected PanUpdate on forward move");
        assert!(
            (next_vel_y - 750.0).abs() < 1e-3,
            "expected +750 px/s from post-handoff anchor, got {next_vel_y}"
        );
    }

    #[test]
    fn cancel_guards_unknown_id_and_clears_residual_pinch_contacts() {
        let dir = Direction::Ltr;
        let vw = px(390.0);
        let mut rec = TouchGestureRecognizer::default();

        // Unknown ID cancel must not abort an active pinch.
        assert!(
            rec.feed(&touch(10, TouchPhase::Started, 80.0, 120.0), 0, dir, vw)
                .is_empty()
        );
        assert!(matches!(
            rec.feed(&touch(11, TouchPhase::Started, 160.0, 120.0), 10, dir, vw)
                .as_slice(),
            [TouchGesture::PinchStart { .. }]
        ));
        assert!(
            rec.feed(&touch(99, TouchPhase::Cancelled, 10.0, 10.0), 15, dir, vw)
                .is_empty()
        );
        assert_eq!(rec.active_touch_count(), 2);
        assert!(matches!(
            rec.feed(&touch(11, TouchPhase::Moved, 200.0, 120.0), 20, dir, vw)
                .as_slice(),
            [TouchGesture::PinchUpdate { .. }]
        ));

        // Cancelling finger 10 emits PinchEnd once and clears all recognizer contacts.
        assert!(matches!(
            rec.feed(&touch(10, TouchPhase::Cancelled, 80.0, 120.0), 30, dir, vw)
                .as_slice(),
            [TouchGesture::PinchEnd { .. }]
        ));
        assert_eq!(rec.active_touch_count(), 0);

        // Residual finger 11 produces no gestures. New finger 13 taps cleanly without pinching.
        assert!(
            rec.feed(&touch(11, TouchPhase::Moved, 50.0, 50.0), 40, dir, vw)
                .is_empty()
        );
        assert!(
            rec.feed(&touch(13, TouchPhase::Started, 300.0, 120.0), 50, dir, vw)
                .is_empty()
        );
        assert_eq!(rec.active_touch_count(), 1);
        assert!(
            rec.feed(&touch(11, TouchPhase::Ended, 50.0, 50.0), 60, dir, vw)
                .is_empty()
        );
        assert_eq!(
            rec.feed(&touch(13, TouchPhase::Ended, 300.0, 120.0), 70, dir, vw)
                .as_slice(),
            &[TouchGesture::Tap {
                position: point(px(300.0), px(120.0)),
                count: 1,
            }]
        );
    }
}

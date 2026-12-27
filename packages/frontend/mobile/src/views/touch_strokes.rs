//! Single-source ownership tracking for touch gesture strokes (`TouchStrokeId`).

use ui::{
    Context, DispatchPhase, HitboxBehavior, HitboxId, IntoElement, Styled, TouchEvent,
    TouchGesture, TouchStrokeId, Window, canvas,
};

use super::MobileShellView;
use crate::state::MobileAppState;

/// Maximum number of unconsumed strokes retained per claim set before the oldest is evicted.
const MAX_CLAIMED_STROKES: usize = 8;

/// Tracks `TouchStrokeId` values claimed by one view's hitbox and consumes their gestures per
/// stroke in FIFO order so releasing one stroke never drops another active stroke.
#[derive(Default)]
pub(super) struct TouchStrokeClaims {
    strokes: Vec<TouchStrokeId>,
}

impl TouchStrokeClaims {
    /// Register `stroke` in FIFO order, deduplicating and evicting the oldest entry past the cap.
    pub(super) fn claim(&mut self, stroke: TouchStrokeId) {
        if !self.strokes.contains(&stroke) {
            if self.strokes.len() >= MAX_CLAIMED_STROKES {
                self.strokes.remove(0);
            }
            self.strokes.push(stroke);
        }
    }

    /// Remove `stroke` from the claimed set.
    pub(super) fn release(&mut self, stroke: TouchStrokeId) {
        self.strokes.retain(|&s| s != stroke);
    }

    /// Drop every claimed stroke (used when a view closes or a modal covers it).
    pub(super) fn clear(&mut self) {
        self.strokes.clear();
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.strokes.is_empty()
    }

    #[cfg(test)]
    pub(super) fn as_slice(&self) -> &[TouchStrokeId] {
        &self.strokes
    }

    /// Drain gestures for each claimed stroke in FIFO order, invoking `on_gesture` per gesture.
    /// Returning `false` releases only that stroke immediately without affecting other strokes.
    /// After draining, retains only `window.touch_stroke()` while touches remain active.
    pub(super) fn drain_where(
        &mut self,
        window: &mut Window,
        mut on_gesture: impl FnMut(TouchStrokeId, TouchGesture) -> bool,
    ) {
        if self.strokes.is_empty() {
            return;
        }
        let owned = self.strokes.clone();
        let active = window.touch_stroke();
        for stroke in owned {
            let mut released = false;
            for gesture in window.take_touch_gestures_where(|id| id == stroke) {
                if !on_gesture(stroke, gesture) {
                    released = true;
                }
            }
            if released {
                self.release(stroke);
            }
        }
        if window.active_touch_count() > 0 {
            self.strokes.retain(|&s| s == active);
        } else {
            self.strokes.clear();
        }
    }

    /// Collect all gestures for claimed strokes in FIFO order and prune inactive strokes.
    pub(super) fn take_claimed(&mut self, window: &mut Window) -> Vec<TouchGesture> {
        if self.strokes.is_empty() {
            return Vec::new();
        }
        let owned = self.strokes.clone();
        let active = window.touch_stroke();
        let mut out = Vec::new();
        for stroke in owned {
            out.extend(window.take_touch_gestures_where(|id| id == stroke));
        }
        if window.active_touch_count() > 0 {
            self.strokes.retain(|&s| s == active);
        } else {
            self.strokes.clear();
        }
        out
    }
}

/// Register a capture-phase `TouchEvent` listener that claims the stroke only when `box_id` is
/// topmost at the touch point (never piercing an overlay, menu, or sheet above it).
pub(super) fn claim_touch_stroke_on_hitbox(
    box_id: HitboxId,
    view: ui::WeakEntity<MobileShellView>,
    can_claim: fn(&MobileAppState) -> bool,
    on_claim: fn(&mut MobileShellView, TouchStrokeId),
    window: &mut Window,
) {
    window.on_mouse_event(move |_: &TouchEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture && box_id.is_topmost(window) {
            let stroke = window.touch_stroke();
            let _ = view.update(cx, |this, _| {
                if can_claim(&this.state) {
                    on_claim(this, stroke);
                }
            });
        }
    });
}

/// Full-size transparent overlay that claims a touch stroke when its hitbox is topmost.
pub(super) fn stroke_claim_overlay(
    can_claim: fn(&MobileAppState) -> bool,
    on_claim: fn(&mut MobileShellView, TouchStrokeId),
    cx: &Context<MobileShellView>,
) -> impl IntoElement {
    let view = cx.entity().downgrade();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
        move |_, box_id, window, _| {
            claim_touch_stroke_on_hitbox(box_id, view.clone(), can_claim, on_claim, window);
        },
    )
    .absolute()
    .inset_0()
}

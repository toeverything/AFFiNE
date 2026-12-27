//! Host-owned line toast: short text-only messages near the bottom of the window.
//!
//! The state keeps at most two toasts. A new toast fades the one before it out at once and
//! removes the oldest when two are already mounted. A toast fades and slides in 100 ms after it is
//! shown, stays for 3000 ms from the show, and fades out over 300 ms. It has no hover pause, no
//! close button, and no action. Its text wraps inside `min(480, viewport width - 32)` px.
//! It sits `78` px above the window bottom or the keyboard, and at least `16` px above the bars
//! that a host fixes to the window bottom ([`line_toast_bottom`]).

use ui::{
    AnyElement, App, BoxShadow, Direction, Hsla, IntoElement, Motion, ParentElement, RenderOnce,
    SharedString, Styled, TextAlign, ViewElement, Window, div, px,
};

use crate::{
    LogicalStyled, MotionPolicy,
    motion::{LINE_TOAST_FADE, MotionPreset},
};

use super::slot::PaintSlot;

/// Time from the show of a toast to the start of its fade-in.
pub const LINE_TOAST_ENTER_DELAY_MS: f64 = 100.0;
/// Time from the show of a toast to the start of its fade-out.
pub const LINE_TOAST_DURATION_MS: f64 = 3_000.0;
/// Largest width of a toast in pixels.
pub const LINE_TOAST_MAX_WIDTH_PX: f32 = 480.0;
/// Smallest gap between a toast and each side of the window in pixels.
pub const LINE_TOAST_EDGE_PX: f32 = 16.0;
/// Distance from the bottom of the window to the bottom of the toasts in pixels.
pub const LINE_TOAST_BOTTOM_PX: f32 = 78.0;
/// Most toasts that stay mounted at the same time.
const LINE_TOAST_LIMIT: usize = 2;

/// Distance from the bottom of the window to the bottom of the toasts.
///
/// `bottom_chrome` is the height of the bars that the host fixes to the window bottom, with the
/// bottom safe area under them. `keyboard` is the height of the software keyboard. The toasts stay
/// [`LINE_TOAST_BOTTOM_PX`] above the keyboard or the window bottom, as the fixed `0.27.5`
/// container does, and move up to keep [`LINE_TOAST_EDGE_PX`] above higher bars.
/// A negative or non-finite input counts as `0`.
pub fn line_toast_bottom(bottom_chrome: f32, keyboard: f32) -> f32 {
    let inset = |value: f32| {
        if value.is_finite() {
            value.max(0.0)
        } else {
            0.0
        }
    };
    (LINE_TOAST_BOTTOM_PX + inset(keyboard)).max(inset(bottom_chrome) + LINE_TOAST_EDGE_PX)
}

/// Width limit of a toast in a window of `viewport_width` px.
pub fn line_toast_max_width(viewport_width: f32) -> f32 {
    LINE_TOAST_MAX_WIDTH_PX.min((viewport_width - 2.0 * LINE_TOAST_EDGE_PX).max(0.0))
}

/// Colors of a line toast: the tooltip surface with white text in both themes.
#[derive(Clone, Debug)]
pub struct LineToastPalette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub shadow: Vec<BoxShadow>,
}

/// The toast surface with its text, wrapped inside `max_width` px.
///
/// The editor places its own transient messages with this surface, so every line toast of the
/// shells and the editor has the same padding, text, and wrap rules.
pub fn line_toast_surface(
    message: SharedString,
    palette: &LineToastPalette,
    max_width: f32,
) -> ui::Div {
    let mut surface = div()
        .px(px(16.0))
        .py(px(10.0))
        .rounded(px(8.0))
        .bg(palette.background)
        .shadow(palette.shadow.iter().cloned().collect())
        .text_align(TextAlign::Center)
        .text_size(px(14.0))
        .text_color(palette.foreground)
        .child(message);
    surface.style().max_size.width = Some(px(max_width).into());
    surface
}

#[derive(Clone, Debug)]
struct LineToastEntry {
    id: u64,
    message: SharedString,
    enter: Motion,
    exit: Option<Motion>,
    /// Time when the toast unmounts; `exit_at + 300 ms` once its exit started.
    remove_at_ms: f64,
}

impl LineToastEntry {
    fn exit_at_ms(&self) -> f64 {
        self.exit.map_or(self.remove_at_ms, |exit| exit.start_ms)
    }

    fn opacity(&self, now_ms: f64) -> f32 {
        match self.exit {
            Some(exit) if now_ms >= exit.start_ms => exit.value_at(now_ms) as f32,
            _ => self.enter.value_at(now_ms) as f32,
        }
    }

    fn start_exit(&mut self, now_ms: f64, policy: MotionPolicy) {
        if self.exit.is_some_and(|exit| exit.start_ms <= now_ms) {
            return;
        }
        let from = self.enter.value_at(now_ms);
        // Fading out from a partial fade-in takes the share of the time that the fade-in took,
        // as a reversed CSS transition does.
        let duration = resolve(LINE_TOAST_FADE, policy) * from.clamp(0.25, 1.0);
        self.exit = Some(Motion::new(
            from,
            0.0,
            LINE_TOAST_FADE.curve,
            now_ms,
            duration,
        ));
        self.remove_at_ms = now_ms + duration;
    }
}

fn resolve(preset: MotionPreset, policy: MotionPolicy) -> f64 {
    f64::from(policy.resolve_duration_ms(preset.duration_ms))
}

/// Evaluated paint values of one mounted toast.
#[derive(Clone, Debug, PartialEq)]
pub struct LineToastView {
    pub id: u64,
    pub message: SharedString,
    pub opacity: f32,
    /// Downward offset as a share of the toast height (`1.0` before the fade-in, `0.0` after).
    pub offset_fraction: f32,
}

/// Pure scheduler-driven state of the line toasts of one window.
#[derive(Debug, Default)]
pub struct LineToastState {
    next_id: u64,
    entries: Vec<LineToastEntry>,
}

impl LineToastState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Show `message`. The toast before it fades out at once.
    pub fn show(
        &mut self,
        message: impl Into<SharedString>,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> u64 {
        self.advance(now_ms);
        if self.entries.len() >= LINE_TOAST_LIMIT {
            self.entries.remove(0);
        }
        for entry in &mut self.entries {
            entry.start_exit(now_ms, policy);
        }
        self.next_id += 1;
        let delay = if policy.animates() {
            LINE_TOAST_ENTER_DELAY_MS
        } else {
            0.0
        };
        let enter = Motion::new(
            0.0,
            1.0,
            LINE_TOAST_FADE.curve,
            now_ms + delay,
            resolve(LINE_TOAST_FADE, policy),
        );
        let exit_at = now_ms + LINE_TOAST_DURATION_MS;
        let exit = Motion::new(
            1.0,
            0.0,
            LINE_TOAST_FADE.curve,
            exit_at,
            resolve(LINE_TOAST_FADE, policy),
        );
        self.entries.push(LineToastEntry {
            id: self.next_id,
            message: message.into(),
            enter,
            exit: Some(exit),
            remove_at_ms: exit_at + resolve(LINE_TOAST_FADE, policy),
        });
        self.next_id
    }

    /// Unmount the toasts whose fade-out ended. Returns `true` when one unmounted.
    pub fn advance(&mut self, now_ms: f64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| now_ms < entry.remove_at_ms);
        self.entries.len() != before
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The text of the newest toast that has not started to fade out.
    pub fn message(&self, now_ms: f64) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|entry| now_ms < entry.exit_at_ms())
            .map(|entry| entry.message.as_ref())
    }

    pub fn is_animating(&self, now_ms: f64) -> bool {
        self.entries.iter().any(|entry| {
            !entry.enter.is_finished(now_ms) && now_ms >= entry.enter.start_ms
                || entry
                    .exit
                    .is_some_and(|exit| now_ms >= exit.start_ms && !exit.is_finished(now_ms))
        })
    }

    /// Milliseconds until the next fade starts or a toast unmounts.
    pub fn next_wakeup_ms(&self, now_ms: f64) -> Option<f64> {
        self.entries
            .iter()
            .flat_map(|entry| {
                [
                    entry.enter.start_ms,
                    entry.exit.map_or(f64::INFINITY, |exit| exit.start_ms),
                    entry.remove_at_ms,
                ]
            })
            .filter(|at| at.is_finite() && *at > now_ms)
            .map(|at| at - now_ms)
            .min_by(f64::total_cmp)
    }

    /// Mounted toasts from oldest to newest.
    pub fn views(&self, now_ms: f64) -> Vec<LineToastView> {
        self.entries
            .iter()
            .filter(|entry| now_ms < entry.remove_at_ms)
            .map(|entry| LineToastView {
                id: entry.id,
                message: entry.message.clone(),
                opacity: entry.opacity(now_ms).clamp(0.0, 1.0),
                offset_fraction: (1.0 - entry.enter.value_at(now_ms) as f32).clamp(0.0, 1.0),
            })
            .collect()
    }
}

/// Overlay that paints the line toasts of a [`LineToastState`] centered near the window bottom.
///
/// It takes no pointer input, so presses reach the content under it.
pub struct LineToastLayer {
    toasts: Vec<LineToastView>,
    palette: LineToastPalette,
    bottom_px: f32,
    #[cfg(any(test, feature = "harness"))]
    snapshot: Option<(ui::SnapshotId, Option<ui::SnapshotId>)>,
}

impl LineToastLayer {
    pub fn new(state: &LineToastState, palette: LineToastPalette, now_ms: f64) -> Self {
        Self {
            toasts: state.views(now_ms),
            palette,
            bottom_px: LINE_TOAST_BOTTOM_PX,
            #[cfg(any(test, feature = "harness"))]
            snapshot: None,
        }
    }

    /// Distance from the bottom of the layer to the bottom of the toasts.
    pub fn bottom(mut self, bottom_px: f32) -> Self {
        self.bottom_px = bottom_px;
        self
    }

    /// Harness snapshot ID of the newest toast (for example `ui::snap_id!("desktop.line_toast")`).
    #[cfg(any(test, feature = "harness"))]
    pub fn snapshot(mut self, id: ui::SnapshotId, parent: Option<ui::SnapshotId>) -> Self {
        self.snapshot = Some((id, parent));
        self
    }

    /// No-op outside `test` and `harness` builds so snapshot IDs stay out of shipping binaries.
    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    pub fn snapshot(self, _id: ui::SnapshotId, _parent: Option<ui::SnapshotId>) -> Self {
        self
    }
}

impl IntoElement for LineToastLayer {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self).into_any_element()
    }
}

impl RenderOnce for LineToastLayer {
    fn render(self, window: &mut Window, _app: &mut App) -> impl IntoElement {
        if self.toasts.is_empty() {
            return div().into_any_element();
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        let max_width = line_toast_max_width(viewport_width);
        #[cfg(any(test, feature = "harness"))]
        let newest = self.toasts.len() - 1;
        let mut layer = div().absolute().inset_0();
        for (index, toast) in self.toasts.into_iter().enumerate() {
            #[cfg(not(any(test, feature = "harness")))]
            let _ = index;
            let surface = line_toast_surface(toast.message.clone(), &self.palette, max_width);
            #[cfg(any(test, feature = "harness"))]
            let surface = match self.snapshot.as_ref().filter(|_| index == newest) {
                Some((id, parent)) => {
                    use ui::InteractiveElement;
                    surface
                        .id(ui::ElementId::Name(id.clone().into()))
                        .snapshot(id.clone(), parent.clone())
                        .snapshot_text(toast.message.clone())
                        .into_any_element()
                }
                None => surface.into_any_element(),
            };
            layer = layer.child(
                div()
                    .absolute()
                    .bottom(px(self.bottom_px))
                    .inset_s(px(0.0), Direction::Ltr)
                    .inset_e(px(0.0), Direction::Ltr)
                    .flex()
                    .justify_center()
                    .child(PaintSlot {
                        offset_fraction: toast.offset_fraction,
                        opacity: toast.opacity,
                        scale: 1.0,
                        child: surface.into_any_element(),
                    }),
            );
        }
        layer.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toasts_fade_in_after_the_delay_and_out_after_the_duration() {
        let mut state = LineToastState::new();
        state.show("Moved to trash", 0.0, MotionPolicy::LIVE);
        for (now, opacity, offset) in [
            (0.0, 0.0, 1.0),
            (100.0, 0.0, 1.0),
            (250.0, 0.8024, 0.1976),
            (400.0, 1.0, 0.0),
            (3_000.0, 1.0, 0.0),
            (3_150.0, 0.1976, 0.0),
        ] {
            let view = &state.views(now)[0];
            assert!((view.opacity - opacity).abs() < 1e-3, "{now}: {view:?}");
            assert!(
                (view.offset_fraction - offset).abs() < 1e-3,
                "{now}: {view:?}"
            );
        }
        assert_eq!(state.message(2_999.0), Some("Moved to trash"));
        assert_eq!(state.message(3_000.0), None);
        assert!(!state.advance(3_299.0));
        assert!(state.advance(3_300.0));
        assert!(state.is_empty());
    }

    #[test]
    fn a_new_toast_fades_the_previous_one_and_drops_the_oldest_of_two() {
        let mut state = LineToastState::new();
        state.show("first", 0.0, MotionPolicy::LIVE);
        state.show("second", 1_000.0, MotionPolicy::LIVE);
        let views = state.views(1_150.0);
        assert_eq!(views.len(), 2);
        assert!((views[0].opacity - 0.1976).abs() < 1e-3);
        state.show("third", 1_200.0, MotionPolicy::LIVE);
        let messages: Vec<_> = state
            .views(1_200.0)
            .into_iter()
            .map(|view| view.message)
            .collect();
        assert_eq!(messages, ["second", "third"]);
        assert_eq!(state.message(1_200.0), Some("third"));
        // The second toast fades from its partial fade-in over the shorter reversed time.
        let second = &state.views(1_200.0)[0];
        assert!(second.opacity < 1.0 && second.opacity > 0.0);
        assert_eq!(state.views(1_500.0).len(), 1);
    }

    #[test]
    fn wakeups_cover_the_fade_starts_and_the_unmount() {
        let mut state = LineToastState::new();
        state.show("saved", 0.0, MotionPolicy::LIVE);
        for (now, wait) in [
            (0.0, Some(100.0)),
            (100.0, Some(2_900.0)),
            (3_000.0, Some(300.0)),
            (3_300.0, None),
        ] {
            assert_eq!(state.next_wakeup_ms(now), wait, "{now}");
        }
        let mut instant = LineToastState::new();
        instant.show("saved", 0.0, MotionPolicy::INSTANT);
        assert_eq!(instant.views(0.0)[0].opacity, 1.0);
        assert_eq!(instant.message(2_999.0), Some("saved"));
        assert_eq!(instant.message(3_000.0), None);
        assert!(!instant.is_animating(0.0));
        assert!(instant.advance(3_000.0));
    }

    #[test]
    fn the_bottom_keeps_the_js_offset_and_clears_the_bottom_bars() {
        // (bars with the safe area under them, keyboard, bottom)
        for (chrome, keyboard, bottom) in [
            (0.0, 0.0, 78.0),
            (34.0, 0.0, 78.0),
            (49.0, 0.0, 78.0),
            (62.0, 0.0, 78.0),
            (49.0 + 34.0, 0.0, 99.0),
            (62.0 + 24.0, 0.0, 102.0),
            (34.0, 336.0, 414.0),
            (0.0, -5.0, 78.0),
            (f32::NAN, f32::NAN, 78.0),
            (f32::INFINITY, f32::INFINITY, 78.0),
        ] {
            assert_eq!(
                line_toast_bottom(chrome, keyboard),
                bottom,
                "{chrome} {keyboard}"
            );
        }
    }

    #[test]
    fn the_width_limit_keeps_a_gap_on_narrow_windows() {
        for (viewport, limit) in [(1280.0, 480.0), (390.0, 358.0), (20.0, 0.0)] {
            assert_eq!(line_toast_max_width(viewport), limit);
        }
    }
}

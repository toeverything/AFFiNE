//! Pure scheduler-driven state machine for the desktop notification stack.

use ui::Direction;

use crate::motion::{MotionPolicy, NOTIFICATION_SLIDE, ScalarTransition};

use super::{
    CloseCause, ClosedNotice, Notification, NotificationId,
    entry::{EntryPhase, StackEntry, SwipeAxis, SwipeGesture},
};

/// Maximum number of cards visible in the desktop stack at once.
pub const DESKTOP_VISIBLE_COUNT: usize = 3;
/// Default auto-close lifetime in milliseconds.
pub const DEFAULT_DURATION_MS: f64 = 4_000.0;
/// Exit unmount cutoff in milliseconds (truncates the 400 ms `ease` exit at ~0.8024 progress).
pub const UNMOUNT_DELAY_MS: f64 = 200.0;
/// Vertical gap between cards in pixels (both collapsed peek step and expanded gap).
pub const DESKTOP_STACK_GAP_PX: f32 = 14.0;
/// Distance from the bottom and inline-end viewport edges in pixels.
pub const DESKTOP_EDGE_OFFSET_PX: f32 = 24.0;
/// Standard desktop notification card width in pixels.
pub const DESKTOP_CARD_WIDTH_PX: f32 = 380.0;
/// Fallback card height in pixels before the first layout measurement arrives.
const FALLBACK_CARD_HEIGHT_PX: f32 = 58.0;
/// Scale step per depth slot in the collapsed stack (`1.0 - 0.05 * index`).
const COLLAPSED_SCALE_STEP: f32 = 0.05;
/// Swipe displacement in pixels that commits a dismiss.
pub const SWIPE_DISMISS_THRESHOLD_PX: f32 = 45.0;
/// Swipe velocity in pixels per millisecond that commits a dismiss.
pub const SWIPE_VELOCITY_THRESHOLD_PX_PER_MS: f32 = 0.11;

/// Evaluated layout, transform, and opacity for one card in the desktop notification stack.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesktopNotificationCardLayout {
    pub stack_index: usize,
    pub visible: bool,
    pub accepts_input: bool,
    /// Layout distance in pixels above the bottom edge of the stack container.
    pub bottom_offset_px: f32,
    pub translate_x: f32,
    pub translate_y: f32,
    pub scale: f32,
    pub opacity: f32,
    pub exit_progress: f32,
    /// Interpolated height clip while collapsed or transitioning between collapsed and expanded.
    pub collapsed_height_px: Option<f32>,
    /// Current layout height estimate in pixels (for container hover bounds).
    pub height_px: f32,
}

/// Read-only view of one mounted notification entry for rendering.
#[derive(Debug)]
pub struct DesktopNotificationEntryView<'a> {
    pub id: NotificationId,
    pub key: Option<&'static str>,
    pub notification: &'a Notification,
    pub layout: DesktopNotificationCardLayout,
}

/// Pure scheduler-driven state of a desktop notification stack.
#[derive(Debug, Default)]
pub struct DesktopNotificationState {
    next_id: u64,
    entries: Vec<StackEntry>,
    hovered: bool,
    expanded_by_hotkey: bool,
    interacting: bool,
    window_hidden: bool,
    expand_motion: ScalarTransition,
    swipe: Option<SwipeGesture>,
    pending_closed: Vec<ClosedNotice>,
}

impl DesktopNotificationState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a new notification at the front of the stack.
    pub fn notify(
        &mut self,
        notification: Notification,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> NotificationId {
        self.insert_entry(None, notification, now_ms, policy)
    }

    /// Enqueue or update in place a keyed notification.
    ///
    /// When an active entry with the same `key` already exists, its content (including checkbox
    /// state, actions, and tone) and remaining lifetime are updated in place without re-entering.
    pub fn notify_keyed(
        &mut self,
        key: &'static str,
        notification: Notification,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> NotificationId {
        let paused = self.is_paused();
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.is_active() && entry.key == Some(key))
        {
            let duration_ms = notification.duration_ms;
            entry.notification = notification;
            if let EntryPhase::Active {
                remaining_ms,
                counting_since_ms,
                ..
            } = &mut entry.phase
            {
                *remaining_ms = duration_ms;
                *counting_since_ms = (!paused && duration_ms.is_finite()).then_some(now_ms);
            }
            return entry.id;
        }
        self.insert_entry(Some(key), notification, now_ms, policy)
    }

    /// Dismiss a notification by ID.
    pub fn dismiss(&mut self, id: NotificationId, now_ms: f64, policy: MotionPolicy) -> bool {
        self.close_entry(
            id,
            CloseCause::Programmatic,
            (0.0, 0.0),
            None,
            1.0,
            now_ms,
            policy,
        )
    }

    /// Dismiss a notification via the card close button.
    pub fn dismiss_by_user(
        &mut self,
        id: NotificationId,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        self.close_entry(
            id,
            CloseCause::UserDismiss,
            (0.0, 0.0),
            None,
            1.0,
            now_ms,
            policy,
        )
    }

    /// Dismiss an active keyed notification.
    pub fn dismiss_keyed(&mut self, key: &str, now_ms: f64, policy: MotionPolicy) -> bool {
        let Some(id) = self
            .entries
            .iter()
            .find(|entry| entry.is_active() && entry.key == Some(key))
            .map(|entry| entry.id)
        else {
            return false;
        };
        self.close_entry(
            id,
            CloseCause::Programmatic,
            (0.0, 0.0),
            None,
            1.0,
            now_ms,
            policy,
        )
    }

    /// Trigger an action button by key. Returns `true` if the action existed on an active entry.
    pub fn trigger_action(
        &mut self,
        id: NotificationId,
        action_key: &str,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        let Some(auto_close) = self.entries.iter().find_map(|entry| {
            (entry.id == id && entry.is_active()).then(|| {
                entry
                    .notification
                    .actions
                    .iter()
                    .find(|action| action.key == action_key)
                    .map(|action| action.auto_close)
            })?
        }) else {
            return false;
        };
        if auto_close {
            self.close_entry(
                id,
                CloseCause::ActionDismiss,
                (0.0, 0.0),
                None,
                1.0,
                now_ms,
                policy,
            );
        }
        true
    }

    /// Toggle the optional checkbox of an active notification and return the new checked state.
    pub fn toggle_check(&mut self, id: NotificationId) -> Option<bool> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.is_active())?;
        let check = entry.notification.check.as_mut()?;
        check.checked = !check.checked;
        Some(check.checked)
    }

    /// Returns `true` when closed notices are waiting to be drained by [`Self::advance`].
    pub fn has_pending_closed(&self) -> bool {
        !self.pending_closed.is_empty()
    }

    /// Advance deadlines and exit animations to `now_ms`.
    ///
    /// Returns every notification that began closing since the previous call so the host can
    /// dispatch close callbacks outside `render`.
    pub fn advance(&mut self, now_ms: f64, policy: MotionPolicy) -> Vec<ClosedNotice> {
        let mut active_slot = 0usize;
        let mut expired_any = false;
        for entry in &mut self.entries {
            if let Some(expires_at) = entry.expires_at().filter(|at| now_ms >= *at) {
                let was_front = active_slot == 0;
                let was_visible = active_slot < DESKTOP_VISIBLE_COUNT;
                entry.start_exit(
                    expires_at,
                    was_front,
                    was_visible,
                    (0.0, 0.0),
                    None,
                    1.0,
                    policy,
                );
                self.pending_closed.push(ClosedNotice {
                    id: entry.id,
                    key: entry.key,
                    cause: CloseCause::AutoClose,
                });
                expired_any = true;
            }
            if entry.is_active() {
                active_slot += 1;
            }
        }
        let before_len = self.entries.len();
        self.entries.retain(|entry| match entry.phase {
            EntryPhase::Active { .. } => true,
            EntryPhase::Exiting { unmount_at_ms, .. } => now_ms < unmount_at_ms,
        });
        self.clear_interaction_if_empty();
        if expired_any || self.entries.len() != before_len {
            self.sync_expand_and_slots(now_ms, policy);
        }
        let paused = self.is_paused();
        for entry in &mut self.entries {
            if paused {
                entry.pause(now_ms);
            } else {
                entry.resume(now_ms);
            }
        }
        std::mem::take(&mut self.pending_closed)
    }

    /// Update pointer hover state over the stack.
    pub fn set_hovered(&mut self, hovered: bool, now_ms: f64, policy: MotionPolicy) {
        if self.hovered == hovered {
            return;
        }
        let was_paused = self.is_paused();
        self.hovered = hovered;
        self.sync_pause(was_paused, now_ms);
        self.sync_expand_and_slots(now_ms, policy);
    }

    /// Explicitly expand or collapse the stack (for example via keyboard shortcut).
    pub fn set_expanded(&mut self, expanded: bool, now_ms: f64, policy: MotionPolicy) {
        if self.expanded_by_hotkey == expanded {
            return;
        }
        let was_paused = self.is_paused();
        self.expanded_by_hotkey = expanded;
        self.sync_pause(was_paused, now_ms);
        self.sync_expand_and_slots(now_ms, policy);
    }

    /// Mark whether a pointer interaction (such as swiping) is active.
    pub fn set_interacting(&mut self, interacting: bool, now_ms: f64) {
        if self.interacting == interacting {
            return;
        }
        let was_paused = self.is_paused();
        self.interacting = interacting;
        self.sync_pause(was_paused, now_ms);
    }

    /// Pause or resume timers when document visibility changes.
    pub fn set_window_hidden(&mut self, hidden: bool, now_ms: f64) {
        if self.window_hidden == hidden {
            return;
        }
        let was_paused = self.is_paused();
        self.window_hidden = hidden;
        self.sync_pause(was_paused, now_ms);
    }

    /// Handle stack keyboard shortcuts (`Alt+T` toggles expansion when 2+ cards are active,
    /// `Escape` collapses). Returns `true` when the keystroke was handled.
    pub fn handle_hotkey(
        &mut self,
        key: &str,
        alt: bool,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        if self.is_empty() {
            return false;
        }
        if alt && key.eq_ignore_ascii_case("t") {
            if self.active_count() <= 1 && !self.expanded_by_hotkey {
                return false;
            }
            let next = !self.is_expanded();
            self.set_expanded(next, now_ms, policy);
            return true;
        }
        if key.eq_ignore_ascii_case("escape") && self.expanded_by_hotkey {
            self.set_expanded(false, now_ms, policy);
            return true;
        }
        false
    }

    /// Begin a pointer swipe gesture on a card.
    pub fn begin_swipe(&mut self, id: NotificationId, pos: (f32, f32), now_ms: f64) {
        if !self.entries.iter().any(|e| e.id == id && e.is_active()) {
            return;
        }
        self.swipe = Some(SwipeGesture {
            id,
            start_pos: pos,
            start_ms: now_ms,
            axis: SwipeAxis::Undecided,
            offset: (0.0, 0.0),
            inline_sign: 1.0,
        });
        self.set_interacting(true, now_ms);
    }

    /// Update the active swipe gesture (downward or toward inline-end).
    pub fn update_swipe(&mut self, pos: (f32, f32), direction: Direction) {
        let Some(swipe) = self.swipe.as_mut() else {
            return;
        };
        let dx = pos.0 - swipe.start_pos.0;
        let dy = pos.1 - swipe.start_pos.1;
        let inline_sign = inline_end_sign(direction);
        let inline_delta = dx * inline_sign;
        swipe.inline_sign = inline_sign;

        if swipe.axis == SwipeAxis::Undecided {
            if dy.abs().max(inline_delta.abs()) < 2.0 {
                return;
            }
            swipe.axis = if dy.abs() >= inline_delta.abs() {
                SwipeAxis::Down
            } else {
                SwipeAxis::InlineEnd
            };
        }
        swipe.offset = match swipe.axis {
            SwipeAxis::Undecided => (0.0, 0.0),
            SwipeAxis::Down => (0.0, dy.max(0.0)),
            SwipeAxis::InlineEnd => (inline_delta.max(0.0) * inline_sign, 0.0),
        };
    }

    /// Finish the active swipe gesture. Dismisses when displacement >= 45 px or velocity >= 0.11 px/ms.
    pub fn end_swipe(
        &mut self,
        pos: (f32, f32),
        direction: Direction,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        self.update_swipe(pos, direction);
        let Some(swipe) = self.swipe.take() else {
            return false;
        };
        self.set_interacting(false, now_ms);
        let distance = match swipe.axis {
            SwipeAxis::Undecided => 0.0,
            SwipeAxis::Down => swipe.offset.1.abs(),
            SwipeAxis::InlineEnd => swipe.offset.0.abs(),
        };
        let elapsed_ms = (now_ms - swipe.start_ms).max(1.0) as f32;
        let velocity = distance / elapsed_ms;
        if distance >= SWIPE_DISMISS_THRESHOLD_PX || velocity >= SWIPE_VELOCITY_THRESHOLD_PX_PER_MS
        {
            let axis = (swipe.axis != SwipeAxis::Undecided).then_some(swipe.axis);
            self.close_entry(
                swipe.id,
                CloseCause::SwipeDismiss,
                swipe.offset,
                axis,
                swipe.inline_sign,
                now_ms,
                policy,
            );
            true
        } else {
            false
        }
    }

    /// Record the measured layout height of a card for accurate stack offsets.
    /// Returns `true` when the recorded height changed meaningfully.
    pub fn record_height(
        &mut self,
        id: NotificationId,
        height_px: f32,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        if !height_px.is_finite() || height_px <= 0.0 {
            return false;
        }
        let changed = self
            .entries
            .iter_mut()
            .find(|entry| entry.id == id)
            .is_some_and(|entry| {
                if (entry.measured_height - height_px).abs() > 0.5 {
                    entry.measured_height = height_px;
                    true
                } else {
                    false
                }
            });
        if changed {
            self.sync_slot_targets(now_ms, policy);
        }
        changed
    }

    /// Returns the card currently being swiped, if any.
    pub fn active_swipe_id(&self) -> Option<NotificationId> {
        self.swipe.map(|s| s.id)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn active_count(&self) -> usize {
        self.entries.iter().filter(|e| e.is_active()).count()
    }

    pub fn is_expanded(&self) -> bool {
        (self.hovered || self.expanded_by_hotkey) && self.active_count() > 1
    }

    pub fn is_paused(&self) -> bool {
        self.hovered || self.expanded_by_hotkey || self.interacting || self.window_hidden
    }

    pub fn is_animating(&self, now_ms: f64, policy: MotionPolicy) -> bool {
        if !policy.animates() {
            return false;
        }
        self.expand_motion.is_active(now_ms)
            || self
                .entries
                .iter()
                .any(|entry| entry.is_animating(now_ms, policy))
    }

    /// Remaining milliseconds until the next deadline (auto-close expiry or exit unmount).
    pub fn next_wakeup_ms(&self, now_ms: f64, _policy: MotionPolicy) -> Option<f64> {
        self.entries
            .iter()
            .filter_map(|entry| match entry.phase {
                EntryPhase::Active { .. } => entry.expires_at(),
                EntryPhase::Exiting { unmount_at_ms, .. } => Some(unmount_at_ms),
            })
            .filter(|at| at.is_finite())
            .map(|at| (at - now_ms).max(0.0))
            .min_by(f64::total_cmp)
    }

    /// Read-only evaluated card views in front-to-back order (index 0 is frontmost).
    pub fn entries(
        &self,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> Vec<DesktopNotificationEntryView<'_>> {
        let expand_t = if policy.animates() {
            self.expand_motion.sample(now_ms).clamp(0.0, 1.0)
        } else if self.is_expanded() {
            1.0
        } else {
            0.0
        };

        let front_height = self
            .entries
            .iter()
            .find(|e| e.is_active())
            .or_else(|| self.entries.first())
            .map_or(FALLBACK_CARD_HEIGHT_PX, |e| e.measured_height);

        let mut active_slot = 0usize;
        let mut out = Vec::with_capacity(self.entries.len());
        for (idx, entry) in self.entries.iter().enumerate() {
            let height = entry.measured_height;
            let bottom_offset_px = entry.bottom_motion.sample(now_ms);
            let scale = entry.scale_motion.sample(now_ms);

            let (
                visible,
                anim_x,
                anim_y,
                opacity,
                exit_progress,
                accepts_input,
                collapsed_height_px,
            ) = match entry.phase {
                EntryPhase::Active { enter, .. } => {
                    let visible = active_slot < DESKTOP_VISIBLE_COUNT;
                    let progress = if policy.animates() {
                        enter.sample(now_ms).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let collapsed_h = (active_slot > 0 && expand_t < 0.999)
                        .then_some(front_height + (height - front_height) * expand_t);
                    active_slot += 1;
                    (
                        visible,
                        0.0,
                        (1.0 - progress) * height,
                        progress,
                        0.0,
                        true,
                        collapsed_h,
                    )
                }
                EntryPhase::Exiting {
                    started_at_ms,
                    was_front,
                    was_visible,
                    exit_motion,
                    exit_start_offset: (sx, sy),
                    exit_swipe_axis,
                    exit_inline_sign,
                    ..
                } => {
                    let progress = exit_motion.value_at(now_ms).clamp(0.0, 1.0) as f32;
                    let (dx, dy, alpha) = match exit_swipe_axis {
                        Some(SwipeAxis::Down) => {
                            let travel = (height - sy).max(height * 0.5);
                            (sx, sy + progress * travel, (1.0 - progress).clamp(0.0, 1.0))
                        }
                        Some(SwipeAxis::InlineEnd) => {
                            let travel = (DESKTOP_CARD_WIDTH_PX - sx.abs()).max(120.0);
                            (
                                sx + exit_inline_sign * progress * travel,
                                sy,
                                (1.0 - progress).clamp(0.0, 1.0),
                            )
                        }
                        _ if was_front || expand_t > 0.5 => {
                            (0.0, progress * height, (1.0 - progress).clamp(0.0, 1.0))
                        }
                        _ => {
                            let fade =
                                ((now_ms - started_at_ms) / UNMOUNT_DELAY_MS).clamp(0.0, 1.0);
                            (
                                0.0,
                                progress * height * 0.4,
                                (1.0 - fade as f32).clamp(0.0, 1.0),
                            )
                        }
                    };
                    (was_visible, dx, dy, alpha, progress, false, None)
                }
            };

            let (swipe_x, swipe_y) = self
                .swipe
                .filter(|s| s.id == entry.id)
                .map_or((0.0, 0.0), |s| s.offset);

            out.push(DesktopNotificationEntryView {
                id: entry.id,
                key: entry.key,
                notification: &entry.notification,
                layout: DesktopNotificationCardLayout {
                    stack_index: idx,
                    visible,
                    accepts_input,
                    bottom_offset_px,
                    translate_x: anim_x + swipe_x,
                    translate_y: anim_y + swipe_y,
                    scale,
                    opacity: if visible { opacity } else { 0.0 },
                    exit_progress,
                    collapsed_height_px,
                    height_px: collapsed_height_px.unwrap_or(height),
                },
            });
        }
        out
    }

    fn insert_entry(
        &mut self,
        key: Option<&'static str>,
        notification: Notification,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> NotificationId {
        self.next_id += 1;
        let id = NotificationId(self.next_id);
        let mut enter = ScalarTransition::default();
        enter.animate_to(1.0, now_ms, NOTIFICATION_SLIDE, policy);
        let duration_ms = notification.duration_ms;
        let counting_since_ms = (!self.is_paused() && duration_ms.is_finite()).then_some(now_ms);
        self.entries.insert(
            0,
            StackEntry {
                id,
                key,
                notification,
                phase: EntryPhase::Active {
                    remaining_ms: duration_ms,
                    counting_since_ms,
                    enter,
                },
                measured_height: FALLBACK_CARD_HEIGHT_PX,
                bottom_motion: ScalarTransition::default(),
                scale_motion: ScalarTransition::default(),
            },
        );
        self.sync_expand_and_slots(now_ms, policy);
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn close_entry(
        &mut self,
        id: NotificationId,
        cause: CloseCause,
        exit_start_offset: (f32, f32),
        exit_swipe_axis: Option<SwipeAxis>,
        exit_inline_sign: f32,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> bool {
        let mut active_slot = 0usize;
        let mut closed = None;
        let mut remove_now = false;
        for entry in &mut self.entries {
            if entry.id == id && entry.is_active() {
                let was_front = active_slot == 0;
                let was_visible = active_slot < DESKTOP_VISIBLE_COUNT;
                entry.start_exit(
                    now_ms,
                    was_front,
                    was_visible,
                    exit_start_offset,
                    exit_swipe_axis,
                    exit_inline_sign,
                    policy,
                );
                remove_now = !policy.animates() || !was_visible;
                closed = Some(ClosedNotice {
                    id: entry.id,
                    key: entry.key,
                    cause,
                });
                break;
            }
            if entry.is_active() {
                active_slot += 1;
            }
        }
        let Some(notice) = closed else {
            return false;
        };
        self.pending_closed.push(notice);
        if self.swipe.is_some_and(|s| s.id == id) {
            self.swipe = None;
            self.set_interacting(false, now_ms);
        }
        if remove_now {
            self.entries.retain(|entry| entry.id != id);
        }
        self.clear_interaction_if_empty();
        self.sync_expand_and_slots(now_ms, policy);
        true
    }

    fn clear_interaction_if_empty(&mut self) {
        if self.entries.is_empty() {
            self.hovered = false;
            self.interacting = false;
            self.swipe = None;
            self.expanded_by_hotkey = false;
        }
    }

    fn sync_pause(&mut self, was_paused: bool, now_ms: f64) {
        let paused = self.is_paused();
        if paused == was_paused {
            return;
        }
        for entry in &mut self.entries {
            if paused {
                entry.pause(now_ms);
            } else {
                entry.resume(now_ms);
            }
        }
    }

    fn sync_expand_and_slots(&mut self, now_ms: f64, policy: MotionPolicy) {
        if self.active_count() <= 1 && self.expanded_by_hotkey {
            let was_paused = self.is_paused();
            self.expanded_by_hotkey = false;
            self.sync_pause(was_paused, now_ms);
        }
        let target = if self.is_expanded() { 1.0 } else { 0.0 };
        self.expand_motion
            .set_target(target, now_ms, NOTIFICATION_SLIDE, policy);
        self.sync_slot_targets(now_ms, policy);
    }

    fn sync_slot_targets(&mut self, now_ms: f64, policy: MotionPolicy) {
        let expanded = self.is_expanded();
        let mut active_slot = 0usize;
        let mut expanded_height_above = 0.0_f32;
        for entry in &mut self.entries {
            if !entry.is_active() {
                continue;
            }
            let target_bottom = if expanded {
                DESKTOP_STACK_GAP_PX * active_slot as f32 + expanded_height_above
            } else {
                DESKTOP_STACK_GAP_PX * active_slot as f32
            };
            let target_scale = if expanded {
                1.0
            } else {
                (1.0 - COLLAPSED_SCALE_STEP * active_slot as f32).max(0.75)
            };
            entry
                .bottom_motion
                .set_target(target_bottom, now_ms, NOTIFICATION_SLIDE, policy);
            entry
                .scale_motion
                .set_target(target_scale, now_ms, NOTIFICATION_SLIDE, policy);
            expanded_height_above += entry.measured_height;
            active_slot += 1;
        }
    }
}

fn inline_end_sign(direction: Direction) -> f32 {
    match direction {
        Direction::Ltr => 1.0,
        Direction::Rtl => -1.0,
    }
}

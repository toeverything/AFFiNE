//! Per-view scheduler-clock hover tooltips (`500 ms` enter, `250 ms` leave),
//! pressed-button visual tracking, and `OverlayMotion` transitions for edgeless toolbars.

use std::{borrow::Cow, time::Duration};

use ui::{
    AppContext, Bounds, Context, Entity, EntityId, Global, OperatingSystem, Pixels, Task,
    scheduler::Instant,
};

use super::layout::ToolbarChromeState;
use super::presets::{ChromeHoverTarget, TooltipOwner};
use super::{
    BRUSH_LINE_WIDTHS, BrushPanelMotion, EaseOut, EdgelessTool, FlowRect, HIGHLIGHTER_LINE_WIDTHS,
    HoverController, OVERLAY_MOTION_MS, Presence,
};
use crate::i18n::Locale;

#[derive(Default)]
pub(super) struct ChromeMotionRegistry(
    pub(super) Vec<(EntityId, Entity<EdgelessChromeMotionState>)>,
);

impl Global for ChromeMotionRegistry {}

/// Return the shared [`EdgelessChromeMotionState`] entity for the current view `V`.
pub(super) fn chrome_motion_for_view<V: 'static>(
    cx: &mut Context<V>,
) -> Entity<EdgelessChromeMotionState> {
    let view_id = cx.entity_id();
    if cx.has_global::<ChromeMotionRegistry>()
        && let Some((_, existing)) = cx
            .global::<ChromeMotionRegistry>()
            .0
            .iter()
            .find(|(id, _)| *id == view_id)
    {
        return existing.clone();
    }

    let state = cx.new(|_| EdgelessChromeMotionState::default());
    cx.observe(&state, |_, _, cx| cx.notify()).detach();
    cx.on_release(move |_, app| {
        if app.has_global::<ChromeMotionRegistry>() {
            let entries = &mut app.global_mut::<ChromeMotionRegistry>().0;
            if let Some(pos) = entries.iter().position(|(id, _)| *id == view_id) {
                let (_, state) = entries.swap_remove(pos);
                state.update(app, |state, _| {
                    state.timer_task = None;
                    state.motion_timer_deadline_ms = None;
                });
            }
        }
    })
    .detach();
    cx.default_global::<ChromeMotionRegistry>()
        .0
        .push((view_id, state.clone()));
    state
}

/// Shared hover, press, tooltip presence, and secondary panel motion state for edgeless chrome.
pub(crate) struct EdgelessChromeMotionState {
    clock_epoch: Option<Instant>,
    hover: HoverController<ChromeHoverTarget>,
    subpanel_open: bool,
    highlighter: bool,
    tooltip_presence: Option<(ChromeHoverTarget, Presence)>,
    pressed: Option<ChromeHoverTarget>,
    last_tool: Option<EdgelessTool>,
    pub(super) chrome: ToolbarChromeState,
    brush_active: bool,
    last_brush_highlighter: bool,
    brush_presence: Option<Presence>,
    highlighter_blend: EaseOut,
    viewport_bounds: Option<FlowRect>,
    anchors: Vec<(ChromeHoverTarget, FlowRect)>,
    region_tools: Vec<super::EdgelessRegionToolSpec>,
    timer_task: Option<Task<()>>,
    motion_timer_deadline_ms: Option<f64>,
}

impl Default for EdgelessChromeMotionState {
    fn default() -> Self {
        Self {
            clock_epoch: None,
            hover: HoverController::default(),
            subpanel_open: false,
            highlighter: false,
            tooltip_presence: None,
            pressed: None,
            last_tool: None,
            chrome: ToolbarChromeState::default(),
            brush_active: false,
            last_brush_highlighter: false,
            brush_presence: None,
            highlighter_blend: EaseOut::new(0.0, 0.0, 0.0),
            viewport_bounds: None,
            anchors: Vec::new(),
            region_tools: Vec::new(),
            timer_task: None,
            motion_timer_deadline_ms: None,
        }
    }
}

impl EdgelessChromeMotionState {
    pub(super) fn now_ms(&mut self, instant: Instant) -> f64 {
        let epoch = *self.clock_epoch.get_or_insert(instant);
        instant.saturating_duration_since(epoch).as_secs_f64() * 1000.0
    }

    pub(super) fn peek_now_ms(&self, instant: Instant) -> f64 {
        self.clock_epoch.map_or(0.0, |epoch| {
            instant.saturating_duration_since(epoch).as_secs_f64() * 1000.0
        })
    }

    pub(super) fn pressed_target(&self) -> Option<ChromeHoverTarget> {
        self.pressed
    }

    pub(super) fn viewport_bounds(&self) -> Option<FlowRect> {
        self.viewport_bounds
    }

    pub(super) fn anchor_rect(&self, target: ChromeHoverTarget) -> Option<FlowRect> {
        self.anchors
            .iter()
            .find(|(k, _)| *k == target)
            .map(|(_, rect)| *rect)
    }

    pub(super) fn record_viewport_bounds(&mut self, bounds: Bounds<Pixels>) {
        let rect = FlowRect::new(
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        );
        self.viewport_bounds = Some(rect);
    }

    pub(super) fn record_anchor_bounds(
        &mut self,
        target: ChromeHoverTarget,
        bounds: Bounds<Pixels>,
    ) {
        let rect = FlowRect::new(
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        );
        if let Some((_, existing)) = self.anchors.iter_mut().find(|(t, _)| *t == target) {
            *existing = rect;
        } else {
            self.anchors.push((target, rect));
        }
    }

    /// Sync tool and subpanel visibility during render without calling `cx.notify()`.
    pub(super) fn sync_toolbar_state(
        &mut self,
        tool: EdgelessTool,
        shape_picker_open: bool,
        cx: &mut Context<Self>,
    ) {
        let now_ms = self.now_ms(cx.background_executor().now());
        let reduce_motion = cx.reduce_motion();
        let is_brush = matches!(tool, EdgelessTool::Brush | EdgelessTool::Highlighter);
        let is_hl = tool == EdgelessTool::Highlighter;

        if match self.pressed {
            Some(ChromeHoverTarget::Shape(_)) => !shape_picker_open,
            Some(
                ChromeHoverTarget::Pen(_)
                | ChromeHoverTarget::BrushSwatch(_)
                | ChromeHoverTarget::BrushWidth(_),
            ) => !is_brush || self.highlighter != is_hl,
            _ => false,
        } {
            self.pressed = None;
        }
        self.highlighter = is_hl;
        self.chrome.sync_tool(self.last_tool, tool);
        if self.last_tool.is_some_and(|prev| prev != tool) {
            self.hover.reset();
            self.tooltip_presence = None;
        }
        self.subpanel_open = shape_picker_open
            || is_brush
            || matches!(tool, EdgelessTool::Connector | EdgelessTool::Mindmap(_))
            || self.chrome.has_open_menu();
        self.last_tool = Some(tool);

        // Suppress bottom creation toolbar tooltips whenever a secondary subpanel is expanded.
        if self.subpanel_open {
            if matches!(
                self.hover.active_target(),
                Some(ChromeHoverTarget::Tool(_) | ChromeHoverTarget::RegionTool(_))
            ) || matches!(
                self.hover.entering_target(),
                Some(ChromeHoverTarget::Tool(_) | ChromeHoverTarget::RegionTool(_))
            ) {
                self.hover.reset();
            }
            if matches!(
                self.tooltip_presence,
                Some((
                    ChromeHoverTarget::Tool(_) | ChromeHoverTarget::RegionTool(_),
                    _
                ))
            ) {
                self.tooltip_presence = None;
            }
        }

        if is_brush {
            if !self.brush_active {
                let reused = self.brush_presence.is_some_and(|p| !p.gone(now_ms));
                self.brush_presence = Some(match self.brush_presence {
                    Some(prev) if !prev.gone(now_ms) => prev.reopened(now_ms),
                    _ => {
                        if reduce_motion {
                            Presence::opening(now_ms - OVERLAY_MOTION_MS)
                        } else {
                            Presence::opening(now_ms)
                        }
                    }
                });
                let target = if is_hl { 1.0 } else { 0.0 };
                if !reused || reduce_motion {
                    self.highlighter_blend = EaseOut::with_duration(target, target, now_ms, 0.0);
                } else if self.last_brush_highlighter != is_hl {
                    let cur = self.highlighter_blend.value_at(now_ms);
                    self.highlighter_blend = EaseOut::new(cur, target, now_ms);
                }
            } else if self.last_brush_highlighter != is_hl {
                let target = if is_hl { 1.0 } else { 0.0 };
                if reduce_motion {
                    self.highlighter_blend = EaseOut::with_duration(target, target, now_ms, 0.0);
                } else {
                    let cur = self.highlighter_blend.value_at(now_ms);
                    self.highlighter_blend = EaseOut::new(cur, target, now_ms);
                }
            }
            self.last_brush_highlighter = is_hl;
        } else if self.brush_active {
            if reduce_motion {
                self.brush_presence = None;
            } else if let Some(p) = self.brush_presence.as_mut() {
                p.close(now_ms);
            }
        }

        if self.brush_presence.is_some_and(|p| p.gone(now_ms)) {
            self.brush_presence = None;
        }
        self.brush_active = is_brush;
        self.reschedule_timer(now_ms, cx);
    }

    pub(super) fn sync_region_tools(&mut self, tools: &[super::EdgelessRegionToolSpec]) {
        if self.region_tools.as_slice() != tools {
            self.region_tools.clear();
            self.region_tools.extend_from_slice(tools);
            let is_removed = |target: ChromeHoverTarget| {
                matches!(
                    target,
                    ChromeHoverTarget::RegionTool(id)
                        if !self.region_tools.iter().any(|spec| spec.id == id)
                )
            };
            if self.tooltip_presence.is_some_and(|(t, _)| is_removed(t)) {
                self.tooltip_presence = None;
            }
            if self.pressed.is_some_and(is_removed) {
                self.pressed = None;
            }
            if self.hover.active_target().copied().is_some_and(is_removed)
                || self
                    .hover
                    .entering_target()
                    .copied()
                    .is_some_and(is_removed)
            {
                self.hover.reset();
            }
            self.anchors.retain(|(t, _)| !is_removed(*t));
        }
    }

    pub(super) fn brush_panel_motion(
        &self,
        now_ms: f64,
        reduce_motion: bool,
    ) -> Option<BrushPanelMotion> {
        let presence = self.brush_presence?;
        if presence.gone(now_ms) {
            return None;
        }
        let progress = if reduce_motion {
            if presence.closing { 0.0 } else { 1.0 }
        } else {
            presence.progress(now_ms)
        };
        if presence.closing && progress <= 0.02 {
            return None;
        }
        let blend = if reduce_motion {
            if self.last_brush_highlighter {
                1.0
            } else {
                0.0
            }
        } else {
            self.highlighter_blend.value_at(now_ms) as f32
        };
        Some(BrushPanelMotion {
            progress,
            interactive: !presence.closing,
            highlighter_blend: blend.clamp(0.0, 1.0),
        })
    }

    pub(super) fn any_in_flight(&self, now_ms: f64) -> bool {
        let brush_anim = self.brush_presence.is_some_and(|p| p.in_flight(now_ms))
            || !self.highlighter_blend.is_finished(now_ms);
        let tip_anim = self
            .tooltip_presence
            .is_some_and(|(_, p)| p.in_flight(now_ms));
        brush_anim || tip_anim
    }

    pub(super) fn handle_hover(
        &mut self,
        target: ChromeHoverTarget,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let hover_changed = self.chrome.set_hover(target, hovered);
        let now_ms = self.now_ms(cx.background_executor().now());
        let reduce_motion = cx.reduce_motion();
        let changed = if hovered {
            if self.subpanel_open
                && matches!(
                    target,
                    ChromeHoverTarget::Tool(_) | ChromeHoverTarget::RegionTool(_)
                )
            {
                false
            } else {
                self.hover.on_hover(target, now_ms)
            }
        } else {
            let is_current = self.hover.active_target() == Some(&target)
                || self.hover.entering_target() == Some(&target);
            is_current && self.hover.on_leave(now_ms)
        };
        let presence_changed = self.sync_tooltip_presence(now_ms, reduce_motion);
        self.reschedule_timer(now_ms, cx);
        if changed || presence_changed || hover_changed {
            cx.notify();
        }
    }

    pub(crate) fn on_mouse_down(&mut self, target: ChromeHoverTarget, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx.background_executor().now());
        self.pressed = Some(target);
        self.hover.reset();
        self.tooltip_presence = None;
        self.reschedule_timer(now_ms, cx);
        cx.notify();
    }

    pub(super) fn clear_pressed(&mut self, target: ChromeHoverTarget, cx: &mut Context<Self>) {
        if self.pressed == Some(target) {
            self.pressed = None;
            cx.notify();
        }
    }

    fn on_timer_tick(&mut self, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx.background_executor().now());
        let reduce_motion = cx.reduce_motion();
        self.motion_timer_deadline_ms = None;
        self.hover.tick(now_ms);
        self.sync_tooltip_presence(now_ms, reduce_motion);
        if self.brush_presence.is_some_and(|p| p.gone(now_ms)) {
            self.brush_presence = None;
        }
        self.reschedule_timer(now_ms, cx);
        // Paint the final frame even when no animation frame arrives.
        cx.notify();
    }

    fn sync_tooltip_presence(&mut self, now_ms: f64, reduce_motion: bool) -> bool {
        let mut target = self.hover.active_target().copied();
        if self.subpanel_open
            && matches!(
                target,
                Some(ChromeHoverTarget::Tool(_) | ChromeHoverTarget::RegionTool(_))
            )
        {
            self.hover.reset();
            target = None;
        }
        match target {
            Some(t) => match self.tooltip_presence {
                Some((cur, prev)) if cur == t => {
                    let next = if reduce_motion {
                        Presence::opening(now_ms - OVERLAY_MOTION_MS)
                    } else {
                        prev.reopened(now_ms)
                    };
                    let changed = next != prev;
                    self.tooltip_presence = Some((t, next));
                    changed
                }
                _ => {
                    let start = if reduce_motion {
                        now_ms - OVERLAY_MOTION_MS
                    } else {
                        now_ms
                    };
                    self.tooltip_presence = Some((t, Presence::opening(start)));
                    true
                }
            },
            None => match self.tooltip_presence {
                Some((t, mut prev)) => {
                    if reduce_motion || prev.gone(now_ms) {
                        self.tooltip_presence = None;
                        true
                    } else if !prev.closing {
                        prev.close(now_ms);
                        self.tooltip_presence = Some((t, prev));
                        true
                    } else {
                        false
                    }
                }
                None => false,
            },
        }
    }

    fn next_motion_deadline_ms(&self, now_ms: f64) -> Option<f64> {
        let hover = self.hover.next_deadline_ms();
        if self.any_in_flight(now_ms) {
            let frame = now_ms + 16.0;
            Some(hover.map_or(frame, |deadline| deadline.min(frame)))
        } else {
            hover
        }
    }

    fn reschedule_timer(&mut self, now_ms: f64, cx: &mut Context<Self>) {
        let Some(deadline_ms) = self.next_motion_deadline_ms(now_ms) else {
            self.timer_task = None;
            self.motion_timer_deadline_ms = None;
            return;
        };
        if self.timer_task.is_some()
            && self
                .motion_timer_deadline_ms
                .is_some_and(|existing| existing <= deadline_ms)
        {
            return;
        }
        self.motion_timer_deadline_ms = Some(deadline_ms);
        let delay_ms = (deadline_ms - now_ms).max(1.0).ceil() as u64;
        self.timer_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = this.update(cx, |s, cx| s.on_timer_tick(cx));
        }));
    }

    pub(super) fn active_tooltip_for(
        &self,
        owner: TooltipOwner,
        now_ms: f64,
        reduce_motion: bool,
        os: OperatingSystem,
        locale: Locale,
    ) -> Option<(
        ChromeHoverTarget,
        Cow<'static, str>,
        Option<&'static str>,
        f32,
    )> {
        let (target, presence) = self.tooltip_presence?;
        if presence.gone(now_ms) {
            return None;
        }
        if self.subpanel_open
            && matches!(
                target,
                ChromeHoverTarget::Tool(_) | ChromeHoverTarget::RegionTool(_)
            )
        {
            return None;
        }
        let widths = if self.highlighter {
            &HIGHLIGHTER_LINE_WIDTHS[..]
        } else {
            &BRUSH_LINE_WIDTHS[..]
        };
        let (label, shortcut, target_owner) = match target {
            ChromeHoverTarget::RegionTool(id) => {
                let spec = self.region_tools.iter().find(|s| s.id == id)?;
                (
                    Cow::Borrowed(spec.label_for(locale)),
                    spec.shortcut_hint,
                    TooltipOwner::Toolbar,
                )
            }
            other => other.tooltip_spec(self.highlighter, widths, os, locale)?,
        };
        if target_owner != owner {
            return None;
        }
        let progress = if reduce_motion {
            if presence.closing { 0.0 } else { 1.0 }
        } else {
            presence.progress(now_ms)
        };
        if presence.closing && progress <= 0.02 {
            return None;
        }
        Some((target, label, shortcut, progress.clamp(0.02, 1.0)))
    }
}

#[cfg(test)]
mod tests {
    use ui::{AppContext, Application, HeadlessPlatform};

    use super::*;
    use crate::edgeless::ShapePreset;

    #[test]
    fn hover_controller_uses_500ms_enter_and_250ms_leave_across_chrome_buttons() {
        let mut ctrl = HoverController::<ChromeHoverTarget>::default();
        assert_eq!(ctrl.active_target(), None);

        assert!(ctrl.on_hover(ChromeHoverTarget::Tool(2), 100.0));
        assert_eq!(ctrl.next_deadline_ms(), Some(600.0));
        assert!(!ctrl.tick(599.0));
        assert_eq!(ctrl.active_target(), None);
        assert!(ctrl.tick(600.0));
        assert_eq!(ctrl.active_target(), Some(&ChromeHoverTarget::Tool(2)));

        assert!(ctrl.on_leave(700.0));
        assert_eq!(ctrl.next_deadline_ms(), Some(950.0));
        assert_eq!(ctrl.active_target(), Some(&ChromeHoverTarget::Tool(2)));
        assert!(ctrl.tick(950.0));
        assert_eq!(ctrl.active_target(), None);
    }

    #[test]
    fn subpanel_open_suppresses_bottom_bar_tooltips_while_keeping_zoom_and_preset_tips() {
        let mut st = EdgelessChromeMotionState {
            subpanel_open: true,
            highlighter: false,
            tooltip_presence: Some((ChromeHoverTarget::Tool(3), Presence::opening(0.0))),
            ..Default::default()
        };
        assert_eq!(
            st.active_tooltip_for(
                TooltipOwner::Toolbar,
                200.0,
                false,
                OperatingSystem::Mac,
                Locale::En
            ),
            None
        );
        st.tooltip_presence = Some((ChromeHoverTarget::Shape(1), Presence::opening(0.0)));
        assert_eq!(
            st.active_tooltip_for(
                TooltipOwner::Toolbar,
                200.0,
                false,
                OperatingSystem::Mac,
                Locale::En
            )
            .map(|(_, l, s, _)| (l, s)),
            Some((Cow::Borrowed("Ellipse"), None))
        );
        st.tooltip_presence = Some((ChromeHoverTarget::Zoom(0), Presence::opening(0.0)));
        assert_eq!(
            st.active_tooltip_for(
                TooltipOwner::Zoom,
                200.0,
                false,
                OperatingSystem::Mac,
                Locale::En
            )
            .map(|(_, l, s, _)| (l, s)),
            Some((Cow::Borrowed("Fit to screen"), Some("⌥ 1")))
        );
    }

    #[test]
    fn zoom_badges_use_host_modifiers() {
        for (os, expected) in [
            (OperatingSystem::Mac, ["⌥ 1", "⌘ -", "⌥ 0", "⌘ +"]),
            (OperatingSystem::Ios, ["⌥ 1", "⌘ -", "⌥ 0", "⌘ +"]),
            (
                OperatingSystem::Linux,
                ["Alt+1", "Ctrl+-", "Alt+0", "Ctrl++"],
            ),
            (
                OperatingSystem::Windows,
                ["Alt+1", "Ctrl+-", "Alt+0", "Ctrl++"],
            ),
        ] {
            for (index, shortcut) in expected.into_iter().enumerate() {
                let state = EdgelessChromeMotionState {
                    tooltip_presence: Some((
                        ChromeHoverTarget::Zoom(index),
                        Presence::opening(0.0),
                    )),
                    ..Default::default()
                };
                assert_eq!(
                    state
                        .active_tooltip_for(TooltipOwner::Zoom, 200.0, false, os, Locale::En)
                        .and_then(|(_, _, badge, _)| badge),
                    Some(shortcut)
                );
            }
        }
    }

    #[test]
    fn brush_presence_and_highlighter_blend_interpolate_monotonically() {
        let brush_presence = Presence::opening(0.0);
        let mid = brush_presence.progress(OVERLAY_MOTION_MS * 0.5);
        assert!(mid > 0.5 && mid < 1.0);
        assert_eq!(brush_presence.progress(OVERLAY_MOTION_MS), 1.0);

        let blend = EaseOut::new(0.0, 1.0, 0.0);
        let mid_blend = blend.value_at(OVERLAY_MOTION_MS * 0.5);
        assert!(mid_blend > 0.5 && mid_blend < 1.0);
        assert_eq!(blend.value_at(OVERLAY_MOTION_MS), 1.0);
    }

    #[test]
    fn brush_motion_reuses_pending_wakes_and_notifies_the_final_frame() {
        use std::{cell::Cell, rc::Rc};

        let platform = HeadlessPlatform::new(64, 64, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let notifications = Rc::new(Cell::new(0));
        let motion = app.update(|cx| {
            let motion = cx.new(|_| EdgelessChromeMotionState::default());
            let count = notifications.clone();
            cx.observe(&motion, move |_, _| count.set(count.get() + 1))
                .detach();
            motion.update(cx, |state, cx| {
                state.sync_toolbar_state(EdgelessTool::Brush, false, cx);
                state.sync_toolbar_state(EdgelessTool::Highlighter, false, cx);
                assert_eq!(state.motion_timer_deadline_ms, Some(16.0));
            });
            motion
        });
        platform.run_until_parked();

        let mut scheduled = 1;
        let mut spawns_on_render = 0;
        let mut wakes = 0;
        let mut final_frame_notified = false;
        for ms in (8..=240).step_by(8) {
            let old_deadline = app.update(|cx| motion.read(cx).motion_timer_deadline_ms);
            let old_notifications = notifications.get();
            platform.advance_clock(Duration::from_millis(8));
            platform.run_until_parked();
            let notified = notifications.get() - old_notifications;
            wakes += notified;
            app.update(|cx| {
                motion.update(cx, |state, cx| {
                    let before_render = state.motion_timer_deadline_ms;
                    if notified > 0 {
                        assert_eq!(old_deadline, Some(ms as f64));
                        scheduled += usize::from(before_render.is_some());
                        final_frame_notified = before_render.is_none();
                    }
                    // Stop frames before the transition ends. The pending timer must finish it.
                    if (ms as f64) < OVERLAY_MOTION_MS {
                        state.sync_toolbar_state(EdgelessTool::Highlighter, false, cx);
                        if state.motion_timer_deadline_ms != before_render
                            && state.motion_timer_deadline_ms.is_some()
                        {
                            scheduled += 1;
                            spawns_on_render += 1;
                        }
                    }
                })
            });
            platform.run_until_parked();
        }
        let expected_wakes = (OVERLAY_MOTION_MS / 16.0).ceil() as usize;
        println!("{scheduled} timers, {wakes} wakes, {spawns_on_render} replacements on render");
        assert_eq!(scheduled, expected_wakes);
        assert_eq!(wakes, expected_wakes);
        assert_eq!(spawns_on_render, 0);
        assert!(final_frame_notified);
        app.update(|cx| {
            let state = motion.read(cx);
            assert!(state.timer_task.is_none());
            assert!(!state.any_in_flight(240.0));
            let panel = state.brush_panel_motion(240.0, false).unwrap();
            assert_eq!(panel.progress, 1.0);
            assert_eq!(panel.highlighter_blend, 1.0);
        });
    }

    #[test]
    fn chrome_motion_registry_releases_the_view_entry_and_pending_wake() {
        let platform = HeadlessPlatform::new(64, 64, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let (view, motion) = app.update(|cx| {
            let view = cx.new(|_| ());
            let motion = view.update(cx, |_, cx| chrome_motion_for_view(cx));
            assert!(
                cx.global::<ChromeMotionRegistry>()
                    .0
                    .iter()
                    .any(|(id, _)| *id == view.entity_id())
            );
            motion.update(cx, |state, cx| {
                state.sync_toolbar_state(EdgelessTool::Brush, false, cx);
                assert!(state.timer_task.is_some());
            });
            (view, motion)
        });
        let view_id = view.entity_id();
        app.update(|cx| {
            drop(view);
            motion.update(cx, |_, _| {});
        });
        app.update(|cx| {
            assert!(
                !cx.global::<ChromeMotionRegistry>()
                    .0
                    .iter()
                    .any(|(id, _)| *id == view_id)
            );
            let state = motion.read(cx);
            assert!(state.timer_task.is_none());
            assert!(state.motion_timer_deadline_ms.is_none());
        });
    }

    #[test]
    fn brush_width_tooltip_uses_the_active_tools_tiers() {
        let app = Application::with_platform(HeadlessPlatform::new(64, 64, 1.0));
        app.run_embedded(|cx| {
            let motion = cx.new(|_| EdgelessChromeMotionState::default());
            motion.update(cx, |state, cx| {
                for (tool, expected) in [
                    (EdgelessTool::Brush, "4px"),
                    (EdgelessTool::Highlighter, "14px"),
                ] {
                    state.sync_toolbar_state(tool, false, cx);
                    state.tooltip_presence =
                        Some((ChromeHoverTarget::BrushWidth(1), Presence::opening(0.0)));
                    assert_eq!(
                        state
                            .active_tooltip_for(
                                TooltipOwner::Toolbar,
                                200.0,
                                false,
                                cx.platform_info().os,
                                Locale::En,
                            )
                            .map(|(_, label, shortcut, _)| (label, shortcut)),
                        Some((Cow::Borrowed(expected), None))
                    );
                }
            });
        });
    }

    #[test]
    fn closing_or_switching_subpanels_clears_pressed_targets() {
        let app = Application::with_platform(HeadlessPlatform::new(64, 64, 1.0));
        app.run_embedded(|cx| {
            let motion = cx.new(|_| EdgelessChromeMotionState::default());
            motion.update(cx, |state, cx| {
                let shape = EdgelessTool::Shape(ShapePreset::Rect);
                for (tool, target, next_tool) in [
                    (shape, ChromeHoverTarget::Shape(0), shape),
                    (
                        EdgelessTool::Brush,
                        ChromeHoverTarget::BrushSwatch(0),
                        EdgelessTool::Select,
                    ),
                    (
                        EdgelessTool::Brush,
                        ChromeHoverTarget::BrushWidth(1),
                        EdgelessTool::Highlighter,
                    ),
                ] {
                    state.sync_toolbar_state(tool, tool.is_shape(), cx);
                    state.on_mouse_down(target, cx);
                    assert_eq!(state.pressed_target(), Some(target));
                    state.sync_toolbar_state(next_tool, false, cx);
                    assert_eq!(state.pressed_target(), None);
                    state.sync_toolbar_state(tool, tool.is_shape(), cx);
                    assert_eq!(state.pressed_target(), None);
                }
            });
        });
    }
}

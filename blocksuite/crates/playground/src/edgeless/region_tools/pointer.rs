//! Pointer drag lifecycle for host-contributed Edgeless region-selection tools.

use blocksuite_editor::edgeless::{
    EdgelessGesture, EdgelessRegionOutcome, EdgelessTool, PinnedEdgelessRegion,
    collect_region_intersecting_ids, normalized_rect,
};
use ui::{
    Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Window, point, px, size,
};

use super::{
    ActiveRegionSession, PendingRegionDrag, PendingRegionDragKind, PlaygroundMode, PlaygroundView,
    REGION_DRAG_THRESHOLD_PX, REGION_MIN_WORLD_EXTENT,
};

impl PlaygroundView {
    /// Begin a left-button region drag while `EdgelessTool::CustomRegion(tool_id)` is armed.
    /// Preserves existing canvas selection.
    pub(crate) fn begin_left_region_drag(
        &mut self,
        tool_id: &'static str,
        start_screen: Point<Pixels>,
        start_world: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        if self.edgeless.authoring.gesture.is_some() || self.edgeless.drag_pan_anchor.is_some() {
            return;
        }
        if self.is_edgeless_write_readonly() || self.edgeless_runtime.inside_peek {
            self.clear_edgeless_region_state_silent();
            cx.notify();
            return;
        }
        self.edgeless_camera_transition = None;
        self.edgeless_pan_fling = None;
        self.edgeless.authoring.pinned_region = None;
        let region_epoch = match self.edgeless_runtime.region_tools.active {
            Some(session) if session.tool_id == tool_id && !session.delivered => {
                session.region_epoch
            }
            _ => {
                self.edgeless_runtime.region_tools.next_epoch = self
                    .edgeless_runtime
                    .region_tools
                    .next_epoch
                    .wrapping_add(1);
                let ep = self.edgeless_runtime.region_tools.next_epoch;
                self.edgeless_runtime.region_tools.active = Some(ActiveRegionSession {
                    tool_id,
                    region_epoch: ep,
                    delivered: false,
                });
                ep
            }
        };
        self.edgeless.authoring.gesture = Some(EdgelessGesture::RegionSelect {
            tool_id,
            region_epoch,
            button: MouseButton::Left,
            start_screen,
            start_world,
            current_world: start_world,
        });
        cx.notify();
    }

    fn is_pending_drag_base_eligible(&self, cx: &Context<Self>) -> bool {
        self.mode == PlaygroundMode::Edgeless
            && !self.is_edgeless_write_readonly()
            && !self.edgeless_runtime.inside_peek
            && self.edgeless.authoring.tool == EdgelessTool::Select
            && self.edgeless.authoring.inline_edit.is_none()
            && self.edgeless.authoring.gesture.is_none()
            && self.edgeless.drag_pan_anchor.is_none()
            && !self.has_active_ime_composition(cx)
    }

    fn is_pending_region_drag_eligible(
        &self,
        kind: PendingRegionDragKind,
        tool_id: &'static str,
        cx: &Context<Self>,
    ) -> bool {
        self.is_pending_drag_base_eligible(cx)
            && self.active_edgeless_region_tools().iter().any(|spec| {
                spec.id == tool_id
                    && match kind {
                        PendingRegionDragKind::RightButton => spec.allow_right_button_drag,
                        PendingRegionDragKind::PrimaryModifierLeft => {
                            spec.allow_primary_modifier_drag
                        }
                    }
            })
    }

    /// Arm a pending primary-modifier (`Cmd` on macOS, `Ctrl` elsewhere) + left-button region
    /// drag when pressing on empty Edgeless canvas in Select mode.
    pub(crate) fn try_begin_primary_modifier_region_drag(
        &mut self,
        event: &MouseDownEvent,
        start_world: (f32, f32),
        cx: &mut Context<Self>,
    ) -> bool {
        if !event.modifiers.secondary(cx)
            || event.modifiers.shift
            || event.modifiers.alt
            || !self.is_pending_drag_base_eligible(cx)
        {
            return false;
        }
        let Some(tool_id) = self
            .active_edgeless_region_tools()
            .iter()
            .find(|spec| spec.allow_primary_modifier_drag)
            .map(|spec| spec.id)
        else {
            return false;
        };
        self.edgeless_runtime.region_tools.pending_drag = Some(PendingRegionDrag {
            kind: PendingRegionDragKind::PrimaryModifierLeft,
            tool_id,
            start_screen: event.position,
            start_world,
        });
        true
    }

    /// Handle right mouse down on the Edgeless canvas: if a registered tool permits right-button
    /// drag from Select mode (outside inline editing), arm a pending right-drag waiting for the
    /// `3px` threshold; otherwise delegate immediately to the standard right-click context menu.
    pub(crate) fn on_edgeless_right_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edgeless.authoring.tool == EdgelessTool::Present {
            return;
        }
        if self.is_pending_drag_base_eligible(cx)
            && let Some(tool_id) = self
                .active_edgeless_region_tools()
                .iter()
                .find(|spec| spec.allow_right_button_drag)
                .map(|spec| spec.id)
        {
            let (vp_origin, _) = self.canvas_rect(window);
            let world_pt = self
                .edgeless
                .camera
                .screen_to_world(event.position, vp_origin);
            self.edgeless_runtime.region_tools.pending_drag = Some(PendingRegionDrag {
                kind: PendingRegionDragKind::RightButton,
                tool_id,
                start_screen: event.position,
                start_world: (f32::from(world_pt.x), f32::from(world_pt.y)),
            });
            return;
        }
        self.edgeless_right_mouse_down(event, window, cx);
    }

    /// Handle right mouse up at the window root for right-button region drags.
    pub(crate) fn on_edgeless_right_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_region_pointer_up(MouseButton::Right, event, window, cx);
    }

    fn begin_promoted_pending_region_session(
        &mut self,
        tool_id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        if self.edgeless_runtime.region_tools.active.is_some()
            || self.edgeless.authoring.pinned_region.is_some()
        {
            self.cancel_edgeless_region_tool(true, Some(window), cx);
        }
        self.edgeless_runtime.region_tools.next_epoch = self
            .edgeless_runtime
            .region_tools
            .next_epoch
            .wrapping_add(1);
        let region_epoch = self.edgeless_runtime.region_tools.next_epoch;
        self.edgeless_runtime.region_tools.active = Some(ActiveRegionSession {
            tool_id,
            region_epoch,
            delivered: false,
        });
        self.edgeless_camera_transition = None;
        self.edgeless_pan_fling = None;
        self.edgeless.authoring.pinned_region = None;
        self.edgeless.authoring.selection.clear();
        region_epoch
    }

    /// Process pointer movement for pending drag promotion and active `RegionSelect` drags.
    /// Returns `true` when the move event was consumed by region selection.
    pub(crate) fn update_region_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(pending) = self.edgeless_runtime.region_tools.pending_drag {
            let expected_button = pending.kind.button();
            if event.pressed_button != Some(expected_button)
                || !self.is_pending_region_drag_eligible(pending.kind, pending.tool_id, cx)
            {
                self.edgeless_runtime.region_tools.pending_drag = None;
                return false;
            }
            let dx = f32::from(event.position.x) - f32::from(pending.start_screen.x);
            let dy = f32::from(event.position.y) - f32::from(pending.start_screen.y);
            if dx.hypot(dy) > REGION_DRAG_THRESHOLD_PX {
                self.edgeless_runtime.region_tools.pending_drag = None;
                let region_epoch =
                    self.begin_promoted_pending_region_session(pending.tool_id, window, cx);
                let (vp_origin, _) = self.canvas_rect(window);
                let world_pt = self
                    .edgeless
                    .camera
                    .screen_to_world(event.position, vp_origin);
                self.edgeless.authoring.gesture = Some(EdgelessGesture::RegionSelect {
                    tool_id: pending.tool_id,
                    region_epoch,
                    button: expected_button,
                    start_screen: pending.start_screen,
                    start_world: pending.start_world,
                    current_world: (f32::from(world_pt.x), f32::from(world_pt.y)),
                });
                cx.notify();
            }
            return true;
        }

        if let Some(EdgelessGesture::RegionSelect { button, .. }) = self.edgeless.authoring.gesture
        {
            if event.pressed_button != Some(button) {
                self.cancel_edgeless_region_tool(true, Some(window), cx);
                return true;
            }
            let (vp_origin, _) = self.canvas_rect(window);
            let world_pt = self
                .edgeless
                .camera
                .screen_to_world(event.position, vp_origin);
            if let Some(EdgelessGesture::RegionSelect { current_world, .. }) =
                self.edgeless.authoring.gesture.as_mut()
            {
                *current_world = (f32::from(world_pt.x), f32::from(world_pt.y));
            }
            cx.notify();
            return true;
        }

        false
    }

    /// Complete or cancel a region-selection drag on mouse-up.
    ///
    /// Synchronously clears `authoring.gesture` before deferring `Completed` so callbacks can
    /// immediately rasterize without hitting `DragInProgress`.
    pub(crate) fn finish_region_pointer_up(
        &mut self,
        button: MouseButton,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .edgeless_runtime
            .region_tools
            .pending_drag
            .is_some_and(|pending| pending.kind.button() == button)
            && let Some(pending) = self.edgeless_runtime.region_tools.pending_drag.take()
        {
            let screen_dist = (f32::from(event.position.x) - f32::from(pending.start_screen.x))
                .hypot(f32::from(event.position.y) - f32::from(pending.start_screen.y));
            if screen_dist > REGION_DRAG_THRESHOLD_PX
                && self.is_pending_region_drag_eligible(pending.kind, pending.tool_id, cx)
            {
                let region_epoch =
                    self.begin_promoted_pending_region_session(pending.tool_id, window, cx);
                return self.complete_region_drag(
                    pending.tool_id,
                    region_epoch,
                    button,
                    pending.start_screen,
                    pending.start_world,
                    event,
                    window,
                    cx,
                );
            }
            if screen_dist <= REGION_DRAG_THRESHOLD_PX {
                match pending.kind {
                    PendingRegionDragKind::RightButton => {
                        let synthetic_down = MouseDownEvent {
                            button: MouseButton::Right,
                            position: event.position,
                            modifiers: event.modifiers,
                            click_count: 1,
                            first_mouse: false,
                        };
                        self.edgeless_right_mouse_down(&synthetic_down, window, cx);
                    }
                    PendingRegionDragKind::PrimaryModifierLeft => {
                        if !self.edgeless.authoring.selection.is_empty() {
                            self.edgeless.authoring.selection.clear();
                            cx.notify();
                        }
                    }
                }
            }
            return true;
        }

        let is_matching_region = matches!(
            self.edgeless.authoring.gesture,
            Some(EdgelessGesture::RegionSelect { button: b, .. }) if b == button
        );
        if !is_matching_region {
            return false;
        }

        let Some(EdgelessGesture::RegionSelect {
            tool_id,
            region_epoch,
            button,
            start_screen,
            start_world,
            ..
        }) = self.edgeless.authoring.gesture.take()
        else {
            return false;
        };

        self.complete_region_drag(
            tool_id,
            region_epoch,
            button,
            start_screen,
            start_world,
            event,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn complete_region_drag(
        &mut self,
        tool_id: &'static str,
        region_epoch: u64,
        button: MouseButton,
        start_screen: Point<Pixels>,
        start_world: (f32, f32),
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (vp_origin, vp_size) = self.canvas_rect(window);
        let end_world_pt = self
            .edgeless
            .camera
            .screen_to_world(event.position, vp_origin);
        let end_world = (f32::from(end_world_pt.x), f32::from(end_world_pt.y));
        let screen_dist = (f32::from(event.position.x) - f32::from(start_screen.x))
            .hypot(f32::from(event.position.y) - f32::from(start_screen.y));
        let world_rect = normalized_rect(start_world, end_world);
        let short_release = screen_dist <= REGION_DRAG_THRESHOLD_PX;
        let degenerate = short_release
            || !world_rect.x.is_finite()
            || !world_rect.y.is_finite()
            || !world_rect.w.is_finite()
            || !world_rect.h.is_finite()
            || world_rect.w <= REGION_MIN_WORLD_EXTENT
            || world_rect.h <= REGION_MIN_WORLD_EXTENT;

        if degenerate || self.is_edgeless_write_readonly() {
            if button == MouseButton::Right && !self.is_edgeless_write_readonly() {
                self.edgeless_runtime.region_tools.active = None;
                self.edgeless.authoring.pinned_region = None;
                if matches!(self.edgeless.authoring.tool, EdgelessTool::CustomRegion(_)) {
                    self.set_edgeless_authoring_tool(EdgelessTool::Select);
                }
                cx.notify();
                if short_release {
                    let synthetic_down = MouseDownEvent {
                        button: MouseButton::Right,
                        position: event.position,
                        modifiers: event.modifiers,
                        click_count: 1,
                        first_mouse: false,
                    };
                    self.edgeless_right_mouse_down(&synthetic_down, window, cx);
                }
            } else {
                self.cancel_edgeless_region_tool(true, Some(window), cx);
            }
            return true;
        }

        let model_bounds = [
            f64::from(world_rect.x),
            f64::from(world_rect.y),
            f64::from(world_rect.w),
            f64::from(world_rect.h),
        ];
        let intersecting_ids =
            collect_region_intersecting_ids(&self.edgeless.authoring.painted_items, world_rect);

        // `vp_origin` is already in window logical coordinates; clamp the screen projection to
        // the visible canvas rect without double-adding pane origin.
        let tl = self
            .edgeless
            .camera
            .world_to_screen(point(px(world_rect.x), px(world_rect.y)), vp_origin);
        let br = self.edgeless.camera.world_to_screen(
            point(px(world_rect.right()), px(world_rect.bottom())),
            vp_origin,
        );
        let canvas_left = f32::from(vp_origin.x);
        let canvas_top = f32::from(vp_origin.y);
        let canvas_right = canvas_left + f32::from(vp_size.width).max(2.0);
        let canvas_bottom = canvas_top + f32::from(vp_size.height).max(2.0);
        let ax0 = f32::from(tl.x).clamp(canvas_left, canvas_right - 2.0);
        let ay0 = f32::from(tl.y).clamp(canvas_top, canvas_bottom - 2.0);
        let ax1 = f32::from(br.x).clamp(ax0 + 2.0, canvas_right);
        let ay1 = f32::from(br.y).clamp(ay0 + 2.0, canvas_bottom);
        let anchor = Bounds::new(point(px(ax0), px(ay0)), size(px(ax1 - ax0), px(ay1 - ay0)));

        self.set_edgeless_authoring_tool(EdgelessTool::Select);
        self.edgeless.authoring.pinned_region = Some(PinnedEdgelessRegion {
            tool_id,
            region_epoch,
            model_bounds,
        });
        // Keep `active.delivered == false` until the deferred delivery runs so an intervening
        // abort/readonly transition before `window.defer` still delivers `Cancelled`.
        cx.notify();

        self.schedule_region_dispatch(
            tool_id,
            region_epoch,
            EdgelessRegionOutcome::Completed {
                model_bounds,
                intersecting_ids,
                anchor,
            },
            Some(window),
            cx,
        );
        true
    }
}

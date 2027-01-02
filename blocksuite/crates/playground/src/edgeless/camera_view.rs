//! Camera entry points of [`PlaygroundView`]: host camera control, wheel and pinch input.

use std::collections::HashSet;

use blocksuite_editor::edgeless::WorldRect;
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, SurfaceElementKind};
use ui::{PinchEvent, Pixels, ScrollEvent, Size, Window, prelude::*, px, size};

use super::EdgelessCamera;
use crate::{PlaygroundView, SCROLL_LINE};

const FOCUS_PADDING_PX: f32 = 48.0;

fn collect_snapshot_spatial_ids<'a>(
    snapshot: &'a PageSnapshot,
    surface_cards: &blocksuite_editor::edgeless::SurfaceCardRegistry,
) -> HashSet<&'a str> {
    let Some(root) = snapshot.root.as_ref() else {
        return HashSet::new();
    };
    let mut ids: HashSet<&str> =
        blocksuite_editor::edgeless::spatial_blocks_with(root, surface_cards)
            .into_iter()
            .map(|node| node.id.as_str())
            .collect();
    for child in &root.children {
        if let BlockContent::Surface { elements, .. } = &child.content {
            for el in blocksuite_editor::surface::visible_surface_elements(elements) {
                if !matches!(el.kind, SurfaceElementKind::Unknown { .. }) {
                    ids.insert(el.id.as_str());
                }
            }
        }
    }
    ids
}

impl PlaygroundView {
    pub fn edgeless_camera(&self) -> EdgelessCamera {
        self.edgeless.camera
    }

    fn is_edgeless_viewport_measured(&self, vp_size: Size<Pixels>) -> bool {
        f32::from(vp_size.width) > 0.0
            && f32::from(vp_size.height) > 0.0
            && (!self.hide_chrome
                || self
                    .embedded_probe
                    .get()
                    .is_some_and(|(_, _, pw, ph)| pw > 0.0 && ph > 0.0))
    }

    fn apply_edgeless_camera_fit(
        &mut self,
        bounds: WorldRect,
        vp_size: Size<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let mut camera = self.edgeless_camera();
        camera.fit_to_bounds(bounds, vp_size, FOCUS_PADDING_PX);
        self.set_edgeless_camera(camera.pan_x, camera.pan_y, camera.zoom, cx);
    }

    pub(crate) fn focus_edgeless_selection(
        &mut self,
        selection: Vec<String>,
        vp_size: Size<Pixels>,
        has_window: bool,
        cx: &mut Context<Self>,
    ) {
        self.edgeless_set_selection(selection.iter().cloned(), cx);
        let targets: HashSet<&str> = selection.iter().map(String::as_str).collect();
        let all_painted = self.edgeless.has_rendered_doc_rev(self.doc_rev) && {
            let painted: HashSet<&str> = self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .map(|item| item.id.as_str())
                .collect();
            targets.iter().all(|id| painted.contains(id))
        };
        let measured =
            (has_window && f32::from(vp_size.width) > 0.0 && f32::from(vp_size.height) > 0.0)
                || self.is_edgeless_viewport_measured(vp_size);
        if all_painted
            && measured
            && let Some(bounds) = self
                .edgeless
                .authoring
                .world_aabb_for_ids(|id| targets.contains(id))
        {
            self.apply_edgeless_camera_fit(bounds, vp_size, cx);
            return;
        }
        if let Some(doc_id) = self.active_doc_id().map(str::to_owned) {
            self.pending_edgeless_focus = Some((
                doc_id,
                self.document().workspace.room().to_owned(),
                selection,
            ));
        }
        cx.notify();
    }

    fn resolve_focusable_spatial_ids(&self, element_ids: &[String]) -> Vec<String> {
        let Some(snapshot) = self.snapshot.as_deref() else {
            return Vec::new();
        };
        let spatial_ids =
            collect_snapshot_spatial_ids(snapshot, &self.edgeless_runtime.surface_cards);
        let rendered_painted: Option<HashSet<&str>> =
            self.edgeless.has_rendered_doc_rev(self.doc_rev).then(|| {
                self.edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .map(|item| item.id.as_str())
                    .collect()
            });
        let mut seen = HashSet::with_capacity(element_ids.len());
        element_ids
            .iter()
            .filter(|id| !id.is_empty() && seen.insert(id.as_str()))
            .filter(|id| {
                spatial_ids.contains(id.as_str())
                    && rendered_painted
                        .as_ref()
                        .is_none_or(|painted| painted.contains(id.as_str()))
            })
            .cloned()
            .collect()
    }

    /// Select the existing Edgeless canvas items in `element_ids` and fit the camera to their
    /// combined world bounding box.
    ///
    /// Returns `false` with no side effects when no page is mounted, the view is not in Edgeless
    /// mode, an IME composition is active, or none of `element_ids` match a visible spatial item
    /// in the current document. When any matched item has not been painted for the current
    /// revision or the viewport has not been measured, selection updates immediately and camera
    /// fitting runs on the next Edgeless scene pass.
    pub fn edgeless_select_and_focus(
        &mut self,
        element_ids: &[String],
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page_id.is_none()
            || self.mode != crate::PlaygroundMode::Edgeless
            || element_ids.is_empty()
            || self.has_active_ime_composition(cx)
        {
            return false;
        }
        let mut matched = self.resolve_focusable_spatial_ids(element_ids);
        if matched.is_empty() {
            return false;
        }

        if self.edgeless.authoring.inline_edit.is_some() {
            self.edgeless_commit_inline_edit_inner(None, cx);
            matched = self.resolve_focusable_spatial_ids(&matched);
            if matched.is_empty() {
                return false;
            }
        }

        let (_, vp_size) = self.canvas_rect_cached();
        self.focus_edgeless_selection(matched, vp_size, false, cx);
        true
    }

    /// Select the existing Edgeless canvas items in `element_ids` without moving the camera.
    ///
    /// Shares preflight guards with [`Self::edgeless_select_and_focus`] and clears any pending
    /// deferred focus so a stale focus request never moves the camera on a subsequent frame.
    pub fn edgeless_select_only(&mut self, element_ids: &[String], cx: &mut Context<Self>) -> bool {
        if self.page_id.is_none()
            || self.mode != crate::PlaygroundMode::Edgeless
            || element_ids.is_empty()
            || self.has_active_ime_composition(cx)
        {
            return false;
        }
        let mut matched = self.resolve_focusable_spatial_ids(element_ids);
        if matched.is_empty() {
            return false;
        }
        if self.edgeless.authoring.inline_edit.is_some() {
            self.edgeless_commit_inline_edit_inner(None, cx);
            matched = self.resolve_focusable_spatial_ids(&matched);
            if matched.is_empty() {
                return false;
            }
        }
        self.pending_edgeless_focus = None;
        self.edgeless_set_selection(matched, cx);
        true
    }

    pub(crate) fn apply_pending_edgeless_focus(
        &mut self,
        vp_size: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_edgeless_viewport_measured(vp_size) {
            return;
        }
        let Some((doc_id, workspace_id, ids)) = self.pending_edgeless_focus.take() else {
            return;
        };
        if self.mode != crate::PlaygroundMode::Edgeless
            || self.active_doc_id() != Some(doc_id.as_str())
            || self.document().workspace.room() != workspace_id
        {
            return;
        }
        let targets: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let Some(bounds) = self
            .edgeless
            .authoring
            .world_aabb_for_ids(|id| targets.contains(id))
        else {
            return;
        };
        self.apply_edgeless_camera_fit(bounds, vp_size, cx);
        window.request_animation_frame();
    }

    /// Visible world-space viewport `[x, y, w, h]` in Edgeless mode, or `None` in Page mode,
    /// when no page is mounted, or before the canvas has non-zero dimensions.
    pub fn edgeless_viewport_bounds(&self) -> Option<[f64; 4]> {
        if self.page_id.is_none() || self.mode != crate::PlaygroundMode::Edgeless {
            return None;
        }
        let (_, vp_size) = self.canvas_rect_cached();
        if f32::from(vp_size.width) <= 0.0 || f32::from(vp_size.height) <= 0.0 {
            return None;
        }
        let bounds = self.edgeless.camera.visible_world_bounds(vp_size);
        Some([
            f64::from(bounds.x),
            f64::from(bounds.y),
            f64::from(bounds.w),
            f64::from(bounds.h),
        ])
    }

    pub fn set_edgeless_camera(
        &mut self,
        pan_x: f32,
        pan_y: f32,
        zoom: f32,
        cx: &mut Context<Self>,
    ) {
        if !pan_x.is_finite() || !pan_y.is_finite() || !zoom.is_finite() || zoom <= 0.0 {
            return;
        }
        // A camera set against the measured pane supersedes its initial whole-board fit.
        if self
            .embedded_probe
            .get()
            .is_some_and(|(_, _, pw, ph)| pw > 0.0 && ph > 0.0)
        {
            self.embedded_probe_initialized = true;
        }
        self.pending_edgeless_focus = None;
        self.edgeless_camera_transition = None;
        self.edgeless_pan_fling = None;
        self.edgeless.set_camera(pan_x, pan_y, zoom);
        self.clear_database_hover_fields();
        cx.notify();
    }

    pub fn set_edgeless_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if !zoom.is_finite() || zoom <= 0.0 {
            return;
        }
        self.pending_edgeless_focus = None;
        self.edgeless_camera_transition = None;
        let (vp_origin, vp_size) = self.canvas_rect_cached();
        self.edgeless.set_zoom_centered(
            zoom,
            vp_origin,
            size(
                px(f32::from(vp_size.width).max(1.0)),
                px(f32::from(vp_size.height).max(1.0)),
            ),
        );
        self.clear_database_hover_fields();
        cx.notify();
    }

    pub fn set_edgeless_pan(&mut self, pan_x: f32, pan_y: f32, cx: &mut Context<Self>) {
        if !pan_x.is_finite() || !pan_y.is_finite() {
            return;
        }
        self.pending_edgeless_focus = None;
        self.edgeless_camera_transition = None;
        self.edgeless.set_pan(pan_x, pan_y);
        self.clear_database_hover_fields();
        cx.notify();
    }

    pub fn edgeless_last_frame_relayouts(&self) -> u64 {
        self.edgeless.last_frame_relayouts
    }

    /// Host-driven view-mode switch for embedded shells.
    ///
    /// Pass `active_window = Some(window)` only when the pane is active so inactive split panes
    /// never steal window focus. Resets `edgeless.camera_initialized` and `pill_motion`, and when
    /// switching to `Edgeless`, eagerly initializes the camera from the current snapshot and
    /// cached canvas rect so same-turn `edgeless_viewport_bounds()` matches the next frame.
    pub fn set_host_mode(
        &mut self,
        mode: crate::PlaygroundMode,
        active_window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.mode == mode {
            return;
        }
        self.apply_mode_switch_cleanup(mode, active_window, cx);
        self.edgeless.camera_initialized = false;
        self.edgeless_camera_transition = None;
        self.pill_motion = None;
        if mode == crate::PlaygroundMode::Edgeless {
            let (_, vp_size) = self.canvas_rect_cached();
            if let Some(snapshot) = self.snapshot.as_deref()
                && self.is_edgeless_viewport_measured(vp_size)
            {
                self.edgeless.ensure_camera_initialized(snapshot, vp_size);
            }
        }
        cx.notify();
    }

    /// Whether any active gesture, drag, inline editor, or focused Page Find field should block
    /// an external view-mode switch before mode-switch cleanup can commit CRDT state or steal focus.
    pub fn has_active_mode_switch_blocker(&self, window: &Window, cx: &ui::App) -> bool {
        self.edgeless.authoring.gesture.is_some()
            || self.edgeless.drag_pan_anchor.is_some()
            || self.edgeless_presentation.frame_drag.is_some()
            || self.editor.dragging
            || self.edgeless.authoring.editing_spatial_block().is_some()
            || self.edgeless.authoring.label_editor().is_some()
            || self.table_cell.is_some()
            || self.database_input.is_some()
            || self.caption_editor.is_some()
            || self.page_find.as_ref().is_some_and(|find| {
                find.input.read(cx).focus.is_focused(window)
                    || find
                        .replacement
                        .as_ref()
                        .is_some_and(|input| input.read(cx).focus.is_focused(window))
            })
            || self.image_resize_drag.is_some()
            || self.database_drag.is_some()
            || self.flow.database_state.states().any(|(_, st)| {
                let auth = &st.authoring;
                auth.column_resize.is_some()
                    || auth.calendar_drag.is_some()
                    || auth.calendar_resize_end.is_some()
                    || auth.kanban_drag.is_some()
            })
            || self.scrollbar_drag.is_some()
            || self.native_selection_drag_active
            || !self.mindmap_drags.is_empty()
            || self.overlays.dragged_block().is_some()
            || self.overlays.marquee_active()
            || self.overlays.is_hscroll_dragging()
            || self.overlays.table_hover.add_drag.is_some()
    }

    pub fn edgeless_scroll_zoom(&self) -> bool {
        self.edgeless_scroll_zoom
    }

    pub fn set_edgeless_scroll_zoom(&mut self, enabled: bool) {
        self.edgeless_scroll_zoom = enabled;
    }

    pub(crate) fn on_edgeless_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_region_drag_active() {
            return;
        }
        if event.source == ui::ScrollSource::Touch {
            if self.capture_table_axis_touch_scroll(window, cx)
                || self.touch_strokes.current() != crate::TouchStart::Content
                || self.active_touch_owner == crate::TouchStrokeOwner::AudioScrub
            {
                return;
            }
            if event.touch_phase == ui::TouchPhase::Started
                || self.active_touch_owner == crate::TouchStrokeOwner::None
            {
                let d = event.delta.pixel_delta(px(SCROLL_LINE));
                let x0 = f32::from(event.position.x) - f32::from(d.x);
                let y0 = f32::from(event.position.y) - f32::from(d.y);
                if self.hits_ready_audio_waveform(x0, y0).is_some() {
                    self.active_touch_owner = crate::TouchStrokeOwner::AudioScrub;
                    return;
                }
            }
        }
        let delta = event.delta.pixel_delta(px(SCROLL_LINE));
        if !f32::from(delta.x).is_finite()
            || !f32::from(delta.y).is_finite()
            || !f32::from(event.position.x).is_finite()
            || !f32::from(event.position.y).is_finite()
        {
            return;
        }
        let now_ms = self.now_ms(cx);
        self.touch_selection_menu_open = false;
        self.overlays.close_context_menu(now_ms);
        self.pending_edgeless_focus = None;
        self.edgeless_camera_transition = None;
        self.edgeless_pan_fling = None;
        let (vp_origin, _) = self.canvas_rect_cached();
        if event.modifiers.control || event.modifiers.platform || self.edgeless_scroll_zoom {
            let target_zoom = blocksuite_editor::edgeless::EdgelessCamera::normalize_wheel_delta_y(
                -f32::from(delta.y),
                self.edgeless.camera.zoom,
            );
            self.edgeless
                .camera
                .zoom_at(target_zoom, event.position, vp_origin);
        } else if event.modifiers.shift && f32::from(delta.x).abs() < 1e-3 {
            self.edgeless
                .camera
                .pan_by_screen_delta(f32::from(delta.y), 0.0);
        } else {
            self.edgeless
                .camera
                .pan_by_screen_delta(f32::from(delta.x), f32::from(delta.y));
        }
        self.edgeless.camera_initialized = true;
        self.clear_database_hover_fields();
        cx.notify();
    }

    pub(crate) fn on_edgeless_pinch(
        &mut self,
        event: &PinchEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_region_drag_active()
            || !event.delta.is_finite()
            || event.delta.abs() < 1e-6
            || !f32::from(event.position.x).is_finite()
            || !f32::from(event.position.y).is_finite()
        {
            return;
        }
        self.pending_edgeless_focus = None;
        self.edgeless_camera_transition = None;
        let (vp_origin, _) = self.canvas_rect_cached();
        let target_zoom = self.edgeless.camera.zoom * (1.0 + event.delta).max(0.05);
        self.edgeless
            .camera
            .zoom_at(target_zoom, event.position, vp_origin);
        self.edgeless.camera_initialized = true;
        self.clear_database_hover_fields();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use ui::{
        KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseMoveEvent, PlatformInput,
        ScrollDelta, ScrollEvent, TouchPhase, point, px, size,
    };

    use crate::edgeless::edgeless_toolbar_tests::start_edgeless_toolbar_view;

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn edgeless_scroll_zoom_toggles_unmodified_wheel_between_pan_and_zoom() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        hw.request_frame();

        let wheel = |dy: f32| {
            PlatformInput::Scroll(ScrollEvent {
                position: point(px(400.0), px(300.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            })
        };

        // Default (`edgeless_scroll_zoom == false`): unmodified wheel pans and keeps zoom constant.
        let before = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    assert!(!v.edgeless_scroll_zoom());
                    v.edgeless_camera()
                })
            })
            .expect("read camera");
        hw.dispatch_input(wheel(-60.0));
        let after_pan = app
            .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera()))
            .expect("read camera");
        assert!((after_pan.zoom - before.zoom).abs() < 1e-5);
        assert!((after_pan.pan_y - before.pan_y).abs() > 1.0);

        // Enabled (`edgeless_scroll_zoom == true`): unmodified wheel zooms the canvas.
        app.update(|cx| win.update(cx, |v, _, _| v.set_edgeless_scroll_zoom(true)))
            .expect("enable scroll zoom");
        hw.dispatch_input(wheel(-60.0));
        let after_zoom = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    assert!(v.edgeless_scroll_zoom());
                    v.edgeless_camera()
                })
            })
            .expect("read camera");
        assert!(
            (after_zoom.zoom - after_pan.zoom).abs() > 1e-3,
            "expected zoom change with edgeless_scroll_zoom=true: before={} after={}",
            after_pan.zoom,
            after_zoom.zoom
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn pending_edgeless_focus_cancels_on_keyboard_zoom_middle_pan_and_zoom_bar_transition() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                let pending = || Some(("doc".into(), "ws".into(), vec!["pending-target".into()]));

                // 1. Keyboard zoom reset (`alt-0`) cancels pending deferred focus.
                v.pending_edgeless_focus = pending();
                let alt0 = KeyDownEvent {
                    keystroke: Keystroke::parse("alt-0").expect("alt-0"),
                    is_held: false,
                    prefer_character_input: false,
                };
                assert!(v.edgeless_key_down(&alt0, window, cx));
                assert!(
                    v.pending_edgeless_focus.is_none(),
                    "alt-0 shortcut must clear pending_edgeless_focus"
                );

                // 2. Middle-button drag pan cancels pending deferred focus.
                v.pending_edgeless_focus = pending();
                v.edgeless.drag_pan_anchor = Some(point(px(200.0), px(200.0)));
                let drag = MouseMoveEvent {
                    position: point(px(260.0), px(230.0)),
                    pressed_button: Some(MouseButton::Middle),
                    modifiers: Modifiers::none(),
                };
                v.on_edgeless_pointer_move(&drag, window, cx);
                assert!(
                    v.pending_edgeless_focus.is_none(),
                    "middle-button drag pan must clear pending_edgeless_focus"
                );
                v.edgeless.drag_pan_anchor = None;

                // 3. Zoom bar animated camera transition cancels pending deferred focus.
                v.pending_edgeless_focus = pending();
                v.animate_edgeless_camera(
                    size(px(800.0), px(600.0)),
                    |cam| cam.zoom_at(1.25, point(px(400.0), px(300.0)), point(px(0.0), px(0.0))),
                    cx,
                );
                assert!(
                    v.pending_edgeless_focus.is_none(),
                    "zoom bar transition must clear pending_edgeless_focus"
                );
            })
        })
        .expect("run cancellation assertions");
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn mode_switch_blocker_covers_image_resize_and_database_drags() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                assert!(!v.has_active_mode_switch_blocker(window, cx));

                // 1. Page image resize drag blocks mode switch.
                v.image_resize_drag = Some(crate::ImageResizeDrag {
                    block_id: "img-1".into(),
                    side: crate::overlays::ImageResizeSide::Right,
                    start_x: 100.0,
                    start_w: 200.0,
                    start_h: 120.0,
                    max_w: 600.0,
                    aspect: 120.0 / 200.0,
                    align: blocksuite_playground_doc::read::TextAlign::Left,
                    preview_w: 220.0,
                    preview_h: 132.0,
                    moved: true,
                    via_touch: false,
                });
                assert!(v.has_active_mode_switch_blocker(window, cx));
                v.image_resize_drag = None;
                assert!(!v.has_active_mode_switch_blocker(window, cx));

                // 2. Database column resize authoring state blocks mode switch.
                v.flow.database_state.authoring_mut("db-1").column_resize =
                    Some(blocksuite_editor::database::ColumnResizePreview {
                        column_id: "col-1".into(),
                        preview_width_px: 180,
                    });
                assert!(v.has_active_mode_switch_blocker(window, cx));
                v.flow.database_state.authoring_mut("db-1").column_resize = None;
                assert!(!v.has_active_mode_switch_blocker(window, cx));

                // 3. Middle-button pan drag, Page text drag, and presentation frame drag block.
                v.edgeless.drag_pan_anchor = Some(point(px(200.0), px(200.0)));
                assert!(v.has_active_mode_switch_blocker(window, cx));
                v.edgeless.drag_pan_anchor = None;
                assert!(!v.has_active_mode_switch_blocker(window, cx));

                v.editor.dragging = true;
                assert!(v.has_active_mode_switch_blocker(window, cx));
                v.editor.dragging = false;
                assert!(!v.has_active_mode_switch_blocker(window, cx));

                v.start_presentation_frame_drag("frame-1", 10.0, 10.0);
                assert!(v.has_active_mode_switch_blocker(window, cx));
                v.edgeless_presentation.frame_drag = None;
                assert!(!v.has_active_mode_switch_blocker(window, cx));

                // 4. Real mode switch clears active camera transition so returning to Edgeless
                // does not let a stale zoom animation overwrite the freshly fitted camera.
                v.animate_edgeless_camera(
                    size(px(800.0), px(600.0)),
                    |cam| cam.zoom_at(2.5, point(px(400.0), px(300.0)), point(px(0.0), px(0.0))),
                    cx,
                );
                assert!(v.edgeless_camera_transition.is_some());
                v.set_host_mode(crate::PlaygroundMode::Page, Some(window), cx);
                assert!(v.edgeless_camera_transition.is_none());
                v.set_host_mode(crate::PlaygroundMode::Edgeless, Some(window), cx);
                let bounds_same_turn = v.edgeless_viewport_bounds();
                assert!(bounds_same_turn.is_some());
                assert!(v.edgeless_camera_transition.is_none());
            })
        })
        .expect("run mode switch blocker assertions");
        hw.request_frame();
        app.update(|cx| {
            win.read_with(cx, |v, _| {
                assert!(v.edgeless_camera_transition.is_none());
            })
        })
        .expect("verify transition stays cleared next frame");
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn set_camera_zoom_pan_and_pinch_reject_non_finite_and_non_positive_zoom() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                v.set_edgeless_camera(50.0, 80.0, 1.5, cx);
                let baseline = v.edgeless_camera();
                for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -2.0] {
                    v.set_edgeless_camera(bad, 80.0, bad, cx);
                    assert_eq!(v.edgeless_camera(), baseline);
                    v.set_edgeless_zoom(bad, cx);
                    assert_eq!(v.edgeless_camera(), baseline);
                    if !bad.is_finite() {
                        v.set_edgeless_pan(bad, 80.0, cx);
                        assert_eq!(v.edgeless_camera(), baseline);
                        v.on_edgeless_pinch(
                            &ui::PinchEvent {
                                position: point(px(300.0), px(200.0)),
                                delta: bad,
                                modifiers: Modifiers::none(),
                                phase: TouchPhase::Moved,
                            },
                            window,
                            cx,
                        );
                        assert_eq!(v.edgeless_camera(), baseline);
                    }
                }
            })
        })
        .expect("camera non-finite guard");
    }
}

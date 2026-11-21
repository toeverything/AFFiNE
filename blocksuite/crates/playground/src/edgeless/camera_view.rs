//! Camera entry points of [`PlaygroundView`]: host camera control, wheel and pinch input.

use ui::{PinchEvent, ScrollEvent, Window, prelude::*, px, size};

use super::EdgelessCamera;
use crate::{PlaygroundView, SCROLL_LINE};

impl PlaygroundView {
    pub fn edgeless_camera(&self) -> EdgelessCamera {
        self.edgeless.camera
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
        // A camera set against the measured pane supersedes its initial whole-board fit.
        if self.embedded_probe.get().is_some() {
            self.embedded_probe_initialized = true;
        }
        self.edgeless_camera_transition = None;
        self.edgeless_pan_fling = None;
        self.edgeless.set_camera(pan_x, pan_y, zoom);
        self.clear_database_hover_fields();
        cx.notify();
    }

    pub fn set_edgeless_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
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
        self.edgeless_camera_transition = None;
        self.edgeless.set_pan(pan_x, pan_y);
        self.clear_database_hover_fields();
        cx.notify();
    }

    pub fn edgeless_last_frame_relayouts(&self) -> u64 {
        self.edgeless.last_frame_relayouts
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
        let now_ms = self.now_ms(cx);
        self.touch_selection_menu_open = false;
        self.overlays.close_context_menu(now_ms);
        self.edgeless_camera_transition = None;
        self.edgeless_pan_fling = None;
        let delta = event.delta.pixel_delta(px(SCROLL_LINE));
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
        if event.delta.abs() < 1e-6 {
            return;
        }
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
    use ui::{Modifiers, PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point, px};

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
}

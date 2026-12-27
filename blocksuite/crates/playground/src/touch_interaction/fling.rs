//! Render-phase inertial fling steppers for Page, code blocks, popovers, record sheet, and
//! Edgeless canvas.

use ui::Window;

use crate::PlaygroundView;

use super::PopoverFlingTarget;

impl PlaygroundView {
    pub(crate) fn step_page_flings(&mut self, now_ms: f64, window: &mut Window) {
        if self.pdf_viewer.is_open() {
            self.page_scroll_fling = None;
            self.code_scroll_fling = None;
            self.popover_scroll_fling = None;
            self.step_pdf_viewer_flings(now_ms, window);
            return;
        }
        if let Some((target, fling)) = self.popover_scroll_fling.clone() {
            let next = fling.value_at(now_ms) as f32;
            let (max_scroll, alive) = match &target {
                PopoverFlingTarget::CodeLangPicker => {
                    if let Some(picker) = self.overlays.code_lang_picker_mut() {
                        let max_s = picker.max_scroll;
                        picker.scroll_offset = next.clamp(0.0, max_s);
                        (max_s, true)
                    } else {
                        (0.0, false)
                    }
                }
                PopoverFlingTarget::SelectPopover(block_id) => {
                    if let Some(max_scroll) =
                        self.database_select_popover_scroll_limit(block_id, window)
                    {
                        self.flow
                            .database_state
                            .authoring_mut(block_id)
                            .select_scroll_y = next.clamp(0.0, max_scroll);
                        (max_scroll, true)
                    } else {
                        (0.0, false)
                    }
                }
            };
            let vel = fling.velocity_at(now_ms);
            if !alive
                || vel.abs() <= fling.stop_velocity
                || (next <= 0.0 && vel <= 0.0)
                || (next >= max_scroll && vel >= 0.0)
            {
                self.popover_scroll_fling = None;
            } else {
                window.request_animation_frame();
            }
            return;
        }
        if self.database_record_sheet.is_some() {
            if let Some((_, _, _, _, max_scroll)) = self.record_sheet_geometry(window) {
                self.page_scroll_fling = None;
                self.code_scroll_fling = None;
                if let Some(s) = self.database_record_sheet.as_mut()
                    && let Some(fling) = s.scroll_fling
                {
                    let next = fling.value_at(now_ms) as f32;
                    let clamped = next.clamp(0.0, max_scroll);
                    s.scroll_y = clamped;
                    let vel = fling.velocity_at(now_ms);
                    if vel.abs() <= fling.stop_velocity
                        || (next <= 0.0 && vel <= 0.0)
                        || (next >= max_scroll && vel >= 0.0)
                    {
                        s.scroll_fling = None;
                    } else {
                        window.request_animation_frame();
                    }
                }
                return;
            }
            self.database_record_sheet = None;
        }
        if let Some(fling) = self.page_scroll_fling {
            let next = fling.value_at(now_ms) as f32;
            let clamped = next.clamp(0.0, self.max_scroll);
            self.scroll_y = clamped;
            let vel = fling.velocity_at(now_ms);
            if vel.abs() <= fling.stop_velocity
                || (next <= 0.0 && vel <= 0.0)
                || (next >= self.max_scroll && vel >= 0.0)
            {
                self.page_scroll_fling = None;
            } else {
                window.request_animation_frame();
            }
        }
        if let Some((block_id, fling)) = self.code_scroll_fling.clone() {
            let next = fling.value_at(now_ms) as f32;
            let cur = self.overlays.code_scroll_x(&block_id);
            let delta = next - cur;
            let moved =
                self.snapshot
                    .clone()
                    .zip(self.flow_layout())
                    .is_some_and(|(snap, layout)| {
                        let Some(block) = layout.block(&block_id) else {
                            return false;
                        };
                        let geom = self.current_page_geometry(self.window_size.0);
                        let sx = geom.column_x + block.x + block.body.width * 0.5;
                        let sy = self.topbar_height() + block.y + block.body.height * 0.5
                            - self.scroll_y;
                        let scene = self.overlay_scene(
                            &snap,
                            &layout,
                            window.layout_direction(),
                            None,
                            &self.flow.local_collapsed,
                        );
                        self.overlays.scroll_code(&scene, sx, sy, -delta, 0.0)
                    });
            // The first step comes in the frame that starts the fling and has no distance.
            if (!moved && delta != 0.0) || fling.velocity_at(now_ms).abs() <= fling.stop_velocity {
                self.code_scroll_fling = None;
            } else {
                window.request_animation_frame();
            }
        }
    }

    pub(crate) fn step_edgeless_fling(&mut self, now_ms: f64, window: &mut Window) {
        if let Some((fx, fy)) = self.edgeless_pan_fling {
            self.edgeless.camera.pan_x = fx.value_at(now_ms) as f32;
            self.edgeless.camera.pan_y = fy.value_at(now_ms) as f32;
            self.edgeless.camera_initialized = true;
            self.clear_database_hover_fields();
            if fx.velocity_at(now_ms).abs() <= fx.stop_velocity
                && fy.velocity_at(now_ms).abs() <= fy.stop_velocity
            {
                self.edgeless_pan_fling = None;
            } else {
                window.request_animation_frame();
            }
        }
    }
}

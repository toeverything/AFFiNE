//! Hit-testing helpers for the active inline `EdgelessLabelEditor`.

use ui::{Window, point, px};

use crate::PlaygroundView;

use super::{
    LabelTarget, label_editor_text_origin, layout_label_editor_paragraph, point_in_rotated_rect,
    rotate_point_around,
};

impl PlaygroundView {
    /// Return whether window coordinates `(sx, sy)` hit the active Edgeless inline label editor.
    pub(crate) fn edgeless_point_in_label_editor(&self, sx: f32, sy: f32, window: &Window) -> bool {
        let Some(ed) = self.edgeless.authoring.label_editor() else {
            return false;
        };
        let (vp_origin, _) = self.canvas_rect(window);
        let wp = self
            .edgeless
            .camera
            .screen_to_world(point(px(sx), px(sy)), vp_origin);
        let wx = f32::from(wp.x);
        let wy = f32::from(wp.y);
        let pt = point(px(sx), px(sy));
        match &ed.target {
            _ if ed.target.rotates_in_place() => {
                point_in_rotated_rect(wx, wy, ed.shown_world_rect(), ed.effective_rotate_deg())
            }
            // The title editor replaces its pill, so only the visible box inside the canvas counts.
            LabelTarget::FrameTitle { .. } => self
                .edgeless_label_screen_bounds(window)
                .is_some_and(|b| b.contains(&pt)),
            _ => {
                self.edgeless_label_screen_bounds(window)
                    .is_some_and(|b| b.contains(&pt))
                    || point_in_rotated_rect(wx, wy, ed.world_rect, 0.0)
            }
        }
    }

    /// Hit-test the UTF-16 caret offset and whether `(sx, sy)` lies inside the painted
    /// selection highlight of the active Edgeless label editor.
    pub(crate) fn hit_label_editor_at(
        &self,
        sx: f32,
        sy: f32,
        window: &mut Window,
    ) -> Option<(usize, bool)> {
        let bounds = self.edgeless_label_layout_screen_bounds(window);
        let ed = self.edgeless.authoring.label_editor()?;
        let res = bounds
            .and_then(|b| {
                let zoom = self.edgeless.camera.zoom;
                let laid_out = layout_label_editor_paragraph(
                    ed,
                    f32::from(b.size.width),
                    zoom,
                    self.theme,
                    window,
                )?;
                let (ox, oy) = label_editor_text_origin(
                    ed,
                    f32::from(b.size.height),
                    f32::from(laid_out.size().height),
                    zoom,
                );
                let rot = ed.effective_rotate_deg();
                let (ux, uy) = if rot.abs() > 1e-4 {
                    let cx_s = f32::from(b.origin.x) + f32::from(b.size.width) * 0.5;
                    let cy_s = f32::from(b.origin.y) + f32::from(b.size.height) * 0.5;
                    rotate_point_around(sx, sy, cx_s, cy_s, -rot)
                } else {
                    (sx, sy)
                };
                let local_pt = point(px(ux) - b.origin.x - px(ox), px(uy) - b.origin.y - px(oy));
                let off = laid_out.hit_test(local_pt).utf16_offset as usize;
                let in_sel = !ed.composing()
                    && !ed.input.selection.is_empty()
                    && laid_out
                        .selection_rects(
                            ed.input.selection.start as u64,
                            ed.input.selection.end as u64,
                        )
                        .iter()
                        .any(|r| r.contains(&local_pt));
                Some((off, in_sel))
            })
            .unwrap_or_else(|| (ed.input.text.encode_utf16().count(), false));
        Some(res)
    }
}

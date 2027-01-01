//! Edgeless smooth `170ms` camera zoom/fit transition and `230ms` Shape subpanel motion glue.

use ui::{AnyElement, Context, Pixels, Size, Window, prelude::*};

use crate::{PlaygroundView, theme::Palette};

use super::{CameraTransition, EdgelessCamera, ShapePickerVisualState};

impl PlaygroundView {
    /// Step any in-flight `170ms` camera zoom/fit transition before preparing the Edgeless scene.
    pub(crate) fn step_edgeless_camera_transition(
        &mut self,
        now_ms: f64,
        vp_size: Size<Pixels>,
        window: &mut Window,
    ) {
        if let Some(transition) = self.edgeless_camera_transition {
            self.edgeless.camera = transition.camera_at(now_ms, vp_size);
            self.clear_database_hover_fields();
            if transition.is_finished(now_ms) {
                self.edgeless_camera_transition = None;
            } else {
                window.request_animation_frame();
            }
        }
    }

    /// Step active Edgeless shape-picker transitions and build the zoom bar + toolbar.
    pub(crate) fn step_edgeless_controls_and_toolbar(
        &mut self,
        vp_origin: ui::Point<Pixels>,
        vp_size: Size<Pixels>,
        viewport_width: f32,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let now_ms = self.now_ms(cx);
        // Structural invariant: whenever the Shape tool or its subpanel is no longer active,
        // ensure any open subpanel presence begins its 230ms close transition.
        if (!self.edgeless.authoring.tool.is_shape() || !self.edgeless.authoring.shape_picker_open)
            && let Some(p) = self.edgeless_shape_picker_presence.as_mut()
            && !p.closing
        {
            p.close(now_ms);
        }
        if self
            .edgeless_shape_picker_presence
            .is_some_and(|p| p.gone(now_ms))
        {
            self.edgeless_shape_picker_presence = None;
        }
        if self
            .edgeless_shape_picker_presence
            .is_some_and(|p| p.in_flight(now_ms) || p.closing)
        {
            window.request_animation_frame();
        }

        let toolbar_visible = !self.edgeless_readonly;
        let direction = window.layout_direction();
        let safe = window.insets().safe_area;
        let safe_start = f32::from(match direction {
            ui::Direction::Ltr => safe.left,
            ui::Direction::Rtl => safe.right,
        })
        .max(0.0);
        let safe_bottom = f32::from(safe.bottom).max(0.0);
        let on_fit =
            move |this: &mut Self, _: &ui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                if let Some(snap) = this.snapshot.clone() {
                    let bounds = this.edgeless.scene_world_bounds(&snap);
                    this.animate_edgeless_camera(
                        vp_size,
                        |cam| cam.fit_to_bounds(bounds, vp_size, 48.0),
                        cx,
                    );
                }
            };
        let extra_quick = self.active_edgeless_region_tools().len();
        let zoom_controls = if self.form_factor.is_touch_form_factor() {
            Some(super::build_mobile_zoom_ruler(
                self.edgeless.camera.zoom,
                viewport_width,
                toolbar_visible,
                !self.is_edgeless_write_readonly(),
                extra_quick,
                direction,
                safe_start,
                safe_bottom,
                palette,
                self.theme,
                self.locale,
                on_fit,
                cx,
            ))
        } else if !self.is_edgeless_write_readonly() {
            Some(super::build_zoom_controls(
                self.edgeless.camera.zoom,
                viewport_width,
                toolbar_visible,
                extra_quick,
                direction,
                safe_start,
                safe_bottom,
                palette,
                self.theme,
                self.locale,
                move |this: &mut Self, _, _, cx| {
                    this.animate_edgeless_camera(
                        vp_size,
                        |cam| cam.zoom_out(vp_origin, vp_size),
                        cx,
                    );
                },
                move |this: &mut Self, _, _, cx| {
                    this.animate_edgeless_camera(
                        vp_size,
                        |cam| cam.reset_zoom(vp_origin, vp_size),
                        cx,
                    );
                },
                move |this: &mut Self, _, _, cx| {
                    this.animate_edgeless_camera(
                        vp_size,
                        |cam| cam.zoom_in(vp_origin, vp_size),
                        cx,
                    );
                },
                on_fit,
                cx,
            ))
        } else {
            None
        };
        // Skip presence layout when neither the room nor the host has remote state.
        if self.state.awareness.has_remote_clients() || !self.embedded_remote_awareness().is_empty()
        {
            self.edgeless.remote_peers = self.edgeless_remote_peers(palette);
        } else if !self.edgeless.remote_peers.is_empty() {
            self.edgeless.remote_peers.clear();
        }

        let viewport_height = f32::from(vp_size.height);
        if !self.edgeless.authoring.selection.is_empty()
            && let Some(snap) = self.snapshot.as_ref()
        {
            super::sync_selection_from_snapshot(&mut self.edgeless.authoring, snap);
        }
        let note_slicer = (toolbar_visible
            && !self.is_page_write_readonly()
            && self.edgeless.authoring.inline_edit.is_none()
            && self.edgeless.authoring.gesture.is_none())
        .then(|| {
            let snap = self.snapshot.as_ref()?;
            let single = self.edgeless.authoring.single_selected()?;
            if single.kind != super::SpatialItemKind::Note || single.locked {
                return None;
            }
            let split_idx = self
                .edgeless
                .authoring
                .hovered_note_slice
                .as_ref()
                .filter(|(id, _)| id == &single.id)
                .map(|(_, idx)| *idx)?;
            let layout = self.edgeless.cached_block_layout(&single.id, true)?;
            super::build_note_slicer_overlay(
                snap,
                single,
                &layout,
                split_idx,
                self.edgeless.camera,
                viewport_width,
                viewport_height,
                palette,
                self.locale,
                cx,
            )
        })
        .flatten();
        let element_toolbar_built = self.render_element_toolbar(vp_size, palette, window, cx);
        let element_toolbar = if let Some((el, hitboxes)) = element_toolbar_built {
            self.edgeless.authoring.toolbar_hitboxes = hitboxes;
            Some(el)
        } else {
            self.edgeless.authoring.toolbar_hitboxes.clear();
            None
        };
        // The link picker goes over every canvas control, the creation toolbar included.
        let link_picker =
            self.edgeless_link_picker_layer(vp_size, palette, cx)
                .map(|(el, rect)| {
                    self.edgeless.authoring.toolbar_hitboxes.push(rect);
                    el
                });
        let canvas_controls = match (zoom_controls, element_toolbar) {
            (Some(zoom), Some(element_toolbar)) => ui::div()
                .absolute()
                .inset_0()
                .child(zoom)
                .child(element_toolbar)
                .into_any_element(),
            (Some(zoom), None) => zoom,
            (None, Some(element_toolbar)) => element_toolbar,
            (None, None) => ui::div().into_any_element(),
        };
        let toolbar = toolbar_visible.then(|| {
            let picker_state = self.edgeless_shape_picker_presence.and_then(|presence| {
                let progress = presence.progress(now_ms);
                if presence.closing && progress <= 0.0 {
                    return None;
                }
                Some(ShapePickerVisualState {
                    active_shape: self.edgeless.authoring.active_shape_type(),
                    progress,
                    interactive: !presence.closing,
                })
            });
            let is_hl = self.edgeless.authoring.tool == super::EdgelessTool::Highlighter;
            let (pen_color, pen_width) = self.edgeless.authoring.props.pen(is_hl);
            let brush_style = (super::active_pen_swatch(is_hl, pen_color), pen_width);
            let creation = super::build_edgeless_toolbar(
                self.edgeless.authoring.tool,
                picker_state,
                brush_style,
                self.edgeless.authoring.props.resolved(),
                self.active_edgeless_region_tools(),
                viewport_width,
                viewport_height,
                self.form_factor.is_touch_form_factor(),
                direction,
                safe_start,
                safe_bottom,
                palette,
                self.theme,
                self.locale,
                cx,
            );
            if let Some(note_slicer) = note_slicer {
                ui::div()
                    .absolute()
                    .inset_0()
                    .child(note_slicer)
                    .child(creation)
                    .into_any_element()
            } else {
                creation
            }
        });
        match (link_picker, toolbar) {
            (Some(picker), toolbar) => {
                let layer = ui::div()
                    .absolute()
                    .inset_0()
                    .children(toolbar)
                    .child(picker)
                    .into_any_element();
                (canvas_controls, Some(layer))
            }
            (None, toolbar) => (canvas_controls, toolbar),
        }
    }

    /// Start or smoothly retarget a `170ms` ease-out camera transition on the scheduler clock.
    pub(crate) fn animate_edgeless_camera(
        &mut self,
        vp_size: Size<Pixels>,
        compute_target: impl FnOnce(&mut EdgelessCamera),
        cx: &mut Context<Self>,
    ) {
        if self.is_region_drag_active() {
            return;
        }
        self.pending_edgeless_focus = None;
        let now_ms = self.now_ms(cx);
        let current = match self.edgeless_camera_transition {
            Some(tr) => tr.camera_at(now_ms, vp_size),
            None => self.edgeless.camera,
        };
        let mut target = match self.edgeless_camera_transition {
            Some(tr) => tr.target_camera(),
            None => current,
        };
        compute_target(&mut target);
        self.edgeless.camera_initialized = true;
        if cx.reduce_motion() {
            self.edgeless.camera = target;
            self.edgeless_camera_transition = None;
        } else {
            self.edgeless.camera = current;
            self.edgeless_camera_transition =
                Some(CameraTransition::new(current, target, vp_size, now_ms));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn edgeless_zoom_controls_hide_when_readonly_and_active_mode_readonly_allows_split_mode() {
        let (_platform, app, win, hw) =
            crate::edgeless::edgeless_toolbar_tests::start_edgeless_toolbar_view();

        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            snap.elements.contains_key("chrome.edgeless_zoom"),
            "editable desktop Edgeless must show zoom controls"
        );

        // Setting edgeless_readonly hides desktop zoom controls (matching JS zoom-toolbar.ts:148).
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_edgeless_readonly(true, w, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            !snap.elements.contains_key("chrome.edgeless_zoom"),
            "read-only desktop Edgeless must hide zoom controls"
        );

        // Split-mode: page_readonly=true, edgeless_readonly=false in Edgeless mode stays writable.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_edgeless_readonly(false, w, cx);
                v.set_page_readonly(true, cx);
                assert!(!v.active_mode_readonly());
                assert!(
                    !v.editor_selection(cx).expect("selection").readonly,
                    "Edgeless selection.readonly must follow active_mode_readonly()"
                );
            })
        })
        .unwrap();
        hw.request_frame();
        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            snap.elements.contains_key("chrome.edgeless_zoom"),
            "split-mode writable Edgeless must keep zoom controls"
        );

        // Switching to Page mode with page_readonly=true flips active_mode_readonly() to true.
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_mode(crate::PlaygroundMode::Page, w, cx);
                assert!(v.active_mode_readonly());
                assert!(
                    v.editor_selection(cx).expect("selection").readonly,
                    "Page selection.readonly must follow active_mode_readonly()"
                );
            })
        })
        .unwrap();
    }
}

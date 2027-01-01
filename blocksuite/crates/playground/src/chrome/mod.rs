mod active_note;
mod active_note_controls;
mod ime;
mod note_header;
mod page;
#[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
mod topbar;

pub(crate) use active_note::ActiveNoteFlowCache;
pub(crate) use ime::ImeInsetsState;

use ui::{AnyElement, MouseButton, Window, canvas, div, point, prelude::*, px, size};

use crate::theme::{FONT_SANS, Palette};

use super::*;

fn uses_mobile_keyboard_slot(touch_host: bool, embedded: bool, viewport_width: f32) -> bool {
    touch_host || (!embedded && viewport_width < 600.0)
}

impl PlaygroundView {
    /// Prepare `snapshot` into `state` for a read-only preview. The preview uses the page
    /// titles, decoded images, PDF previews and document directory of this view, and never
    /// its selection, preedit, camera or local folds.
    pub fn prepare_preview_scene(
        &self,
        state: &mut edgeless::EdgelessCanvasState,
        snapshot: &PageSnapshot,
        doc_rev: u64,
        theme: PlaygroundTheme,
        window: &Window,
    ) -> edgeless::PreparedEdgelessScene {
        state.set_surface_cards(std::rc::Rc::clone(&self.edgeless_runtime.surface_cards));
        state.set_surface_cards_readonly(true);
        let (env_rev, preview_rev) = self.preview_revisions();
        let offset_at = self.utc_offset_resolver();
        let input = edgeless::EdgelessRenderInput {
            snapshot,
            doc_rev,
            env_rev,
            preview_rev,
            preedit_nonce: 0,
            theme,
            palette: &theme.palette(),
            page_titles: &self.page_titles,
            images: &self.images,
            pdf_previews: Some(&self.pdf_previews),
            audio_paints: self.audio.edgeless_paints(),
            doc_directory: Some(self.doc_directory()),
            viewport_width: 0.0,
            viewport_height: 0.0,
            direction: window.layout_direction(),
            locale: self.locale,
            form_factor: self.form_factor,
            utc_offset_minutes: self.local_calendar_clock().1,
            utc_offset_at: Some(&offset_at),
            editing_selection: None,
            local_collapsed: None,
            default_code_line_numbers: self.default_code_line_numbers,
        };
        edgeless::prepare_edgeless_scene(state, &input, window)
    }

    fn render_edgeless(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(snapshot) = self.snapshot.clone() else {
            return div()
                .flex_1()
                .w_full()
                .min_h_0()
                .bg(palette.background_secondary)
                .snapshot(
                    ui::snap_id!("{}", edgeless::EDGELESS_VIEWPORT_ID),
                    Some(ui::snap_id!("root.canvas")),
                )
                .into_any_element();
        };

        let vp_origin = point(px(0.0), px(self.topbar_height()));
        let vp_size = size(px(viewport_width.max(1.0)), px(viewport_height.max(1.0)));
        let presenting = self.edgeless.authoring.tool == edgeless::EdgelessTool::Present;
        if presenting {
            self.update_presentation_camera(vp_size);
        }
        if viewport_width > 0.0 && viewport_height > 0.0 {
            self.edgeless.ensure_camera_initialized(&snapshot, vp_size);
        }
        let now_ms = self.now_ms(cx);
        self.edgeless.authoring.last_frame_now_ms = now_ms;
        self.step_edgeless_fling(now_ms, window);
        self.step_edgeless_camera_transition(now_ms, vp_size, window);

        self.flow.database_state.mobile_readonly = self.database_readonly;
        self.flow.database_state.write_readonly = self.is_database_write_readonly();
        self.flow.database_state.clock_ms = self.local_calendar_now(cx).0;
        self.edgeless
            .caption_draft
            .clone_from(&self.flow.caption_draft);
        self.edgeless
            .image_resize_preview
            .clone_from(&self.flow.image_resize_preview);
        if let Some((note_id, true)) = self.edgeless.authoring.editing_spatial_block() {
            let note_id = note_id.to_string();
            self.edgeless
                .sync_note_database_state(&note_id, &self.flow.database_state);
        }
        let render_snapshot = self
            .preedit_snapshot_rc()
            .unwrap_or_else(|| std::sync::Arc::clone(&snapshot));
        let preedit_nonce = self.editor.preedit_nonce();
        let editing_selection = self
            .edgeless
            .authoring
            .editing_spatial_block()
            .map(|(id, is_note)| (id.to_string(), is_note))
            .or_else(|| self.edgeless_readonly_selection_target.clone())
            .and_then(|(editing_id, is_note)| {
                if self.native_suppresses_gpu_caret_and_selection {
                    return None;
                }
                let sel = self.editor.selection.clone()?;
                let focus = self.visual_focus()?;
                Some((editing_id, is_note, sel, focus))
            });
        let (_, utc_offset_minutes) = self.local_calendar_now(cx);
        let offset_at = self.utc_offset_resolver();
        self.sync_audio_host_env();
        let (_, preview_rev) = self.preview_revisions();
        let direction = window.layout_direction();
        // Prepare the spatial scene once before building floating selection chrome so
        // `painted_items` reflects same-frame font-size, stroke-width, and lock updates.
        self.edgeless
            .set_surface_cards_readonly(self.is_edgeless_write_readonly());
        let prepared = {
            let doc_dir = self
                .custom_doc_directory
                .as_deref()
                .unwrap_or(&self.default_doc_directory);
            let prep_input = edgeless::EdgelessRenderInput {
                snapshot: &render_snapshot,
                doc_rev: self.doc_rev,
                env_rev: self.env_rev,
                preview_rev,
                preedit_nonce,
                theme: self.theme,
                palette,
                page_titles: &self.page_titles,
                images: &self.images,
                pdf_previews: Some(&self.pdf_previews),
                audio_paints: None,
                doc_directory: Some(doc_dir),
                viewport_width,
                viewport_height,
                direction,
                locale: self.locale,
                form_factor: self.form_factor,
                utc_offset_minutes,
                utc_offset_at: Some(&offset_at),
                editing_selection: None,
                local_collapsed: Some(&self.flow.local_collapsed),
                default_code_line_numbers: self.default_code_line_numbers,
            };
            let prepared =
                edgeless::prepare_edgeless_scene(&mut self.edgeless, &prep_input, window);
            if self.edgeless.capture_keep_ids.is_some() {
                return edgeless::render_edgeless_capture(
                    &mut self.edgeless,
                    prepared,
                    &prep_input,
                    window,
                );
            }
            prepared
        };
        self.apply_pending_edgeless_focus(vp_size, window, cx);
        self.sync_edgeless_audio(&render_snapshot, viewport_width, viewport_height, cx);
        if !presenting {
            self.reveal_edgeless_spatial_caret(window);
            self.prepare_edgeless_find(vp_size, cx);
        }
        let (canvas_controls, mut toolbar) = if presenting {
            self.presentation_controls(vp_size, palette, cx)
        } else {
            self.step_edgeless_controls_and_toolbar(
                vp_origin,
                vp_size,
                viewport_width,
                palette,
                window,
                cx,
            )
        };
        if self.active_note_touch_table_bar(viewport_width) {
            toolbar = None;
        }
        let note_headers =
            self.render_edgeless_note_headers(palette, viewport_width, viewport_height, cx);
        let caption_elements =
            self.edgeless_caption_elements(window, palette, self.caret_blink_alpha(now_ms));
        let doc_dir = self
            .custom_doc_directory
            .as_deref()
            .unwrap_or(&self.default_doc_directory);
        let input = edgeless::EdgelessRenderInput {
            snapshot: &render_snapshot,
            doc_rev: self.doc_rev,
            env_rev: self.env_rev,
            preview_rev,
            preedit_nonce,
            theme: self.theme,
            palette,
            page_titles: &self.page_titles,
            images: &self.images,
            pdf_previews: Some(&self.pdf_previews),
            audio_paints: self.audio.edgeless_paints(),
            doc_directory: Some(doc_dir),
            viewport_width,
            viewport_height,
            direction,
            locale: self.locale,
            form_factor: self.form_factor,
            utc_offset_minutes,
            utc_offset_at: Some(&offset_at),
            editing_selection,
            local_collapsed: Some(&self.flow.local_collapsed),
            default_code_line_numbers: self.default_code_line_numbers,
        };
        self.edgeless.authoring.last_frame_now_ms = self.now_ms(cx);
        let layer = edgeless::build_edgeless_layer_prepared(
            &mut self.edgeless,
            prepared,
            &input,
            window,
            note_headers,
            toolbar.is_none(),
            caption_elements,
        );
        let needs_text_input = !presenting
            && !self.has_non_text_modal_open()
            && (self.edgeless.authoring.inline_edit.is_some()
                || self.overlays.active_text_field().is_some()
                || !self.edgeless_readonly);
        let input_overlay = needs_text_input.then(|| {
            let focus = self.editor_focus.clone();
            let entity = cx.entity();
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    window.handle_input(&focus, ui::ElementInputHandler::new(bounds, entity), cx)
                },
            )
            .absolute()
            .size_full()
        });
        let active_note_controls =
            self.render_active_note_controls(palette, viewport_width, viewport_height, window, cx);
        let table_toolbar =
            self.active_note_touch_table_toolbar(viewport_width, viewport_height, palette, cx);
        let calc_hover = self.database_calc_hover_labels(palette, window);
        div()
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .when_some(
                self.edgeless
                    .authoring
                    .hover_cursor
                    .or_else(|| self.database_hover_cursor()),
                |el, c| el.cursor(c),
            )
            .track_focus(&self.editor_focus)
            .on_key_down(cx.listener(Self::editor_key_down))
            .on_key_up(cx.listener(|this, event: &ui::KeyUpEvent, _, _| {
                if event.keystroke.key == "space" {
                    this.edgeless.authoring.space_pan = false;
                }
            }))
            .on_scroll(cx.listener(Self::on_edgeless_scroll))
            .on_pinch(cx.listener(Self::on_edgeless_pinch))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::on_edgeless_canvas_press),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event, window, cx| {
                    this.on_edgeless_right_down(event, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(Self::on_edgeless_pan_start),
            )
            .child(layer)
            .children(input_overlay)
            .children(calc_hover)
            .children(active_note_controls)
            .children(
                (!presenting)
                    .then(|| self.edgeless_find_highlights(palette, vp_size))
                    .into_iter()
                    .flatten(),
            )
            .child(self.content_marker(cx))
            .child(canvas_controls)
            .children(table_toolbar.or(toolbar))
            .children(
                (!presenting)
                    .then(|| self.render_page_find(viewport_width, palette, window, cx))
                    .flatten(),
            )
            .into_any_element()
    }
}

impl ui::Render for PlaygroundView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_scale_factor = window.scale_factor();
        self.images.drain_pending_dropped(window);
        self.overlays.set_keyboard_toolbar_marks_disabled(
            self.table_cell.is_some() && self.editor.selection.is_none(),
        );
        self.sync_keyboard_toolbar_state();
        window.set_touch_gestures_enabled(true);
        self.ensure_region_window_blur_observer(window, cx);
        self.handle_touch_gestures(window, cx);
        self.step_table_axis_fling(self.now_ms(cx), window);
        self.release_ended_selection_caches();
        self.sync_ime_insets(window, cx);

        let palette = self.theme.palette();
        if self.hide_chrome
            && !self.embedded_probe_initialized
            && self.embedded_probe.get().is_some()
        {
            self.embedded_probe_initialized = true;
            self.edgeless.camera_initialized = false;
        }
        let (_, canvas_size) = self.canvas_rect(window);
        let viewport_width = f32::from(canvas_size.width);
        let viewport_height = f32::from(canvas_size.height);
        let new_window_size = (viewport_width, viewport_height + self.topbar_height());
        let window_resized = self.window_size != new_window_size;
        #[cfg(target_family = "wasm")]
        if window_resized && self.form_factor == crate::FormFactor::Desktop {
            if let Some(web_win) = web_sys::window() {
                self.pointer_kind =
                    if crate::view_room::web_is_touch_modality(&web_win, viewport_width) {
                        crate::PointerKind::Touch
                    } else {
                        crate::PointerKind::Mouse
                    };
            }
        }
        self.window_size = new_window_size;
        if self
            .overlays
            .dismiss_context_menu_if_viewport_changed(new_window_size)
        {
            self.context_menu_target = None;
            if self.context_menu_focus.contains_focused(window, cx) {
                self.editor_focus.focus(window, cx);
            }
        }
        if window_resized && self.pdf_viewer.is_open() {
            self.refresh_pdf_viewer_pages();
        }

        let presences = self.remote_presences(&palette);
        #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
        let topbar = (!self.hide_chrome)
            .then(|| self.render_topbar(&palette, viewport_width, &presences, window, cx));

        self.sync_embeds_shielded();

        if window.focused(cx).is_none() {
            self.editor_focus.focus(window, cx);
        }
        self.sync_caret_focus(window, cx);
        let content = match self.mode {
            PlaygroundMode::Page => {
                self.overlays.set_active_note_code_toolbars(Vec::new());
                self.render_page(
                    &palette,
                    viewport_width,
                    viewport_height,
                    &presences,
                    window,
                    cx,
                )
            }
            PlaygroundMode::Edgeless => {
                self.render_edgeless(&palette, viewport_width, viewport_height, window, cx)
            }
        };
        self.start_queued_image_decodes(cx);
        #[cfg(target_arch = "wasm32")]
        self.reconcile_wasm_html_embeds(viewport_width, viewport_height);
        let mut popovers = Vec::new();
        if self.edgeless.capture_keep_ids.is_none() {
            if let Some((_, layout, _)) = self.active_overlay_target() {
                popovers.extend(self.database_snapshot_elements(window));
                popovers.extend(self.database_dnd_overlay_elements(window, cx));
                popovers.extend(self.database_popover_elements(&layout, window, cx));
            }
            if self.mode == PlaygroundMode::Edgeless {
                self.sync_hover_link_popup(self.now_ms(cx));
            }
            popovers.extend(self.overlay_popovers(&palette, window, cx));
            popovers.extend(self.render_touch_selection_menu(&palette, window, cx));
            popovers.extend(self.render_database_record_sheet(&palette, window, cx));
            popovers.extend(self.render_doc_panel(
                &palette,
                viewport_width,
                viewport_height,
                window.layout_direction(),
                cx,
            ));
            popovers.extend(self.render_pdf_viewer(&palette, window, cx));
            popovers.extend(self.modal_surface_layer(cx));
        } else {
            self.overlays.clear_trigger_bounds();
        }
        if self.images.has_droppable_pending() {
            window.request_animation_frame();
        }

        let mut root = div()
            .relative()
            .size_full()
            .font_family(FONT_SANS)
            .flex()
            .flex_col()
            .bg(palette.background)
            .text_color(palette.text_primary)
            .on_mouse_move(cx.listener(Self::root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::root_mouse_up))
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, e, w, cx| {
                    if this.mode == PlaygroundMode::Edgeless {
                        this.on_edgeless_right_up(e, w, cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, e, w, cx| {
                    if this.mode == PlaygroundMode::Edgeless {
                        this.on_edgeless_pan_end(e, w, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &ui::KeyDownEvent, window, cx| {
                if this.context_menu_focus.contains_focused(window, cx)
                    && this.overlays.context_menu().is_some()
                    && this.overlay_key_down(event, window, cx)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }));
        #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
        if let Some(topbar) = topbar {
            root = root
                .snapshot(ui::snap_id!("root.canvas"), None)
                .child(topbar);
        } else {
            root = root.child(self.embedded_origin_probe());
        }
        #[cfg(all(target_arch = "wasm32", not(feature = "standalone-web")))]
        {
            root = root.child(self.embedded_origin_probe());
        }
        root.child(content).children(popovers)
    }
}

#[cfg(test)]
mod tests {
    use super::uses_mobile_keyboard_slot;

    #[test]
    fn keyboard_slot_follows_touch_host_or_narrow_standalone_view() {
        for (touch, embedded, width, expected) in [
            (false, true, 590.0, false),
            (false, true, 390.0, false),
            (false, false, 590.0, true),
            (false, false, 600.0, false),
            (true, true, 1024.0, true),
            (true, false, 768.0, true),
        ] {
            assert_eq!(
                uses_mobile_keyboard_slot(touch, embedded, width),
                expected,
                "{touch:?}, {embedded:?}, {width}"
            );
        }
    }
}

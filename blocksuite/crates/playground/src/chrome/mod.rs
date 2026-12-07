mod active_note;
mod active_note_controls;
mod note_header;
mod topbar;

pub(crate) use active_note::ActiveNoteFlowCache;

use ui::{AnyElement, FontWeight, MouseButton, Window, canvas, div, point, prelude::*, px, size};

use crate::{
    block_flow::{FlowKind, PAGE_SURFACE_ID, PageViewport, RemotePresence, page_elements},
    database::{DatabaseAuthoringHitKind, DatabaseViewAction},
    room_client::RoomStatus,
    theme::{FONT_SANS, Palette, TYPOGRAPHY},
};

use super::*;

/// Cached per-frame software-keyboard and bottom safe-area insets (logical px).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ImeInsetsState {
    pub(crate) last_keyboard: f32,
    pub(crate) last_bottom: f32,
    pub(crate) host_override: f32,
}

fn uses_mobile_keyboard_slot(touch_host: bool, embedded: bool, viewport_width: f32) -> bool {
    touch_host || (!embedded && viewport_width < 600.0)
}

impl PlaygroundView {
    /// Applies an explicit host-reported software keyboard height (logical px) in
    /// addition to `window.insets().ime.bottom`.
    pub fn set_host_ime_bottom(&mut self, height_px: f32) {
        self.ime_insets.host_override = height_px.max(0.0);
    }

    pub(crate) fn effective_ime_bottom(&self, window: &Window) -> f32 {
        f32::from(window.insets().ime.bottom)
            .max(self.ime_insets.host_override)
            .max(0.0)
    }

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
            doc_directory: Some(self.doc_directory()),
            viewport_width: 0.0,
            viewport_height: 0.0,
            direction: window.layout_direction(),
            form_factor: self.form_factor,
            utc_offset_minutes: self.local_calendar_clock().1,
            utc_offset_at: Some(&offset_at),
            editing_selection: None,
            local_collapsed: None,
        };
        edgeless::prepare_edgeless_scene(state, &input, window)
    }

    fn render_page(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        presences: &[RemotePresence],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if window.focused(cx).is_none() {
            self.editor_focus.focus(window, cx);
        }
        let geometry = self.current_page_geometry(viewport_width);
        let surface = div()
            .id("page-viewport")
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .when_some(self.database_hover_cursor(), |el, c| el.cursor(c))
            .track_focus(&self.editor_focus)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::page_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::page_right_mouse_down))
            .on_key_down(cx.listener(Self::editor_key_down))
            .on_scroll(cx.listener(|this, event, window, cx| {
                let now_ms = this.now_ms(cx);
                this.overlays.close_context_menu(now_ms);
                this.on_scroll(event, window, cx);
                this.refresh_database_hover(window, cx);
            }))
            .snapshot(PAGE_SURFACE_ID, Some("root.canvas"));

        self.flow.database_state.mobile_readonly = self.database_readonly;
        self.flow.database_state.clock_ms = self.local_calendar_now(cx).0;
        let Some(layout) = self.ensure_layout(geometry.column_width, window) else {
            self.max_scroll = 0.0;
            self.scroll_y = 0.0;
            return surface
                .child(self.render_status(palette, &geometry))
                .into_any_element();
        };
        let was_toolbar_visible = self.overlays.keyboard_toolbar_visible();
        let live_kb_inset = self.effective_ime_bottom(window);
        let is_mobile_slot =
            uses_mobile_keyboard_slot(self.is_touch_host(), self.hide_chrome, viewport_width);
        let table_bar_owns_slot = is_mobile_slot
            && self.database_record_sheet.is_none()
            && self.table_cell.is_some()
            && !self.table_is_readonly();
        let block_bar_owns_slot = is_mobile_slot
            && self.database_record_sheet.is_none()
            && self.editor.selection.is_none()
            && (self.selected_image_block_id(&layout).is_some()
                || self.selected_bookmark_block_id(&layout).is_some()
                || self.selected_embed_block_id(&layout).is_some()
                || self.selected_callout_block_id(&layout).is_some());
        let next_kb_visible = !self.database_record_sheet.is_some()
            && !table_bar_owns_slot
            && !block_bar_owns_slot
            && !self.page_readonly
            && (is_mobile_slot || live_kb_inset > 0.0)
            && self.editor.selection.is_some()
            && !self.keyboard_toolbar_dismissed;
        self.overlays.set_keyboard_toolbar_visible(next_kb_visible);
        if !was_toolbar_visible && self.overlays.keyboard_toolbar_visible() {
            self.editor.reveal = true;
        }
        let bottom_inset = self.ime_insets.last_bottom;
        let avail_win_h = (self.window_size.1 - bottom_inset).max(self.topbar_height());
        let is_touch_or_mobile = self.is_touch_host()
            || matches!(self.form_factor, FormFactor::Phone | FormFactor::Tablet);
        let has_focused_code = self.focused_code_block_id(&layout).is_some();
        let code_toolbar_reserved = self
            .overlays
            .touch_code_toolbar_reserved_height(is_touch_or_mobile, has_focused_code);
        let toolbar_reserved = if table_bar_owns_slot {
            overlays::KEYBOARD_TOOLBAR_HEIGHT
        } else {
            self.overlays.keyboard_toolbar_reserved_height(avail_win_h) + code_toolbar_reserved
        };
        let bottom_occlusion = bottom_inset + toolbar_reserved;
        let effective_viewport_height = (viewport_height - bottom_occlusion).max(40.0);
        self.max_scroll = (layout.height + bottom_occlusion - viewport_height)
            .max(0.0)
            .ceil();
        let now_ms = self.now_ms(cx);
        self.step_page_flings(now_ms, window);
        if let Some((id, screen_y)) = self.reading_anchor.take()
            && let Some(block) = layout.block(&id)
        {
            self.scroll_y = (block.y - screen_y).round();
        }
        let reveal_margin = if bottom_occlusion > 0.0 { 10.0 } else { 0.0 };
        self.reveal_caret(effective_viewport_height, reveal_margin);
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);
        self.tick_edge_auto_scroll(&layout, now_ms, window);
        if self.page_find.is_some() {
            self.prepare_page_find(&layout, window, cx);
            self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);
        }
        self.settle_outline_pin();
        if self.database_readonly && !self.database_readonly_toast_shown {
            let vis_top = self.scroll_y;
            let vis_bot = self.scroll_y + effective_viewport_height;
            if layout.blocks.iter().any(|b| {
                b.body.kind == crate::block_flow::FlowKind::Database
                    && b.y + b.body.height > vis_top
                    && b.y < vis_bot
            }) {
                self.show_database_readonly_toast_once(cx);
            }
        }
        let paint_scroll_y =
            blocksuite_editor::scroll::snap_device_pixel(self.scroll_y, window.scale_factor());
        let viewport = PageViewport {
            column_x: geometry.column_x,
            height: viewport_height,
            scroll_y: paint_scroll_y,
        };
        let caret_alpha = self.caret_blink_alpha(self.now_ms(cx));
        let mut local = if self.page_find_has_focus(window, cx) {
            Vec::new()
        } else {
            self.local_selection_elements(&layout, viewport, palette, caret_alpha)
        };
        local.extend(self.database_inline_selection_elements(
            &layout,
            viewport,
            palette,
            caret_alpha,
            window,
        ));
        let focus = self.editor_focus.clone();
        let entity = cx.entity();
        let marks = layout.presence_marks(presences, palette, window);
        let (paint, controls) = self.overlay_page_layer(&layout, palette, window, cx);
        let table_toolbar =
            self.render_table_toolbar(&layout, viewport, viewport_width, palette, cx);
        let scrollbar = overlays::ScrollbarMetrics::compute(
            viewport_width,
            viewport_height,
            self.scroll_y,
            self.max_scroll,
            window.layout_direction(),
            self.form_factor.is_touch_form_factor() || self.edgeless_readonly,
        )
        .map(|metrics| {
            overlays::build_page_scrollbar(
                metrics,
                self.scrollbar_drag.is_some(),
                palette,
                Self::on_scrollbar_mouse_down,
                cx,
            )
        });
        let modal_blocks_input = self.has_non_text_modal_open();
        let calc_hover = self.database_calc_hover_labels(palette, window);
        let find_bar = self.render_page_find(viewport_width, palette, window, cx);
        surface
            .children(page_elements(&layout, marks, viewport, &paint))
            .children(self.page_find_highlights(&layout, viewport, &paint, palette))
            .children(local)
            .when(!modal_blocks_input, |el| {
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            window.handle_input(
                                &focus,
                                ui::ElementInputHandler::new(bounds, entity),
                                cx,
                            )
                        },
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .children(controls)
            .children(calc_hover)
            .children(table_toolbar)
            .children(scrollbar)
            .children(find_bar)
            .into_any_element()
    }

    /// The cached table body paints configured stats. Empty footers use the same hit
    /// rectangles as the menu, so mouse hover does not invalidate the block layout.
    fn database_calc_hover_labels(&self, palette: &Palette, window: &Window) -> Vec<AnyElement> {
        if self.is_database_write_readonly()
            || self.is_touch_host()
            || self.database_hover_suppressed_by_modal_or_menu()
            || self.database_drag.is_some()
        {
            return Vec::new();
        }
        let Some((snapshot, layout, _)) = self.active_overlay_target() else {
            return Vec::new();
        };
        let (origin, size) = self.canvas_rect(window);
        let (ox, oy) = (f32::from(origin.x), f32::from(origin.y));
        let mut labels = Vec::new();
        for block in layout
            .blocks
            .iter()
            .filter(|b| b.body.kind == FlowKind::Database)
        {
            let Some(BlockContent::Database(data)) =
                snapshot.block(&block.block_id).map(|n| &n.content)
            else {
                continue;
            };
            let state = self.flow.database_state.state_for(&block.block_id);
            let view = state
                .active_view_id
                .as_deref()
                .and_then(|id| data.views.iter().find(|v| v.id == id))
                .or_else(|| data.views.first());
            for hit in self.flow.database_authoring_hits(&block.block_id) {
                let DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcMenu {
                    column_id,
                    group_key,
                }) = &hit.kind
                else {
                    continue;
                };
                if view.is_some_and(|view| {
                    view.columns.iter().any(|column| {
                        column.id == *column_id
                            && column
                                .stat_calc_type
                                .as_deref()
                                .is_some_and(|calc| calc != "none")
                    })
                }) || state.authoring.calc_menu.is_some()
                {
                    continue;
                }
                let Some(rect) = self.database_clipped_local_rect_to_screen(
                    &block.block_id,
                    hit.rect,
                    hit.scrolls_x,
                    window,
                ) else {
                    continue;
                };
                let rect = rect.translated(-ox, -oy);
                if !active_note::intersects_viewport(&rect, size.width.into(), size.height.into()) {
                    continue;
                }
                labels.push(
                    active_note::place_rect(rect)
                        .id(ui::SharedString::from(format!(
                            "calc-footer:{}:{column_id}:{group_key}",
                            block.block_id
                        )))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .px(px(8.0))
                        .font_family(FONT_SANS)
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .text_color(palette.placeholder)
                        .opacity(0.0)
                        .hover(|style| style.opacity(1.0))
                        .child(div().flex_1())
                        .child(div().min_w(px(0.0)).truncate().child("Calculate"))
                        .into_any_element(),
                );
            }
        }
        labels
    }

    /// Shown while a live room has not delivered a page yet.
    fn render_status(
        &self,
        palette: &Palette,
        geometry: &block_flow::PageGeometry,
    ) -> impl IntoElement + use<> {
        let (headline, detail) = match &self.room {
            Some(room) => {
                let headline = match room.protocol.status() {
                    RoomStatus::Connecting => format!("Connecting to room {}", room.config.room),
                    RoomStatus::Syncing { .. } => format!("Syncing room {}", room.config.room),
                    RoomStatus::Live => format!("Room {} has no page yet", room.config.room),
                    RoomStatus::Offline(_) => format!("Room {} is offline", room.config.room),
                };
                let detail = match (room.protocol.status(), &room.error) {
                    (_, Some(error)) => error.clone(),
                    (RoomStatus::Offline(reason), None) => reason,
                    (RoomStatus::Live, None) => {
                        "The page appears here as soon as a peer creates it.".to_string()
                    }
                    _ => room.config.ws_url.clone(),
                };
                (headline, detail)
            }
            None => (
                "This document has no page yet".to_string(),
                "Add an affine:page root block to see it here.".to_string(),
            ),
        };
        div()
            .absolute()
            .left(px(geometry.column_x))
            .top(px(block_flow::TITLE_PADDING_Y))
            .w(px(geometry.column_width))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .snapshot("page.status", Some(PAGE_SURFACE_ID))
            .snapshot_text(headline.clone())
            .child(
                div()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(headline),
            )
            .child(
                div()
                    .text_size(px(14.0))
                    .text_color(palette.text_secondary)
                    .child(detail),
            )
    }

    fn render_edgeless(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if window.focused(cx).is_none() {
            self.editor_focus.focus(window, cx);
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return div()
                .flex_1()
                .w_full()
                .min_h_0()
                .bg(palette.background_secondary)
                .snapshot(edgeless::EDGELESS_VIEWPORT_ID, Some("root.canvas"))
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
            .preedit_snapshot()
            .map(Rc::new)
            .unwrap_or_else(|| Rc::clone(&snapshot));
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
        let (_, preview_rev) = self.preview_revisions();
        let direction = window.layout_direction();
        // Prepare the spatial scene once before building floating selection chrome so
        // `painted_items` reflects same-frame font-size, stroke-width, and lock updates.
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
                doc_directory: Some(doc_dir),
                viewport_width,
                viewport_height,
                direction,
                form_factor: self.form_factor,
                utc_offset_minutes,
                utc_offset_at: Some(&offset_at),
                editing_selection: None,
                local_collapsed: Some(&self.flow.local_collapsed),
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
        if !presenting {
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
            doc_directory: Some(doc_dir),
            viewport_width,
            viewport_height,
            direction,
            form_factor: self.form_factor,
            utc_offset_minutes,
            utc_offset_at: Some(&offset_at),
            editing_selection,
            local_collapsed: Some(&self.flow.local_collapsed),
        };
        self.edgeless.authoring.last_frame_now_ms = self.now_ms(cx);
        let layer = edgeless::build_edgeless_layer_prepared(
            &mut self.edgeless,
            prepared,
            &input,
            window,
            note_headers,
            toolbar.is_none(),
            caption_elements
                .into_iter()
                .chain([canvas_controls])
                .chain(toolbar),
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
        let calc_hover = self.database_calc_hover_labels(palette, window);
        div()
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .when_some(self.edgeless.authoring.hover_cursor, |el, c| el.cursor(c))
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
                    if this.edgeless.authoring.tool != edgeless::EdgelessTool::Present {
                        this.edgeless_right_mouse_down(event, window, cx);
                    }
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
        self.handle_touch_gestures(window, cx);
        self.release_ended_selection_caches();
        let kb_inset = self.effective_ime_bottom(window);
        let eff_bottom = f32::from(window.insets().effective().bottom)
            .max(kb_inset)
            .max(0.0);
        if self.ime_insets.last_keyboard > 0.0 && kb_inset == 0.0 {
            self.keyboard_toolbar_dismissed = true;
            self.overlays.set_keyboard_toolbar_visible(false);
        } else if kb_inset > 0.0 && self.ime_insets.last_keyboard == 0.0 {
            self.keyboard_toolbar_dismissed = false;
            self.editor.reveal = true;
        } else if kb_inset > self.ime_insets.last_keyboard
            || eff_bottom > self.ime_insets.last_bottom
        {
            self.editor.reveal = true;
        }
        self.ime_insets.last_keyboard = kb_inset;
        self.ime_insets.last_bottom = eff_bottom;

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
        if window_resized && self.pdf_viewer.is_open() {
            self.refresh_pdf_viewer_pages();
        }

        let presences = self.remote_presences(&palette);
        let topbar = (!self.hide_chrome)
            .then(|| self.render_topbar(&palette, viewport_width, &presences, window, cx));

        self.sync_embeds_shielded();

        let content = match self.mode {
            PlaygroundMode::Page => self.render_page(
                &palette,
                viewport_width,
                viewport_height,
                &presences,
                window,
                cx,
            ),
            PlaygroundMode::Edgeless => {
                self.render_edgeless(&palette, viewport_width, viewport_height, window, cx)
            }
        };
        #[cfg(target_arch = "wasm32")]
        self.reconcile_wasm_html_embeds(viewport_width, viewport_height);
        let mut popovers = Vec::new();
        if self.edgeless.capture_keep_ids.is_none() {
            if let Some((_, layout, _)) = self.active_overlay_target() {
                popovers.extend(self.database_popover_elements(&layout, window, cx));
                popovers.extend(self.database_dnd_overlay_elements(window, cx));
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
                MouseButton::Middle,
                cx.listener(|this, e, w, cx| {
                    if this.mode == PlaygroundMode::Edgeless {
                        this.on_edgeless_pan_end(e, w, cx);
                    }
                }),
            );
        if let Some(topbar) = topbar {
            root = root.snapshot("root.canvas", None).child(topbar);
        } else {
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

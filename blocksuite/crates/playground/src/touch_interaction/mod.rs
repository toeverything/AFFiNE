//! Touch gesture handling: inertial flings, long-press drag selection & action capsule,
//! expanded 44pt control hit targets, touch link/reference tap, and read-only Edgeless tap/selection.

mod modal;
mod selection;

use blocksuite_playground_doc::schema::ListType;
use ui::{Context, InertialDecay, Pixels, TouchGesture, Window, point, px};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowKind, FlowRect, heading_marker_rect_for_direction},
    edgeless::{NOTE_CARD_PADDING, SpatialItemKind, point_in_rotated_rect, rotate_point_around},
    editor_session::{DocPoint, DocumentSelection, word_range},
    overlays::{CONTROL_HIT_SIZE, OverlayEvent},
};

pub(crate) const FLING_FRICTION: f64 = 3.25;
pub(crate) const FLING_MIN_VELOCITY: f32 = 20.0;
const TOUCH_CONTROL_HIT_SIZE: f32 = 44.0;

/// Which scrollable floating popover currently owns a touch stroke under `ModalOverlay`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ModalTouchTarget {
    #[default]
    None,
    CodeLangPicker,
    SelectPopover,
}

/// Target of an active inertial touch fling inside a scrollable floating popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PopoverFlingTarget {
    CodeLangPicker,
    SelectPopover(String),
}

/// Stroke-level touch ownership latched at finger-down and held until release so closing a
/// modal overlay mid-gesture never leaks trailing motion or fling momentum to the page behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TouchStrokeOwner {
    #[default]
    None,
    Page,
    ImageResize,
    AudioScrub,
    ModalOverlay,
    TableAxisMenu,
}

impl PlaygroundView {
    pub(crate) fn cancel_flings(&mut self) {
        self.page_scroll_fling = None;
        self.code_scroll_fling = None;
        self.popover_scroll_fling = None;
        self.edgeless_pan_fling = None;
        self.pdf_viewer.scroll_fling_x = None;
        self.pdf_viewer.scroll_fling_y = None;
    }

    pub(crate) fn handle_touch_gestures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.active_touch_count() > 0 {
            self.cancel_flings();
        } else {
            self.scroll_axis_latch.reset_touch();
        }
        let now_ms = self.now_ms(cx);
        let sheet_geom = if self.database_record_sheet.is_some() {
            let g = self.record_sheet_geometry(window);
            if g.is_none() {
                self.database_record_sheet = None;
                cx.notify();
            }
            g
        } else {
            None
        };
        let modal_open = self.has_live_modal_touch_overlay(window, cx);
        if self.active_touch_owner == TouchStrokeOwner::ModalOverlay || modal_open {
            self.handle_modal_touch_gestures(sheet_geom, now_ms, window, cx);
            return;
        }
        if self.handle_touch_table_axis_menu(now_ms, window, cx) {
            return;
        }
        for gesture in window.take_touch_gestures() {
            if self.mode == PlaygroundMode::Edgeless {
                let position = match gesture {
                    TouchGesture::Tap { position, .. }
                    | TouchGesture::DoubleTap { position }
                    | TouchGesture::LongPress { position }
                    | TouchGesture::LongPressDrag { position }
                    | TouchGesture::PanUpdate { position, .. } => Some(position),
                    TouchGesture::PinchUpdate { centroid, .. } => Some(centroid),
                    _ => None,
                };
                if let Some(position) = position {
                    self.sample_edgeless_awareness_cursor(position, window, cx);
                }
            }
            match (self.mode, gesture) {
                (_, TouchGesture::PanStart { origin, .. }) => {
                    self.cancel_flings();
                    self.scroll_axis_latch.reset_touch();
                    self.touch_selection_menu_open = false;
                    self.edgeless_readonly_selection_target = None;
                    let (ox, oy) = (f32::from(origin.x), f32::from(origin.y));
                    if self.mode == PlaygroundMode::Page
                        && (self.image_resize_drag.as_ref().is_some_and(|d| d.via_touch)
                            || self.try_start_touch_image_resize(ox, oy, window, cx))
                    {
                        self.active_touch_owner = TouchStrokeOwner::ImageResize;
                    } else if self.try_start_touch_audio_scrub(ox, oy, cx) {
                        self.active_touch_owner = TouchStrokeOwner::AudioScrub;
                    }
                }
                (_, TouchGesture::PanUpdate { position, .. })
                    if self.active_touch_owner == TouchStrokeOwner::AudioScrub
                        || self.audio.is_scrubbing() =>
                {
                    let _ = self.handle_audio_scrub_move(
                        f32::from(position.x),
                        f32::from(position.y),
                        true,
                        cx,
                    );
                }
                (_, TouchGesture::PanEnd { .. })
                    if self.active_touch_owner == TouchStrokeOwner::AudioScrub
                        || self.audio.is_scrubbing() =>
                {
                    let _ = self.handle_audio_scrub_up(cx);
                    self.active_touch_owner = TouchStrokeOwner::None;
                }
                (PlaygroundMode::Page, TouchGesture::PanUpdate { position, .. })
                    if self.active_touch_owner == TouchStrokeOwner::ImageResize =>
                {
                    let _ = self.update_image_resize_drag(f32::from(position.x), true, cx);
                }
                (_, TouchGesture::PinchStart { .. }) => {
                    self.cancel_flings();
                    self.scroll_axis_latch.reset_touch();
                    self.touch_selection_menu_open = false;
                    self.edgeless_readonly_selection_target = None;
                }
                (PlaygroundMode::Page, TouchGesture::Tap { position, count: 1 }) => {
                    self.cancel_flings();
                    self.scroll_axis_latch.reset_touch();
                    self.touch_selection_menu_open = false;
                    self.edgeless_readonly_selection_target = None;
                    let (x, y) = (f32::from(position.x), f32::from(position.y));
                    if self.try_start_touch_audio_scrub(x, y, cx) {
                        let _ = self.handle_audio_scrub_up(cx);
                        continue;
                    }
                    if self.try_touch_expanded_control_hit(x, y, window, cx) {
                        continue;
                    }
                    if self.page_readonly {
                        if let Some(page_id) = self.hit_inline_reference_at(x, y, window) {
                            self.open_linked_doc(&page_id, Some(window), cx);
                        } else if let Some(url) = self.hit_link_url_at(x, y, window) {
                            self.open_editor_url(url, cx);
                            cx.notify();
                        } else if self.point_hits_active_selection(x, y, window) {
                            self.bump_selection_menu_request_seq();
                            if !self.native_selection_ui {
                                self.touch_selection_menu_open = true;
                            }
                            cx.notify();
                        }
                    } else if let Some((target, anchor_utf16)) =
                        self.hit_link_popup_target_at(x, y, window)
                    {
                        let was_dismissed = self.keyboard_toolbar_dismissed;
                        let was_hidden = self.ime_insets.keyboard_hidden_by_toolbar;
                        if let Some(pt) = self.input_point(position, window) {
                            self.change_selection(DocumentSelection::caret(pt), window, cx);
                        }
                        if was_dismissed {
                            self.keyboard_toolbar_dismissed = true;
                        }
                        if was_hidden {
                            self.ime_insets.keyboard_hidden_by_toolbar = true;
                        }
                        self.overlays
                            .open_link_popup(target, anchor_utf16, false, now_ms);
                        let rev = self.page().map_or(0, |p| p.revision());
                        self.last_link_popup_caret = self
                            .editor
                            .selection
                            .as_ref()
                            .map(|s| (s.focus.clone(), rev));
                        cx.notify();
                    } else if self.point_hits_active_selection(x, y, window) {
                        self.bump_selection_menu_request_seq();
                        if !self.native_selection_ui {
                            self.touch_selection_menu_open = true;
                        }
                        cx.notify();
                    }
                }
                (PlaygroundMode::Edgeless, TouchGesture::Tap { position, count }) => {
                    self.cancel_flings();
                    self.scroll_axis_latch.reset_touch();
                    self.touch_selection_menu_open = false;
                    self.edgeless_readonly_selection_target = None;
                    if count == 1
                        && self.try_start_touch_audio_scrub(
                            f32::from(position.x),
                            f32::from(position.y),
                            cx,
                        )
                    {
                        let _ = self.handle_audio_scrub_up(cx);
                    }
                }
                (PlaygroundMode::Page, TouchGesture::LongPress { position }) => {
                    self.cancel_flings();
                    self.touch_selection_menu_open = false;
                    let (x, y) = (f32::from(position.x), f32::from(position.y));
                    if self.try_start_touch_image_resize(x, y, window, cx) {
                        self.active_touch_owner = TouchStrokeOwner::ImageResize;
                        continue;
                    }
                    // Long-pressing a block's gutter drag handle starts the shared TreeDropTarget drag.
                    if !self.page_readonly
                        && let Some(layout) = self.flow_layout()
                    {
                        let (_, canvas_size) = self.canvas_rect(window);
                        let geom = self.current_page_geometry(f32::from(canvas_size.width));
                        let (wx, wy) = self.window_to_page_world(position, geom.column_x);
                        let dir = window.layout_direction();
                        let gutter_block = layout.blocks.iter().find(|b| {
                            b.body.kind != FlowKind::Title
                                && wy >= b.y - 4.0
                                && wy <= b.rect().bottom() + 4.0
                                && match dir {
                                    ui::Direction::Ltr => wx < b.x && wx >= b.x - 48.0,
                                    ui::Direction::Rtl => {
                                        wx > b.rect().right() && wx <= b.rect().right() + 48.0
                                    }
                                }
                        });
                        if let Some(blk) = gutter_block {
                            self.dispatch_overlay(
                                OverlayEvent::DragStart(blk.block_id.clone()),
                                window,
                                cx,
                            );
                            continue;
                        }
                    }
                    self.long_press_word(x, y, window, cx);
                    self.touch_long_press_anchor = self
                        .editor
                        .selection
                        .as_ref()
                        .map(|s| (s.anchor.clone(), s.focus.clone()));
                }
                (PlaygroundMode::Page, TouchGesture::LongPressDrag { position }) => {
                    if self.active_touch_owner == TouchStrokeOwner::ImageResize
                        && self.image_resize_drag.is_some()
                    {
                        let _ = self.update_image_resize_drag(f32::from(position.x), true, cx);
                        continue;
                    }
                    if self.overlays.dragged_block().is_some() {
                        self.dispatch_overlay(
                            OverlayEvent::PointerMoved {
                                x: f32::from(position.x),
                                y: f32::from(position.y),
                                pressed: true,
                            },
                            window,
                            cx,
                        );
                        continue;
                    }
                    if let Some((word_start, word_end)) = self.touch_long_press_anchor.clone()
                        && let Some(hit) = self.input_point(position, window)
                        && let Some(layout) = self.flow_layout()
                    {
                        let idx = |id: &str| layout.blocks.iter().position(|b| b.block_id == id);
                        let (anchor, focus) = match (
                            idx(&hit.block_id),
                            idx(&word_start.block_id),
                            idx(&word_end.block_id),
                        ) {
                            (Some(h), Some(ws), Some(we)) => {
                                let h_pos = (h, hit.offset());
                                if h_pos < (ws, word_start.offset()) {
                                    (word_end, hit)
                                } else if h_pos > (we, word_end.offset()) {
                                    (word_start, hit)
                                } else {
                                    (word_start, word_end)
                                }
                            }
                            _ => (word_start, word_end),
                        };
                        self.change_selection(DocumentSelection { anchor, focus }, window, cx);
                    }
                }
                (PlaygroundMode::Page, TouchGesture::LongPressEnd { .. }) => {
                    if self.active_touch_owner == TouchStrokeOwner::ImageResize
                        && self.image_resize_drag.is_some()
                    {
                        self.finish_image_resize_drag(window, cx);
                        continue;
                    }
                    if self.overlays.dragged_block().is_some() {
                        self.dispatch_overlay(OverlayEvent::PointerUp, window, cx);
                        continue;
                    }
                    self.touch_long_press_anchor = None;
                    let geom = self.document_selection_geometry(window);
                    if geom.action_mask != 0 {
                        self.bump_selection_menu_request_seq();
                    }
                    self.touch_selection_menu_open =
                        geom.has_selection && !geom.is_collapsed && !self.native_selection_ui;
                    cx.notify();
                }
                (PlaygroundMode::Edgeless, TouchGesture::LongPress { position })
                    if self.edgeless_readonly =>
                {
                    self.cancel_flings();
                    self.long_press_edgeless_readonly_word(position, window, cx);
                }
                (
                    PlaygroundMode::Page,
                    TouchGesture::PanEnd {
                        position,
                        velocity,
                        cancelled,
                        ..
                    },
                ) => {
                    self.scroll_axis_latch.reset_touch();
                    if self.active_touch_owner == TouchStrokeOwner::ImageResize {
                        if cancelled {
                            self.cancel_image_resize_drag();
                            cx.notify();
                        } else {
                            let _ = self.update_image_resize_drag(f32::from(position.x), true, cx);
                            self.finish_image_resize_drag(window, cx);
                        }
                        continue;
                    }
                    if cancelled {
                        continue;
                    }
                    let (vx, vy) = (f32::from(velocity.x), f32::from(velocity.y));
                    if vx.abs() > vy.abs()
                        && vx.abs() >= FLING_MIN_VELOCITY
                        && let Some(code_id) = self.hit_scrollable_code_block_at(position, window)
                    {
                        let cur = self.overlays.code_scroll_x(&code_id) as f64;
                        self.code_scroll_fling = Some((
                            code_id,
                            InertialDecay::new(cur, -f64::from(vx), FLING_FRICTION, now_ms),
                        ));
                        window.request_animation_frame();
                    } else if vy.abs() >= FLING_MIN_VELOCITY && self.max_scroll > 0.0 {
                        self.page_scroll_fling = Some(InertialDecay::new(
                            f64::from(self.scroll_y),
                            -f64::from(vy),
                            FLING_FRICTION,
                            now_ms,
                        ));
                        window.request_animation_frame();
                    }
                }
                (
                    PlaygroundMode::Edgeless,
                    TouchGesture::PanEnd {
                        velocity,
                        cancelled,
                        ..
                    },
                ) => {
                    self.scroll_axis_latch.reset_touch();
                    if cancelled {
                        continue;
                    }
                    let (vx, vy) = (f32::from(velocity.x), f32::from(velocity.y));
                    if vx.hypot(vy) >= FLING_MIN_VELOCITY {
                        let z = f64::from(self.edgeless.camera.zoom.max(0.1));
                        self.edgeless_camera_transition = None;
                        self.edgeless_pan_fling = Some((
                            InertialDecay::new(
                                f64::from(self.edgeless.camera.pan_x),
                                -f64::from(vx) / z,
                                FLING_FRICTION,
                                now_ms,
                            ),
                            InertialDecay::new(
                                f64::from(self.edgeless.camera.pan_y),
                                -f64::from(vy) / z,
                                FLING_FRICTION,
                                now_ms,
                            ),
                        ));
                        window.request_animation_frame();
                    }
                }
                (
                    PlaygroundMode::Edgeless,
                    TouchGesture::PinchUpdate {
                        centroid,
                        translation,
                        scale_delta,
                        ..
                    },
                ) => {
                    let (vp_origin, _) = self.canvas_rect(window);
                    self.edgeless_camera_transition = None;
                    self.edgeless_pan_fling = None;
                    self.edgeless
                        .camera
                        .pan_by_screen_delta(f32::from(translation.x), f32::from(translation.y));
                    if (scale_delta - 1.0).abs() > 1e-5 {
                        let target_zoom = self.edgeless.camera.zoom * scale_delta.max(0.05);
                        self.edgeless
                            .camera
                            .zoom_at(target_zoom, centroid, vp_origin);
                    }
                    self.edgeless.camera_initialized = true;
                    self.clear_database_hover_fields();
                    cx.notify();
                }
                _ => {}
            }
        }
        if window.active_touch_count() == 0 {
            if self.active_touch_owner == TouchStrokeOwner::ImageResize
                && self.image_resize_drag.is_some()
            {
                self.cancel_image_resize_drag();
                cx.notify();
            }
            if self.active_touch_owner == TouchStrokeOwner::AudioScrub && self.audio.cancel_scrub()
            {
                cx.notify();
            }
            self.touch_long_press_anchor = None;
            self.scroll_axis_latch.reset_touch();
            self.active_touch_owner = TouchStrokeOwner::None;
            self.modal_touch_target = ModalTouchTarget::None;
        }
    }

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
            if !alive
                || fling.velocity_at(now_ms).abs() <= fling.stop_velocity
                || next <= 0.0
                || next >= max_scroll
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
                    if fling.velocity_at(now_ms).abs() <= fling.stop_velocity
                        || next <= 0.0
                        || next >= max_scroll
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
            if fling.velocity_at(now_ms).abs() <= fling.stop_velocity
                || next <= 0.0
                || next >= self.max_scroll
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
            if !moved || fling.velocity_at(now_ms).abs() <= fling.stop_velocity {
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

    fn hit_scrollable_code_block_at(
        &self,
        pos: ui::Point<Pixels>,
        window: &Window,
    ) -> Option<String> {
        let layout = self.flow_layout()?;
        let (_, canvas_size) = self.canvas_rect(window);
        let geom = self.current_page_geometry(f32::from(canvas_size.width));
        let (wx, wy) = self.window_to_page_world(pos, geom.column_x);
        layout.blocks.iter().find_map(|b| {
            (b.body.code_scroll.is_some() && b.rect().contains(wx, wy)).then(|| b.block_id.clone())
        })
    }

    /// Expanded 44x44px touch hit target halo around checkbox, toggle, and heading collapse
    /// controls (`T2`). Only matches outside the inner 24x24px element box already handled by click.
    pub(crate) fn hit_expanded_control_halo(
        &self,
        x: f32,
        y: f32,
        window: &Window,
    ) -> Option<OverlayEvent> {
        let layout = self.flow_layout()?;
        let (_, canvas_size) = self.canvas_rect(window);
        let geom = self.current_page_geometry(f32::from(canvas_size.width));
        let (wx, wy) = self.window_to_page_world(point(px(x), px(y)), geom.column_x);
        let dir = window.layout_direction();
        let pad_y = (TOUCH_CONTROL_HIT_SIZE - CONTROL_HIT_SIZE) * 0.5;
        let expand_outer = |inner: FlowRect, text_edge: f32| {
            let (hx, hw) = match dir {
                ui::Direction::Ltr => {
                    let right = inner.right().min(text_edge);
                    (right - TOUCH_CONTROL_HIT_SIZE, TOUCH_CONTROL_HIT_SIZE)
                }
                ui::Direction::Rtl => {
                    let left = inner.x.max(text_edge);
                    (left, TOUCH_CONTROL_HIT_SIZE)
                }
            };
            FlowRect::new(hx, inner.y - pad_y, hw, inner.h + 2.0 * pad_y)
        };
        for block in &layout.blocks {
            let rect = block.rect();
            if block.has_gutter_chevron {
                let lh = match block.body.kind {
                    FlowKind::Paragraph(p) => crate::block_flow::paragraph_spec(p).line_height,
                    _ => {
                        crate::block_flow::paragraph_spec(
                            blocksuite_playground_doc::schema::ParagraphType::Text,
                        )
                        .line_height
                    }
                };
                let m = heading_marker_rect_for_direction(lh, rect.w, dir);
                let inner = FlowRect::new(
                    rect.x + m.x + (m.w - CONTROL_HIT_SIZE) * 0.5,
                    rect.y + m.y + (m.h - CONTROL_HIT_SIZE) * 0.5,
                    CONTROL_HIT_SIZE,
                    CONTROL_HIT_SIZE,
                );
                let edge = match dir {
                    ui::Direction::Ltr => rect.x,
                    ui::Direction::Rtl => rect.right(),
                };
                if expand_outer(inner, edge).contains(wx, wy) && !inner.contains(wx, wy) {
                    return Some(OverlayEvent::ToggleCollapsed(block.block_id.clone()));
                }
            }
            if let FlowKind::List(kind @ (ListType::Todo | ListType::Toggle)) = block.body.kind
                && let Some(prefix) = block.body.prefix
            {
                let tx = match dir {
                    ui::Direction::Ltr => rect.x,
                    ui::Direction::Rtl => rect.right() - CONTROL_HIT_SIZE,
                };
                let inner = FlowRect::new(
                    tx,
                    rect.y + prefix.y + (prefix.h - CONTROL_HIT_SIZE) * 0.5,
                    CONTROL_HIT_SIZE,
                    CONTROL_HIT_SIZE,
                );
                let edge = match dir {
                    ui::Direction::Ltr => {
                        rect.x + block.body.text.as_ref().map_or(CONTROL_HIT_SIZE, |t| t.x)
                    }
                    ui::Direction::Rtl => block
                        .body
                        .text
                        .as_ref()
                        .map_or(rect.right() - CONTROL_HIT_SIZE, |t| {
                            rect.x + t.x + t.layout.content_width()
                        }),
                };
                if expand_outer(inner, edge).contains(wx, wy) && !inner.contains(wx, wy) {
                    return Some(if kind == ListType::Todo {
                        OverlayEvent::ToggleChecked(block.block_id.clone())
                    } else {
                        OverlayEvent::ToggleCollapsed(block.block_id.clone())
                    });
                }
            }
        }
        None
    }

    fn try_touch_expanded_control_hit(
        &mut self,
        x: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(ev) = self.hit_expanded_control_halo(x, y, window) {
            self.dispatch_overlay(ev, window, cx);
            true
        } else {
            false
        }
    }

    pub(crate) fn try_open_edgeless_readonly_link_or_ref(
        &mut self,
        wx: f32,
        wy: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        for item in self.edgeless.authoring.painted_items.iter().rev() {
            if !matches!(
                item.kind,
                SpatialItemKind::Note | SpatialItemKind::EdgelessText
            ) || !point_in_rotated_rect(wx, wy, item.rect, item.rotate_deg)
            {
                continue;
            }
            let is_note = item.kind == SpatialItemKind::Note;
            let (cx_w, cy_w) = item.rect.center();
            let (lx, ly) = rotate_point_around(wx, wy, cx_w, cy_w, -item.rotate_deg);
            let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
            let fx = (lx - item.rect.x) / item.scale - pad;
            let fy = (ly - item.rect.y) / item.scale - pad;
            let Some(layout) = self.edgeless.cached_block_layout(&item.id, is_note) else {
                continue;
            };
            if let Some(pid) = Self::hit_inline_reference_in_layout(&layout, fx, fy) {
                self.open_linked_doc(&pid, Some(window), cx);
                return true;
            }
            if let Some(url) = self.hit_link_in_layout(&layout, fx, fy, &snapshot) {
                self.open_editor_url(url, cx);
                cx.notify();
                return true;
            }
        }
        false
    }

    fn long_press_edgeless_readonly_word(
        &mut self,
        pos: ui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (vp_origin, _) = self.canvas_rect(window);
        let wp = self.edgeless.camera.screen_to_world(pos, vp_origin);
        let (wx, wy) = (f32::from(wp.x), f32::from(wp.y));
        for item in self.edgeless.authoring.painted_items.iter().rev() {
            if !matches!(
                item.kind,
                SpatialItemKind::Note | SpatialItemKind::EdgelessText
            ) || !point_in_rotated_rect(wx, wy, item.rect, item.rotate_deg)
            {
                continue;
            }
            let is_note = item.kind == SpatialItemKind::Note;
            let (cx_w, cy_w) = item.rect.center();
            let (lx, ly) = rotate_point_around(wx, wy, cx_w, cy_w, -item.rotate_deg);
            let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
            let fx = (lx - item.rect.x) / item.scale - pad;
            let fy = (ly - item.rect.y) / item.scale - pad;
            if let Some(layout) = self.edgeless.cached_block_layout(&item.id, is_note)
                && let Some(pt) = Self::hit_test_flow_layout(&layout, fx, fy)
            {
                let text = self.block_text(&pt.block_id).unwrap_or("");
                let r = word_range(text, pt.offset());
                self.edgeless_readonly_selection_target = Some((item.id.clone(), is_note));
                self.change_selection(
                    DocumentSelection {
                        anchor: DocPoint::new(&pt.block_id, r.start),
                        focus: DocPoint::new(&pt.block_id, r.end),
                    },
                    window,
                    cx,
                );
                self.bump_selection_menu_request_seq();
                self.touch_selection_menu_open = !self.native_selection_ui;
                cx.notify();
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{
        AppContext, HeadlessPlatform, PlatformInput, TouchEvent, TouchId, TouchPhase, WindowBounds,
        WindowOptions, point, px, size,
    };

    use crate::{
        BlockLink, HOME_PAGE_ID, PlaygroundOptions, PlaygroundView, block_flow::FormFactor,
        room_client::DocState,
    };

    const BLOCK_URL: &str = "https://docs.example.test/workspace/w/d?blockIds=b";
    const PLAIN_URL: &str = "https://affine.pro/";

    fn linked_page() -> DocState {
        let mut state = DocState::new("touch-links", 117).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Links", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let root = BlockSpec::Page {
            title: "Links".into(),
        };
        page.add_block("root", root, None, None, 1).unwrap();
        let note = BlockSpec::Note { xywh: None };
        page.add_block("note", note, Some("root"), None, 2).unwrap();
        for (index, (id, url)) in [("p_block", BLOCK_URL), ("p_plain", PLAIN_URL)]
            .into_iter()
            .enumerate()
        {
            let text = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "open this link".into(),
            };
            page.add_block(id, text, Some("note"), None, 3 + index as u64)
                .unwrap();
            let link =
                y_octo::TextAttributes::from([("link".into(), y_octo::Any::String(url.into()))]);
            page.format_text(id, "prop:text", 0, 14, link, 5 + index as u64)
                .unwrap();
        }
        state
    }

    #[test]
    fn read_only_page_link_taps_go_through_the_block_link_host() {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let options = PlaygroundOptions {
            form_factor: FormFactor::Phone,
            page_readonly: true,
            ..Default::default()
        };
        let win = app.update(|cx| {
            let bounds = ui::Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
            let window_options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            };
            cx.open_window(window_options, |window, cx| {
                window.set_touch_gestures_enabled(true);
                cx.new(|cx| {
                    let mut view = PlaygroundView::with_options(options, cx);
                    view.set_document(linked_page(), cx);
                    view
                })
            })
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        let opened: Rc<RefCell<Vec<BlockLink>>> = Rc::default();
        // Rows: whether a host handler is registered, the tapped block, and what the host gets.
        for (step, (with_host, block_id, url, host_target)) in [
            (false, "p_block", BLOCK_URL, None),
            (true, "p_block", BLOCK_URL, Some("b")),
            (true, "p_plain", PLAIN_URL, None),
        ]
        .into_iter()
        .enumerate()
        {
            let (x, y) = app.update(|cx| {
                win.update(cx, |view, window, _| {
                    if with_host {
                        let opened = opened.clone();
                        view.set_block_link_handler(move |target, _, _| {
                            opened.borrow_mut().push(target);
                        });
                    }
                    let bounds =
                        window.frame_snapshot().elements[&format!("page.block.{block_id}")].bounds;
                    (bounds.x + 12.0, bounds.y + bounds.height * 0.5)
                })
                .unwrap()
            });
            // Space the taps apart so the same spot never reads as a double tap.
            platform.advance_clock(std::time::Duration::from_secs(1));
            let id = step as u64 + 1;
            for phase in [TouchPhase::Started, TouchPhase::Ended] {
                hw.dispatch_input(PlatformInput::Touch(TouchEvent {
                    id: TouchId(id),
                    phase,
                    position: point(px(x), px(y)),
                    predicted_position: None,
                    force: None,
                    timestamp_ms: None,
                }));
            }
            hw.request_frame();
            let last = app.update(|cx| {
                win.update(cx, |view, _, _| view.last_opened_link_url.take())
                    .unwrap()
            });
            assert_eq!(
                last.as_deref(),
                Some(url),
                "{block_id} with host {with_host}"
            );
            let target = opened.borrow_mut().pop();
            assert_eq!(
                target.map(|link| link.block_id),
                host_target.map(str::to_owned),
                "{block_id} with host {with_host}"
            );
        }
    }
}

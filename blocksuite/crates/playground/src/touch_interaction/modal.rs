//! Modal touch-gesture routing for `pdf_viewer`, `image_lightbox`, `database_record_sheet`,
//! and text-input modal overlays so underlying `Page` / `Edgeless` surfaces never scroll or pan
//! behind an open modal.

use ui::{Context, InertialDecay, TouchGesture, Window};

use crate::{
    PlaygroundView,
    overlays::{
        GRABBER_DISMISS_THRESHOLD_PT, InlineTargetEnd, OverlayEvent, PDF_THUMBNAIL_PANEL_WIDTH,
        PDF_VIEWER_DESKTOP_HEADER_H, PDF_VIEWER_PHONE_GRABBER_H, PDF_VIEWER_PHONE_HEADER_H,
        PdfViewerEvent, compute_pdf_thumbnail_layout,
    },
};

use super::{
    FLING_FRICTION, FLING_MIN_VELOCITY, ModalTouchTarget, PopoverFlingTarget, TouchStrokeOwner,
};

impl PlaygroundView {
    pub(crate) fn has_live_modal_touch_overlay(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.database_record_sheet.is_some() {
            if self.record_sheet_geometry(window).is_some() {
                return true;
            }
            self.database_record_sheet = None;
            cx.notify();
        }
        self.pdf_viewer.is_open()
            || self.overlays.image_lightbox().is_some()
            || self.overlays.code_lang_picker().is_some()
            || self.has_open_select_popover()
            || self.overlays.bookmark_prompt().is_some()
            || self.overlays.equation_editor().is_some()
            || self.overlays.link_field().is_some()
    }

    pub(crate) fn latch_modal_touch_target(&mut self, x: f32, y: f32, window: &Window) {
        if self
            .overlays
            .code_lang_picker()
            .and_then(|p| p.rect)
            .is_some_and(|r| r.contains(x, y))
        {
            self.modal_touch_target = ModalTouchTarget::CodeLangPicker;
        } else if self.has_open_select_popover()
            && self
                .flow_layout()
                .and_then(|layout| self.database_popover_overlay(&layout, window))
                .is_some_and(|(_, ov)| ov.bounds.contains(x, y))
        {
            self.modal_touch_target = ModalTouchTarget::SelectPopover;
        } else {
            self.modal_touch_target = ModalTouchTarget::None;
        }
    }

    pub(super) fn handle_modal_touch_gestures(
        &mut self,
        sheet_geom: Option<(f32, f32, f32, f32, f32)>,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_scroll_fling = None;
        self.code_scroll_fling = None;
        self.edgeless_pan_fling = None;
        for gesture in window.take_touch_gestures() {
            if self.pdf_viewer.is_open() {
                self.handle_pdf_viewer_touch_gesture(gesture, now_ms, window, cx);
                continue;
            }
            if self.overlays.image_lightbox().is_some() {
                self.handle_lightbox_touch_gesture(gesture, window, cx);
                continue;
            }
            match gesture {
                TouchGesture::PanStart { origin, .. } => {
                    self.active_touch_owner = TouchStrokeOwner::ModalOverlay;
                    let (x, y) = (f32::from(origin.x), f32::from(origin.y));
                    if let Some((sheet_left, sheet_top, sheet_w, _, _)) = sheet_geom {
                        if let Some(s) = self.database_record_sheet.as_mut() {
                            s.scroll_fling = None;
                            let in_sheet_x = x >= sheet_left && x <= sheet_left + sheet_w;
                            if in_sheet_x && y >= sheet_top && y <= sheet_top + 68.0 {
                                s.grabber_drag_start_y.get_or_insert(y);
                                s.touch_body_drag = false;
                            } else if in_sheet_x && y > sheet_top + 68.0 {
                                s.grabber_drag_start_y = None;
                                s.touch_body_drag = true;
                            } else {
                                s.grabber_drag_start_y = None;
                                s.touch_body_drag = false;
                            }
                        }
                    } else {
                        self.latch_modal_touch_target(x, y, window);
                    }
                }
                TouchGesture::Tap { position, count: 1 } => {
                    let (x, y) = (f32::from(position.x), f32::from(position.y));
                    if let Some((sheet_left, sheet_top, sheet_w, _, _)) = sheet_geom {
                        let outside = y < sheet_top || x < sheet_left || x > sheet_left + sheet_w;
                        if outside {
                            self.close_database_record_sheet(cx);
                        }
                    } else if let Some(rect) = self.overlays.code_lang_picker().and_then(|p| p.rect)
                    {
                        if !rect.contains(x, y) {
                            self.overlays.close_code_lang_picker(now_ms);
                            cx.notify();
                        }
                    } else if self.has_open_select_popover()
                        && self
                            .flow_layout()
                            .and_then(|layout| self.database_popover_overlay(&layout, window))
                            .is_some_and(|(_, ov)| !ov.bounds.contains(x, y))
                    {
                        self.finish_inline_targets(
                            InlineTargetEnd::CommitPreedit,
                            Some(window),
                            Some(cx),
                        );
                    }
                }
                TouchGesture::PanUpdate { position, .. } => {
                    let y = f32::from(position.y);
                    let start_y = self
                        .database_record_sheet
                        .as_ref()
                        .and_then(|s| s.grabber_drag_start_y);
                    if let Some(y0) = start_y
                        && y - y0 >= 56.0
                    {
                        self.close_database_record_sheet(cx);
                    }
                }
                TouchGesture::PanEnd {
                    position,
                    velocity,
                    cancelled,
                    ..
                } => {
                    self.scroll_axis_latch.reset_touch();
                    let target = std::mem::take(&mut self.modal_touch_target);
                    let y = f32::from(position.y);
                    let vy = f32::from(velocity.y);
                    let header_start = self
                        .database_record_sheet
                        .as_mut()
                        .and_then(|s| s.grabber_drag_start_y.take());
                    let was_body = self
                        .database_record_sheet
                        .as_mut()
                        .is_some_and(|s| std::mem::take(&mut s.touch_body_drag));
                    if let Some(y0) = header_start {
                        if !cancelled && y - y0 >= 56.0 {
                            self.close_database_record_sheet(cx);
                        }
                    } else if was_body
                        && !cancelled
                        && vy.abs() >= FLING_MIN_VELOCITY
                        && let Some((_, _, _, _, max_scroll)) = sheet_geom
                        && max_scroll > 0.0
                        && let Some(s) = self.database_record_sheet.as_mut()
                    {
                        s.scroll_fling = Some(InertialDecay::new(
                            f64::from(s.scroll_y),
                            -f64::from(vy),
                            FLING_FRICTION,
                            now_ms,
                        ));
                        window.request_animation_frame();
                    } else if !cancelled && vy.abs() >= FLING_MIN_VELOCITY {
                        match target {
                            ModalTouchTarget::CodeLangPicker => {
                                if let Some(picker) = self.overlays.code_lang_picker()
                                    && picker.max_scroll > 0.0
                                {
                                    self.popover_scroll_fling = Some((
                                        PopoverFlingTarget::CodeLangPicker,
                                        InertialDecay::new(
                                            f64::from(picker.scroll_offset),
                                            -f64::from(vy),
                                            FLING_FRICTION,
                                            now_ms,
                                        ),
                                    ));
                                    window.request_animation_frame();
                                }
                            }
                            ModalTouchTarget::SelectPopover => {
                                if let Some(block_id) = self.active_database_authoring_block()
                                    && let Some(db_data) = self.database_snapshot_data(&block_id)
                                {
                                    let st = self.flow.database_state.state_for(&block_id);
                                    if let Some(ed) =
                                        st.authoring.active_cell.as_ref().filter(|e| {
                                            matches!(e.col_type.as_str(), "select" | "multi-select")
                                        })
                                        && crate::database::select_popover_max_scroll(&db_data, ed)
                                            > 0.0
                                    {
                                        let cur = st.authoring.select_scroll_y;
                                        self.popover_scroll_fling = Some((
                                            PopoverFlingTarget::SelectPopover(block_id),
                                            InertialDecay::new(
                                                f64::from(cur),
                                                -f64::from(vy),
                                                FLING_FRICTION,
                                                now_ms,
                                            ),
                                        ));
                                        window.request_animation_frame();
                                    }
                                }
                            }
                            ModalTouchTarget::None => {}
                        }
                    }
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
            self.touch_long_press_anchor = None;
            self.scroll_axis_latch.reset_touch();
            self.active_touch_owner = TouchStrokeOwner::None;
            self.modal_touch_target = ModalTouchTarget::None;
        }
    }

    fn handle_lightbox_touch_gesture(
        &mut self,
        gesture: TouchGesture,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match gesture {
            TouchGesture::PanStart { origin, .. } => {
                self.active_touch_owner = TouchStrokeOwner::ModalOverlay;
                self.dispatch_overlay(
                    OverlayEvent::ImageLightboxDragStart {
                        x: f32::from(origin.x),
                        y: f32::from(origin.y),
                    },
                    window,
                    cx,
                );
            }
            TouchGesture::PanUpdate { position, .. } => {
                self.dispatch_overlay(
                    OverlayEvent::ImageLightboxDragMove {
                        x: f32::from(position.x),
                        y: f32::from(position.y),
                    },
                    window,
                    cx,
                );
            }
            TouchGesture::PanEnd { .. } => {
                self.scroll_axis_latch.reset_touch();
                self.dispatch_overlay(OverlayEvent::ImageLightboxDragEnd, window, cx);
            }
            TouchGesture::PinchStart { .. } => {
                self.active_touch_owner = TouchStrokeOwner::ModalOverlay;
                self.dispatch_overlay(OverlayEvent::ImageLightboxDragEnd, window, cx);
            }
            TouchGesture::PinchUpdate { scale_delta, .. } => {
                if let Some(zoom) = self.overlays.image_lightbox().map(|lb| lb.zoom) {
                    let step = ((scale_delta.clamp(0.2, 5.0) - 1.0) * zoom).clamp(-0.5, 0.5);
                    if step.abs() > 0.001 {
                        self.dispatch_overlay(OverlayEvent::ImageLightboxZoom(step), window, cx);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_pdf_viewer_touch_gesture(
        &mut self,
        gesture: TouchGesture,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let geom = self.pdf_viewer_geometry();
        let phone_dismiss_h = PDF_VIEWER_PHONE_GRABBER_H + PDF_VIEWER_PHONE_HEADER_H;
        let header_total = if geom.is_phone {
            phone_dismiss_h + geom.subbar_h + 1.0
        } else {
            PDF_VIEWER_DESKTOP_HEADER_H + geom.subbar_h + 2.0
        };
        let body_top = geom.modal_y + header_total;
        match gesture {
            TouchGesture::PanStart { origin, .. } => {
                self.active_touch_owner = TouchStrokeOwner::ModalOverlay;
                self.pdf_viewer.scroll_fling_x = None;
                self.pdf_viewer.scroll_fling_y = None;
                let (x, y) = (f32::from(origin.x), f32::from(origin.y));
                let in_modal_x = x >= geom.modal_x && x <= geom.modal_x + geom.modal_w;
                if geom.is_phone
                    && in_modal_x
                    && y >= geom.modal_y
                    && y <= geom.modal_y + phone_dismiss_h
                {
                    self.pdf_viewer.grabber_drag_start_y = Some(y);
                    self.pdf_viewer.grabber_drag_delta_y = 0.0;
                    self.pdf_viewer.pan_drag_last = None;
                    self.pdf_viewer.thumb_drag_last = None;
                } else if in_modal_x && y >= body_top && y <= geom.modal_y + geom.modal_h {
                    self.pdf_viewer.grabber_drag_start_y = None;
                    let hit_thumbs = self
                        .pdf_viewer
                        .state
                        .as_ref()
                        .filter(|s| s.thumbnails_open && s.page_count > 0)
                        .is_some_and(|s| {
                            let inset = if geom.is_phone { 12.0 } else { 24.0 };
                            let panel_w = if geom.touch_ui {
                                132.0
                            } else {
                                PDF_THUMBNAIL_PANEL_WIDTH
                            };
                            let thumb_layout = compute_pdf_thumbnail_layout(
                                geom.thumb_list_max_h,
                                s.page_count,
                                &self.pdf_viewer.page_sizes,
                                self.pdf_viewer_default_size(),
                            );
                            let strip_h = thumb_layout.total_height.min(geom.thumb_list_max_h);
                            let right = geom.modal_x + geom.modal_w - inset;
                            let left = right - panel_w;
                            let bottom = geom.modal_y + geom.modal_h - inset - geom.indicator_h;
                            let top = bottom - strip_h;
                            x >= left && x <= right && y >= top && y <= bottom
                        });
                    if hit_thumbs {
                        self.pdf_viewer.thumb_drag_last = Some(y);
                        self.pdf_viewer.pan_drag_last = None;
                    } else {
                        self.pdf_viewer.pan_drag_last = Some((x, y));
                        self.pdf_viewer.thumb_drag_last = None;
                    }
                }
            }
            TouchGesture::PanUpdate { position, .. } => {
                let (nx, ny) = (f32::from(position.x), f32::from(position.y));
                if let Some(y0) = self.pdf_viewer.grabber_drag_start_y {
                    self.pdf_viewer.grabber_drag_delta_y = (ny - y0).max(0.0);
                    cx.notify();
                } else if let Some(ly) = self.pdf_viewer.thumb_drag_last {
                    self.pdf_viewer.thumb_drag_last = Some(ny);
                    self.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::ThumbScroll { delta_y: ly - ny }),
                        window,
                        cx,
                    );
                } else if let Some((lx, ly)) = self.pdf_viewer.pan_drag_last {
                    self.pdf_viewer.pan_drag_last = Some((nx, ny));
                    self.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::Scroll {
                            delta_x: lx - nx,
                            delta_y: ly - ny,
                        }),
                        window,
                        cx,
                    );
                }
            }
            TouchGesture::PanEnd {
                position,
                velocity,
                cancelled,
                ..
            } => {
                self.scroll_axis_latch.reset_touch();
                let was_body_pan = self.pdf_viewer.pan_drag_last.take().is_some();
                self.pdf_viewer.thumb_drag_last = None;
                if let Some(y0) = self.pdf_viewer.grabber_drag_start_y.take() {
                    let dy = (f32::from(position.y) - y0).max(0.0);
                    self.pdf_viewer.grabber_drag_delta_y = 0.0;
                    if !cancelled && dy >= GRABBER_DISMISS_THRESHOLD_PT {
                        self.close_pdf_viewer(cx);
                    } else {
                        cx.notify();
                    }
                } else if was_body_pan && !cancelled {
                    let vx = f32::from(velocity.x);
                    let vy = f32::from(velocity.y);
                    if let Some(state) = self.pdf_viewer.state.clone() {
                        let layout = self.pdf_viewer_layout(&geom, &state);
                        let mut started = false;
                        if vx.abs() >= FLING_MIN_VELOCITY && layout.max_scroll_x > 0.0 {
                            self.pdf_viewer.scroll_fling_x = Some(InertialDecay::new(
                                f64::from(state.scroll_x),
                                -f64::from(vx),
                                FLING_FRICTION,
                                now_ms,
                            ));
                            started = true;
                        }
                        if vy.abs() >= FLING_MIN_VELOCITY && layout.max_scroll > 0.0 {
                            self.pdf_viewer.scroll_fling_y = Some(InertialDecay::new(
                                f64::from(state.scroll_y),
                                -f64::from(vy),
                                FLING_FRICTION,
                                now_ms,
                            ));
                            started = true;
                        }
                        if started {
                            window.request_animation_frame();
                        }
                    }
                }
            }
            TouchGesture::PinchStart { .. } => {
                self.active_touch_owner = TouchStrokeOwner::ModalOverlay;
                self.pdf_viewer.pan_drag_last = None;
                self.pdf_viewer.thumb_drag_last = None;
                self.pdf_viewer.scroll_fling_x = None;
                self.pdf_viewer.scroll_fling_y = None;
                self.pdf_viewer.pinch_start_zoom = self.pdf_viewer.state.as_ref().map(|s| s.zoom);
            }
            TouchGesture::PinchUpdate {
                centroid,
                translation,
                total_scale,
                ..
            } => {
                let start_zoom = self
                    .pdf_viewer
                    .pinch_start_zoom
                    .or_else(|| self.pdf_viewer.state.as_ref().map(|s| s.zoom))
                    .unwrap_or(1.0);
                self.pdf_viewer.pinch_start_zoom = Some(start_zoom);
                let tx = f32::from(translation.x);
                let ty = f32::from(translation.y);
                if tx.abs() > 0.01 || ty.abs() > 0.01 {
                    self.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::Scroll {
                            delta_x: -tx,
                            delta_y: -ty,
                        }),
                        window,
                        cx,
                    );
                }
                let target_zoom = start_zoom * total_scale.clamp(0.1, 10.0);
                self.dispatch_overlay(
                    OverlayEvent::PdfViewer(PdfViewerEvent::ZoomToAnchored {
                        zoom: target_zoom,
                        anchor_x: f32::from(centroid.x),
                        anchor_y: f32::from(centroid.y),
                        debounce_raster: true,
                    }),
                    window,
                    cx,
                );
            }
            TouchGesture::PinchEnd { .. } => {
                self.pdf_viewer.pinch_start_zoom = None;
                self.flush_debounced_pdf_viewer_raster(cx);
            }
            TouchGesture::Tap { position, count: 1 } => {
                let (x, y) = (f32::from(position.x), f32::from(position.y));
                let outside = x < geom.modal_x
                    || x > geom.modal_x + geom.modal_w
                    || y < geom.modal_y
                    || y > geom.modal_y + geom.modal_h;
                if outside {
                    self.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::Close),
                        window,
                        cx,
                    );
                }
            }
            _ => {}
        }
    }
}

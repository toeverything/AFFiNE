//! Viewport geometry, inertial scroll flings, focal-anchored continuous zoom with `120 ms`
//! rasterization debounce, and keyboard/page-jump navigation for `CenterPeek` PDF viewer.

use std::time::Duration;

use ui::{Context, KeyDownEvent, Window};

use crate::{
    PlaygroundView,
    overlays::{
        PdfViewerLayout, PdfViewerState, compute_pdf_thumbnail_layout, compute_pdf_viewer_layout,
        current_page_for_scroll, scroll_y_for_page, visible_page_range,
    },
};

use super::{
    PDF_DEFAULT_PAGE_PT, PDF_VIEWER_DESKTOP_HEADER_H, PDF_VIEWER_INDICATOR_HEIGHT,
    PDF_VIEWER_PHONE_GRABBER_H, PDF_VIEWER_PHONE_HEADER_H, PDF_VIEWER_TOUCH_INDICATOR_H,
    PDF_VIEWER_TOUCH_SUBBAR_H, PdfViewerEvent, PdfViewerGeometry,
};

const ZOOM_DEBOUNCE_MS: u64 = 120;

impl PlaygroundView {
    pub(crate) fn pdf_viewer_geometry(&self) -> PdfViewerGeometry {
        let (win_w, win_h) = self.window_size;
        let touch_ui = self.is_touch_host();
        let is_phone = self.form_factor == crate::FormFactor::Phone || (touch_ui && win_w < 600.0);
        let subbar_h = if is_phone {
            PDF_VIEWER_TOUCH_SUBBAR_H
        } else {
            0.0
        };
        let indicator_h = if touch_ui {
            PDF_VIEWER_TOUCH_INDICATOR_H
        } else {
            PDF_VIEWER_INDICATOR_HEIGHT
        };
        let (modal_x, modal_y, modal_w, modal_h, header_total_h) = if is_phone {
            let w = win_w.max(280.0).round();
            let top = 36.0_f32.min((win_h * 0.1).round());
            let h = (win_h - top).max(280.0).round();
            (
                0.0,
                top,
                w,
                h,
                PDF_VIEWER_PHONE_GRABBER_H + PDF_VIEWER_PHONE_HEADER_H + subbar_h + 1.0,
            )
        } else {
            let max_avail_w = (win_w - 32.0).max(280.0);
            let w = (win_w - 80.0).clamp(320.0, 960.0).min(max_avail_w).round();
            let max_avail_h = (win_h - 32.0).max(260.0);
            let h = (win_h - 64.0).clamp(320.0, 860.0).min(max_avail_h).round();
            (
                ((win_w - w) / 2.0).round().max(16.0),
                ((win_h - h) / 2.0).round().max(16.0),
                w,
                h,
                PDF_VIEWER_DESKTOP_HEADER_H + 2.0,
            )
        };
        let body_left = modal_x + if is_phone { 0.0 } else { 1.0 };
        let body_top = modal_y + header_total_h;
        let body_w = (modal_w - if is_phone { 0.0 } else { 2.0 }).max(200.0);
        let body_h = (modal_h - header_total_h).max(160.0);
        let thumb_list_max_h = (body_h - indicator_h - 64.0).max(120.0);
        PdfViewerGeometry {
            is_phone,
            touch_ui,
            modal_x,
            modal_y,
            modal_w,
            modal_h,
            body_left,
            body_top,
            subbar_h,
            indicator_h,
            body_w,
            body_h,
            thumb_list_max_h,
        }
    }

    pub(crate) fn pdf_viewer_default_size(&self) -> (f32, f32) {
        self.pdf_viewer
            .page_sizes
            .get(&0)
            .copied()
            .or_else(|| self.pdf_viewer.page_sizes.values().next().copied())
            .unwrap_or(PDF_DEFAULT_PAGE_PT)
    }

    pub(crate) fn pdf_viewer_layout(
        &self,
        geom: &PdfViewerGeometry,
        state: &PdfViewerState,
    ) -> PdfViewerLayout {
        compute_pdf_viewer_layout(
            geom.body_w,
            geom.body_h,
            state.page_count,
            &self.pdf_viewer.page_sizes,
            self.pdf_viewer_default_size(),
            state.zoom,
        )
    }

    pub(crate) fn step_pdf_viewer_flings(&mut self, now_ms: f64, window: &mut Window) {
        let Some(mut state) = self.pdf_viewer.state.clone() else {
            self.pdf_viewer.scroll_fling_x = None;
            self.pdf_viewer.scroll_fling_y = None;
            return;
        };
        if self.pdf_viewer.scroll_fling_x.is_none() && self.pdf_viewer.scroll_fling_y.is_none() {
            return;
        }
        let geom = self.pdf_viewer_geometry();
        let layout = self.pdf_viewer_layout(&geom, &state);
        let prev_range = visible_page_range(&layout, state.scroll_y, geom.body_h, 1);
        let prev_page = state.current_page;
        let mut keep_animating = false;

        if let Some(fx) = self.pdf_viewer.scroll_fling_x {
            let raw = fx.value_at(now_ms) as f32;
            state.scroll_x = raw.clamp(0.0, layout.max_scroll_x);
            if fx.velocity_at(now_ms).abs() <= fx.stop_velocity
                || raw <= 0.0
                || raw >= layout.max_scroll_x
            {
                self.pdf_viewer.scroll_fling_x = None;
            } else {
                keep_animating = true;
            }
        }
        if let Some(fy) = self.pdf_viewer.scroll_fling_y {
            let raw = fy.value_at(now_ms) as f32;
            state.scroll_y = raw.clamp(0.0, layout.max_scroll);
            if fy.velocity_at(now_ms).abs() <= fy.stop_velocity
                || raw <= 0.0
                || raw >= layout.max_scroll
            {
                self.pdf_viewer.scroll_fling_y = None;
            } else {
                keep_animating = true;
            }
        }
        state.current_page = current_page_for_scroll(&layout, state.scroll_y, geom.body_h);
        let next_range = visible_page_range(&layout, state.scroll_y, geom.body_h, 1);
        let changed_range = next_range != prev_range || state.current_page != prev_page;
        self.pdf_viewer.state = Some(state);
        if changed_range || !keep_animating {
            self.refresh_pdf_viewer_pages();
        }
        if keep_animating {
            window.request_animation_frame();
        }
    }

    pub(crate) fn flush_debounced_pdf_viewer_raster(&mut self, cx: &mut Context<Self>) {
        self.pdf_viewer.zoom_settle_seq = self.pdf_viewer.zoom_settle_seq.wrapping_add(1);
        if self.pdf_viewer.zoom_debounce_pending {
            self.pdf_viewer.zoom_debounce_pending = false;
            self.refresh_pdf_viewer_pages();
            cx.notify();
        }
    }

    pub(super) fn schedule_debounced_pdf_viewer_raster(&mut self, cx: &mut Context<Self>) {
        self.pdf_viewer.zoom_settle_seq = self.pdf_viewer.zoom_settle_seq.wrapping_add(1);
        self.pdf_viewer.zoom_debounce_pending = true;
        let seq = self.pdf_viewer.zoom_settle_seq;
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(ZOOM_DEBOUNCE_MS));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |view, cx| {
                if view.pdf_viewer.zoom_settle_seq == seq && view.pdf_viewer.zoom_debounce_pending {
                    view.pdf_viewer.zoom_debounce_pending = false;
                    view.refresh_pdf_viewer_pages();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn pdf_viewer_key_down(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.pdf_viewer.state.clone() else {
            return false;
        };
        let geom = self.pdf_viewer_geometry();
        let layout = self.pdf_viewer_layout(&geom, &state);
        match e.keystroke.key.as_str() {
            "escape" if self.pdf_viewer.more_open => {
                self.pdf_viewer.more_open = false;
                cx.notify();
            }
            "escape" => self.close_pdf_viewer(cx),
            "down" | "pagedown" => {
                let next = (state.current_page + 1).min(state.page_count.saturating_sub(1));
                self.jump_pdf_viewer_to_page(next, cx);
            }
            "up" | "pageup" => {
                let prev = state.current_page.saturating_sub(1);
                self.jump_pdf_viewer_to_page(prev, cx);
            }
            "right" => {
                if layout.max_scroll_x > 0.0 {
                    self.scroll_pdf_viewer(80.0, 0.0, cx);
                } else {
                    let next = (state.current_page + 1).min(state.page_count.saturating_sub(1));
                    self.jump_pdf_viewer_to_page(next, cx);
                }
            }
            "left" => {
                if layout.max_scroll_x > 0.0 {
                    self.scroll_pdf_viewer(-80.0, 0.0, cx);
                } else {
                    let prev = state.current_page.saturating_sub(1);
                    self.jump_pdf_viewer_to_page(prev, cx);
                }
            }
            "+" | "=" => self.set_pdf_viewer_zoom(state.zoom + 0.25, cx),
            "-" => self.set_pdf_viewer_zoom(state.zoom - 0.25, cx),
            "0" => self.set_pdf_viewer_zoom(1.0, cx),
            _ => {}
        }
        true
    }

    pub(super) fn scroll_pdf_viewer(&mut self, delta_x: f32, delta_y: f32, cx: &mut Context<Self>) {
        let geom = self.pdf_viewer_geometry();
        let Some(mut state) = self.pdf_viewer.state.clone() else {
            return;
        };
        let layout = self.pdf_viewer_layout(&geom, &state);
        let next_x = (state.scroll_x + delta_x).clamp(0.0, layout.max_scroll_x);
        let next_y = (state.scroll_y + delta_y).clamp(0.0, layout.max_scroll);
        if (next_x - state.scroll_x).abs() < 0.01 && (next_y - state.scroll_y).abs() < 0.01 {
            return;
        }
        let prev_range = visible_page_range(&layout, state.scroll_y, geom.body_h, 1);
        let prev_page = state.current_page;
        state.scroll_x = next_x;
        state.scroll_y = next_y;
        state.current_page = current_page_for_scroll(&layout, state.scroll_y, geom.body_h);
        let next_range = visible_page_range(&layout, state.scroll_y, geom.body_h, 1);
        let changed_range = next_range != prev_range || state.current_page != prev_page;
        self.pdf_viewer.state = Some(state);
        if changed_range {
            self.refresh_pdf_viewer_pages();
        }
        cx.notify();
    }

    pub(super) fn set_pdf_viewer_zoom(&mut self, next_zoom: f32, cx: &mut Context<Self>) {
        let geom = self.pdf_viewer_geometry();
        let cx_win = geom.body_left + geom.body_w * 0.5;
        let cy_win = geom.body_top + geom.body_h * 0.5;
        self.set_pdf_viewer_zoom_anchored(next_zoom, cx_win, cy_win, true, false, cx);
    }

    pub(super) fn set_pdf_viewer_zoom_anchored(
        &mut self,
        next_zoom: f32,
        anchor_x: f32,
        anchor_y: f32,
        quantize_to_cent: bool,
        debounce_raster: bool,
        cx: &mut Context<Self>,
    ) {
        let geom = self.pdf_viewer_geometry();
        let Some(mut state) = self.pdf_viewer.state.clone() else {
            return;
        };
        let clamped = if quantize_to_cent {
            ((next_zoom * 100.0).round() / 100.0).clamp(0.5, 3.0)
        } else {
            next_zoom.clamp(0.5, 3.0)
        };
        if (clamped - state.zoom).abs() < 1e-5 {
            return;
        }
        self.pdf_viewer.scroll_fling_x = None;
        self.pdf_viewer.scroll_fling_y = None;

        let ax = (anchor_x - geom.body_left).clamp(0.0, geom.body_w);
        let ay = (anchor_y - geom.body_top).clamp(0.0, geom.body_h);
        let prev_layout = self.pdf_viewer_layout(&geom, &state);
        let content_x = state.scroll_x + ax;
        let content_y = state.scroll_y + ay;

        let anchor_slot = prev_layout
            .slots
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let da = if content_y < a.y {
                    a.y - content_y
                } else if content_y > a.y + a.h {
                    content_y - (a.y + a.h)
                } else {
                    0.0
                };
                let db = if content_y < b.y {
                    b.y - content_y
                } else if content_y > b.y + b.h {
                    content_y - (b.y + b.h)
                } else {
                    0.0
                };
                da.total_cmp(&db)
            })
            .map(|(idx, s)| {
                let u = ((content_x - s.x) / s.w.max(1.0)).clamp(0.0, 1.0);
                let (v_frac, gap_off) = if content_y < s.y {
                    (0.0, content_y - s.y)
                } else if content_y > s.y + s.h {
                    (1.0, content_y - (s.y + s.h))
                } else {
                    ((content_y - s.y) / s.h.max(1.0), 0.0)
                };
                (idx, u, v_frac, gap_off)
            });

        state.zoom = clamped;
        let layout = self.pdf_viewer_layout(&geom, &state);
        if let Some((idx, u, v_frac, gap_off)) = anchor_slot
            && let Some(ns) = layout.slots.get(idx)
        {
            let new_cx = ns.x + u * ns.w;
            let new_cy = ns.y + v_frac * ns.h + gap_off;
            state.scroll_x = (new_cx - ax).clamp(0.0, layout.max_scroll_x);
            state.scroll_y = (new_cy - ay).clamp(0.0, layout.max_scroll);
            state.current_page = current_page_for_scroll(&layout, state.scroll_y, geom.body_h);
        } else {
            state.scroll_x = state.scroll_x.clamp(0.0, layout.max_scroll_x);
            state.scroll_y = scroll_y_for_page(&layout, state.current_page, geom.body_h);
        }
        self.pdf_viewer.state = Some(state);
        if debounce_raster {
            self.schedule_debounced_pdf_viewer_raster(cx);
        } else {
            self.pdf_viewer.zoom_settle_seq = self.pdf_viewer.zoom_settle_seq.wrapping_add(1);
            self.pdf_viewer.zoom_debounce_pending = false;
            self.refresh_pdf_viewer_pages();
        }
        cx.notify();
    }

    pub(super) fn jump_pdf_viewer_to_page(&mut self, page_index: usize, cx: &mut Context<Self>) {
        let geom = self.pdf_viewer_geometry();
        let Some(mut state) = self.pdf_viewer.state.clone() else {
            return;
        };
        if state.page_count == 0 {
            return;
        }
        self.pdf_viewer.scroll_fling_x = None;
        self.pdf_viewer.scroll_fling_y = None;
        let target = page_index.min(state.page_count - 1);
        let layout = self.pdf_viewer_layout(&geom, &state);
        state.current_page = target;
        state.scroll_x = 0.0;
        state.scroll_y = scroll_y_for_page(&layout, target, geom.body_h);
        if state.thumbnails_open {
            let thumb_layout = compute_pdf_thumbnail_layout(
                geom.thumb_list_max_h,
                state.page_count,
                &self.pdf_viewer.page_sizes,
                self.pdf_viewer_default_size(),
            );
            let thumb_h = thumb_layout.total_height.min(geom.thumb_list_max_h);
            state.thumb_scroll_y = scroll_y_for_page(&thumb_layout, target, thumb_h);
        }
        self.pdf_viewer.state = Some(state);
        self.refresh_pdf_viewer_pages();
        cx.notify();
    }

    pub(super) fn dispatch_pdf_viewer_event(
        &mut self,
        ev: &PdfViewerEvent,
        cx: &mut Context<Self>,
    ) {
        match ev {
            PdfViewerEvent::Open { block_id } => self.open_pdf_viewer(block_id, cx),
            PdfViewerEvent::Close => self.close_pdf_viewer(cx),
            PdfViewerEvent::Scroll { delta_x, delta_y } => {
                self.scroll_pdf_viewer(*delta_x, *delta_y, cx);
            }
            PdfViewerEvent::ThumbScroll { delta_y } => {
                let geom = self.pdf_viewer_geometry();
                if let Some(mut state) = self.pdf_viewer.state.clone() {
                    let thumb_layout = compute_pdf_thumbnail_layout(
                        geom.thumb_list_max_h,
                        state.page_count,
                        &self.pdf_viewer.page_sizes,
                        self.pdf_viewer_default_size(),
                    );
                    state.thumb_scroll_y =
                        (state.thumb_scroll_y + *delta_y).clamp(0.0, thumb_layout.max_scroll);
                    self.pdf_viewer.state = Some(state);
                    self.refresh_pdf_viewer_pages();
                    cx.notify();
                }
            }
            PdfViewerEvent::JumpToPage(page_index) => {
                self.jump_pdf_viewer_to_page(*page_index, cx);
            }
            PdfViewerEvent::ToggleThumbnails => {
                let geom = self.pdf_viewer_geometry();
                if let Some(mut state) = self.pdf_viewer.state.clone() {
                    state.thumbnails_open = !state.thumbnails_open;
                    if state.thumbnails_open {
                        let thumb_layout = compute_pdf_thumbnail_layout(
                            geom.thumb_list_max_h,
                            state.page_count,
                            &self.pdf_viewer.page_sizes,
                            self.pdf_viewer_default_size(),
                        );
                        let thumb_h = thumb_layout.total_height.min(geom.thumb_list_max_h);
                        state.thumb_scroll_y =
                            scroll_y_for_page(&thumb_layout, state.current_page, thumb_h);
                    }
                    self.pdf_viewer.state = Some(state);
                    self.refresh_pdf_viewer_pages();
                    cx.notify();
                }
            }
            PdfViewerEvent::ZoomDelta(delta) => {
                if let Some(cur) = self.pdf_viewer.state.as_ref().map(|s| s.zoom) {
                    self.set_pdf_viewer_zoom(cur + *delta, cx);
                }
            }
            PdfViewerEvent::ZoomFactor(factor) => {
                if let Some(cur) = self.pdf_viewer.state.as_ref().map(|s| s.zoom) {
                    let geom = self.pdf_viewer_geometry();
                    self.set_pdf_viewer_zoom_anchored(
                        cur * *factor,
                        geom.body_left + geom.body_w * 0.5,
                        geom.body_top + geom.body_h * 0.5,
                        false,
                        true,
                        cx,
                    );
                }
            }
            PdfViewerEvent::ZoomToAnchored {
                zoom,
                anchor_x,
                anchor_y,
                debounce_raster,
            } => {
                self.set_pdf_viewer_zoom_anchored(
                    *zoom,
                    *anchor_x,
                    *anchor_y,
                    false,
                    *debounce_raster,
                    cx,
                );
            }
            PdfViewerEvent::ZoomFactorAnchored {
                factor,
                anchor_x,
                anchor_y,
                debounce_raster,
            } => {
                if let Some(cur) = self.pdf_viewer.state.as_ref().map(|s| s.zoom) {
                    self.set_pdf_viewer_zoom_anchored(
                        cur * *factor,
                        *anchor_x,
                        *anchor_y,
                        false,
                        *debounce_raster,
                        cx,
                    );
                }
            }
            PdfViewerEvent::ResetZoom => self.set_pdf_viewer_zoom(1.0, cx),
        }
    }
}

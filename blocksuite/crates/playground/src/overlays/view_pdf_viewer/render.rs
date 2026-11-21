//! Rendering for the independent `CenterPeek` multi-page `PDFViewer` modal/sheet and collapsible
//! thumbnail navigation strip, following iOS 27 pane chrome (`pane_corner=38pt`, phone root
//! bottom sheet with grabber + centered fixed short title, desktop/tablet `×` close control, and
//! content-area document metadata subbar).

use ui::{
    AnyElement, ClickEvent, Context, Corners, FontWeight, MouseButton, ScrollEvent, SharedString,
    Window, canvas, div, prelude::*, px,
};

use crate::{
    PlaygroundView,
    overlays::{
        OverlayEvent, PDF_THUMBNAIL_PANEL_WIDTH, PdfViewerEvent, PdfViewerStatus,
        compute_pdf_thumbnail_layout, visible_page_range,
    },
    theme::{FONT_SANS, IconPaint, Palette, TYPOGRAPHY},
};

use super::{
    PDF_VIEWER_DESKTOP_HEADER_H, PDF_VIEWER_PHONE_GRABBER_H, PDF_VIEWER_PHONE_HEADER_H,
    cache::pdf_viewer_scale_tier,
};

const PDF_THUMB_ACTIVE_BLUE: u32 = 0x29A3FA;
const PANE_CORNER_PT: f32 = 38.0;
pub(crate) const GRABBER_DISMISS_THRESHOLD_PT: f32 = 72.0;

impl PlaygroundView {
    /// Render the independent `CenterPeek` multi-page PDF viewer modal/sheet when open.
    pub(crate) fn render_pdf_viewer(
        &mut self,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.pdf_viewer.state.clone()?;

        let geom = self.pdf_viewer_geometry();
        let layout = self.pdf_viewer_layout(&geom, &state);
        let visible_pages = visible_page_range(&layout, state.scroll_y, geom.body_h, 1);
        let (tier, _) = pdf_viewer_scale_tier(state.zoom);

        let close_sz = if geom.touch_ui { 44.0_f32 } else { 36.0_f32 };
        let header_h = if geom.is_phone {
            PDF_VIEWER_PHONE_HEADER_H
        } else {
            PDF_VIEWER_DESKTOP_HEADER_H
        };
        let hover_bg = palette.hover;

        let mut page_els: Vec<AnyElement> = Vec::new();
        if state.page_count == 0 {
            let msg = match state.status {
                PdfViewerStatus::Invalid => "Unable to render PDF preview",
                PdfViewerStatus::Loading | PdfViewerStatus::Ready => "Loading PDF document...",
            };
            let warn_icon = IconPaint::named("WarningIcon");
            let warn_color = palette.text_secondary;
            page_els.push(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                warn_icon.paint(bounds, warn_color, window, cx);
                            },
                        )
                        .w(px(24.0))
                        .h(px(24.0)),
                    )
                    .child(
                        div()
                            .font_family(FONT_SANS)
                            .text_size(px(TYPOGRAPHY.font_sm_px))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .snapshot("overlay.pdf_viewer.status", Some("overlay.pdf_viewer"))
                            .snapshot_text(msg)
                            .child(msg),
                    )
                    .into_any_element(),
            );
        } else {
            for idx in visible_pages {
                let Some(slot) = layout.slots.get(idx) else {
                    continue;
                };
                let left = (slot.x - state.scroll_x).round();
                let top = (slot.y - state.scroll_y).round();
                let rendered = self.lookup_viewer_page(idx, tier);
                let in_view = top >= -0.5
                    && (top + slot.h) <= geom.body_h + 0.5
                    && left >= -0.5
                    && (left + slot.w) <= geom.body_w + 0.5;
                let mut page_card = div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(slot.w))
                    .h(px(slot.h))
                    .bg(ui::rgb(0xFFFFFF))
                    .border_1()
                    .border_color(palette.border)
                    .rounded(px(2.0))
                    .overflow_hidden();
                if in_view {
                    page_card = page_card.snapshot(
                        format_args!("overlay.pdf_viewer.page.{idx}"),
                        Some("overlay.pdf_viewer"),
                    );
                }
                if let Some(page) = rendered {
                    let image = page.image.clone();
                    page_card = page_card.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                let _ = window.paint_image(
                                    bounds,
                                    bounds,
                                    Corners::all(px(0.0)),
                                    image.clone(),
                                    0,
                                    false,
                                );
                            },
                        )
                        .size_full(),
                    );
                } else {
                    let fallback_label = if self.pdf_viewer.failed_pages.contains(&(idx, tier)) {
                        format!("Unable to render page {}", idx + 1)
                    } else {
                        format!("Loading page {}...", idx + 1)
                    };
                    page_card = page_card
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .text_color(palette.text_secondary)
                        .child(fallback_label);
                }
                page_els.push(page_card.into_any_element());
            }
        }

        let thumb_inset = if geom.is_phone { 12.0_f32 } else { 24.0_f32 };
        let thumb_panel_w = if geom.touch_ui {
            132.0_f32
        } else {
            PDF_THUMBNAIL_PANEL_WIDTH
        };
        let mut thumb_panel = div()
            .id("pdf-viewer-thumbnails")
            .occlude()
            .absolute()
            .right(px(thumb_inset))
            .bottom(px(thumb_inset))
            .w(px(thumb_panel_w))
            .rounded(px(12.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .snapshot("overlay.pdf_viewer.thumbnails", Some("overlay.pdf_viewer"));

        if state.thumbnails_open && state.page_count > 0 {
            let thumb_layout = compute_pdf_thumbnail_layout(
                geom.thumb_list_max_h,
                state.page_count,
                &self.pdf_viewer.page_sizes,
                self.pdf_viewer_default_size(),
            );
            let strip_h = thumb_layout.total_height.min(geom.thumb_list_max_h).round();
            let visible_thumbs =
                visible_page_range(&thumb_layout, state.thumb_scroll_y, strip_h, 1);
            let x_shift = ((thumb_panel_w - PDF_THUMBNAIL_PANEL_WIDTH) * 0.5).round();
            let mut thumb_items: Vec<AnyElement> = Vec::new();
            for idx in visible_thumbs {
                let Some(slot) = thumb_layout.slots.get(idx) else {
                    continue;
                };
                let is_active = idx == state.current_page;
                let top = (slot.y - state.thumb_scroll_y).round();
                let rendered = self
                    .pdf_viewer
                    .thumbs
                    .get(&idx)
                    .cloned()
                    .or_else(|| self.lookup_viewer_page(idx, tier));
                let border_color = if is_active {
                    ui::rgb(PDF_THUMB_ACTIVE_BLUE).into()
                } else {
                    palette.border
                };
                let thumb_in_view = top >= -0.5 && (top + slot.h) <= strip_h + 0.5;
                let mut item = div()
                    .id(SharedString::from(format!("pdf-viewer-thumb-{idx}")))
                    .absolute()
                    .left(px(slot.x + x_shift))
                    .top(px(top))
                    .w(px(slot.w))
                    .h(px(slot.h))
                    .rounded(px(4.0))
                    .bg(ui::rgb(0xFFFFFF))
                    .border_2()
                    .border_color(border_color)
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.dispatch_overlay(
                            OverlayEvent::PdfViewer(PdfViewerEvent::JumpToPage(idx)),
                            w,
                            cx,
                        );
                    }));
                if thumb_in_view {
                    item = item
                        .snapshot(
                            format_args!("overlay.pdf_viewer.thumb.{idx}"),
                            Some("overlay.pdf_viewer.thumbnails"),
                        )
                        .snapshot_focused(is_active);
                }
                if let Some(page) = rendered {
                    let image = page.image.clone();
                    item = item.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                let _ = window.paint_image(
                                    bounds,
                                    bounds,
                                    Corners::all(px(2.0)),
                                    image.clone(),
                                    0,
                                    false,
                                );
                            },
                        )
                        .size_full(),
                    );
                } else {
                    item = item
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(format!("{}", idx + 1));
                }
                thumb_items.push(item.into_any_element());
            }

            let strip = div()
                .id("pdf-viewer-thumb-strip")
                .relative()
                .w_full()
                .h(px(strip_h))
                .overflow_hidden()
                .border_b_1()
                .border_color(palette.border)
                .on_scroll(cx.listener(|this, event: &ScrollEvent, w, cx| {
                    cx.stop_propagation();
                    if event.source == ui::ScrollSource::Touch {
                        return;
                    }
                    let dy = -f32::from(event.delta.pixel_delta(px(20.0)).y);
                    this.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::ThumbScroll { delta_y: dy }),
                        w,
                        cx,
                    );
                }))
                .children(thumb_items);
            thumb_panel = thumb_panel.child(strip);
        }

        let indicator_text = if state.page_count > 0 {
            format!("{} / {}", state.current_page + 1, state.page_count)
        } else {
            "0 / 0".to_string()
        };
        let toggle_icon = IconPaint::named(if state.thumbnails_open {
            "ToggleDownIcon"
        } else {
            "ToggleRightIcon"
        });
        let toggle_color = palette.text_primary;
        let toggle_btn_sz = if geom.touch_ui { 44.0_f32 } else { 24.0_f32 };
        let indicator = div()
            .w_full()
            .h(px(geom.indicator_h))
            .pl(px(12.0))
            .pr(px(if geom.touch_ui { 4.0 } else { 12.0 }))
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .font_family(FONT_SANS)
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .snapshot("overlay.pdf_viewer.indicator", Some("overlay.pdf_viewer"))
                    .snapshot_text(indicator_text.clone())
                    .child(indicator_text),
            )
            .child(
                div()
                    .id("pdf-viewer-thumbs-toggle")
                    .w(px(toggle_btn_sz))
                    .h(px(toggle_btn_sz))
                    .rounded(px(if geom.touch_ui { 8.0 } else { 4.0 }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                        this.dispatch_overlay(
                            OverlayEvent::PdfViewer(PdfViewerEvent::ToggleThumbnails),
                            w,
                            cx,
                        );
                    }))
                    .snapshot(
                        "overlay.pdf_viewer.thumbnails_toggle",
                        Some("overlay.pdf_viewer"),
                    )
                    .snapshot_focused(state.thumbnails_open)
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                toggle_icon.paint(bounds, toggle_color, window, cx);
                            },
                        )
                        .w(px(14.0))
                        .h(px(14.0)),
                    ),
            );
        thumb_panel = thumb_panel.child(indicator);

        let header = if geom.is_phone {
            // Root bottom sheet on Phone: top grabber + centered fixed short title ONLY (no `<`
            // back chevron since there is no parent sub-page inside the sheet; swipe-down on the
            // grabber/header or tapping the backdrop dismisses).
            div()
                .id("pdf-viewer-phone-header")
                .relative()
                .flex_none()
                .w_full()
                .h(px(header_h))
                .px(px(16.0))
                .border_b_1()
                .border_color(palette.border)
                .bg(palette.panel)
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseDownEvent, _, _| {
                        this.pdf_viewer.grabber_drag_start_y = Some(f32::from(event.position.y));
                        this.pdf_viewer.grabber_drag_delta_y = 0.0;
                    }),
                )
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .text_size(px(TYPOGRAPHY.font_base_px))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .snapshot(
                            "overlay.pdf_viewer.header_title",
                            Some("overlay.pdf_viewer"),
                        )
                        .snapshot_text("PDF Preview")
                        .child("PDF Preview"),
                )
                .into_any_element()
        } else {
            let close_btn = div()
                .id("pdf-viewer-close")
                .flex_none()
                .w(px(close_sz))
                .h(px(close_sz))
                .rounded(px(close_sz / 2.0))
                .bg(palette.background_secondary)
                .border_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .font_family(FONT_SANS)
                .text_size(px(16.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                    this.dispatch_overlay(OverlayEvent::PdfViewer(PdfViewerEvent::Close), w, cx);
                }))
                .snapshot("overlay.pdf_viewer.close", Some("overlay.pdf_viewer"))
                .child("\u{00D7}");

            div()
                .flex_none()
                .w_full()
                .h(px(header_h))
                .px(px(20.0))
                .border_b_1()
                .border_color(palette.border)
                .bg(palette.panel)
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .font_family(FONT_SANS)
                        .text_size(px(TYPOGRAPHY.font_sm_px))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .snapshot(
                            "overlay.pdf_viewer.header_title",
                            Some("overlay.pdf_viewer"),
                        )
                        .snapshot_text("PDF Preview")
                        .child("PDF Preview"),
                )
                .child(close_btn)
                .into_any_element()
        };

        let subbar = self.render_pdf_viewer_subbar(&geom, &state, palette, window, cx);

        let can_pan = layout.max_scroll_x > 0.0 || layout.max_scroll > 0.0;
        let body = div()
            .id("pdf-viewer-body")
            .relative()
            .flex_none()
            .w_full()
            .h(px(geom.body_h))
            .overflow_hidden()
            .bg(palette.background_secondary)
            .on_scroll(cx.listener(|this, event: &ScrollEvent, w, cx| {
                cx.stop_propagation();
                if event.source == ui::ScrollSource::Touch {
                    return;
                }
                let pix = event.delta.pixel_delta(px(28.0));
                let dx = -f32::from(pix.x);
                let dy = -f32::from(pix.y);
                if event.modifiers.control || event.modifiers.platform {
                    let factor = (-dy * 0.0025).exp().clamp(0.5, 2.0);
                    this.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::ZoomFactorAnchored {
                            factor,
                            anchor_x: f32::from(event.position.x),
                            anchor_y: f32::from(event.position.y),
                            debounce_raster: true,
                        }),
                        w,
                        cx,
                    );
                } else {
                    this.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::Scroll {
                            delta_x: dx,
                            delta_y: dy,
                        }),
                        w,
                        cx,
                    );
                }
            }))
            .on_pinch(cx.listener(|this, event: &ui::PinchEvent, w, cx| {
                if event.delta.abs() >= 1e-4 {
                    let factor = (1.0 + event.delta).clamp(0.2, 5.0);
                    this.dispatch_overlay(
                        OverlayEvent::PdfViewer(PdfViewerEvent::ZoomFactorAnchored {
                            factor,
                            anchor_x: f32::from(event.position.x),
                            anchor_y: f32::from(event.position.y),
                            debounce_raster: true,
                        }),
                        w,
                        cx,
                    );
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &ui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if can_pan {
                        this.pdf_viewer.pan_drag_last =
                            Some((f32::from(event.position.x), f32::from(event.position.y)));
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &ui::MouseMoveEvent, w, cx| {
                if let Some((lx, ly)) = this.pdf_viewer.pan_drag_last {
                    if event.pressed_button != Some(MouseButton::Left) {
                        this.pdf_viewer.pan_drag_last = None;
                    } else {
                        let nx = f32::from(event.position.x);
                        let ny = f32::from(event.position.y);
                        this.pdf_viewer.pan_drag_last = Some((nx, ny));
                        this.dispatch_overlay(
                            OverlayEvent::PdfViewer(PdfViewerEvent::Scroll {
                                delta_x: lx - nx,
                                delta_y: ly - ny,
                            }),
                            w,
                            cx,
                        );
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &ui::MouseUpEvent, _, _| {
                    this.pdf_viewer.pan_drag_last = None;
                }),
            )
            .children(page_els)
            .when(state.page_count > 0, |el| el.child(thumb_panel));

        let sheet_offset_y = if geom.is_phone {
            self.pdf_viewer.grabber_drag_delta_y.max(0.0)
        } else {
            0.0
        };
        let mut modal = div()
            .id("pdf-viewer-modal")
            .occlude()
            .absolute()
            .left(px(geom.modal_x))
            .top(px((geom.modal_y + sheet_offset_y).round()))
            .w(px(geom.modal_w))
            .h(px(geom.modal_h))
            .bg(palette.panel)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .snapshot("overlay.pdf_viewer", Some("root.canvas"));

        if geom.is_phone {
            let grabber = div()
                .id("pdf-viewer-grabber")
                .w_full()
                .h(px(PDF_VIEWER_PHONE_GRABBER_H))
                .pt(px(6.0))
                .pb(px(4.0))
                .flex()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseDownEvent, _, _| {
                        this.pdf_viewer.grabber_drag_start_y = Some(f32::from(event.position.y));
                        this.pdf_viewer.grabber_drag_delta_y = 0.0;
                    }),
                )
                .child(
                    div()
                        .w(px(36.0))
                        .h(px(5.0))
                        .rounded(px(2.5))
                        .bg(palette.text_secondary.opacity(0.32)),
                );
            modal = modal
                .border_t(px(1.0))
                .border_color(palette.border)
                .on_mouse_move(cx.listener(|this, event: &ui::MouseMoveEvent, _, cx| {
                    if let Some(y0) = this.pdf_viewer.grabber_drag_start_y {
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.pdf_viewer.grabber_drag_start_y = None;
                            this.pdf_viewer.grabber_drag_delta_y = 0.0;
                            cx.notify();
                        } else {
                            this.pdf_viewer.grabber_drag_delta_y =
                                (f32::from(event.position.y) - y0).max(0.0);
                            cx.notify();
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseUpEvent, _, cx| {
                        if let Some(y0) = this.pdf_viewer.grabber_drag_start_y.take() {
                            let dy = (f32::from(event.position.y) - y0).max(0.0);
                            this.pdf_viewer.grabber_drag_delta_y = 0.0;
                            if dy >= GRABBER_DISMISS_THRESHOLD_PT {
                                this.close_pdf_viewer(cx);
                            } else {
                                cx.notify();
                            }
                        }
                    }),
                )
                .child(grabber)
                .child(header)
                .child(subbar)
                .child(body);
            modal.style().corner_radii.top_left = Some(px(PANE_CORNER_PT).into());
            modal.style().corner_radii.top_right = Some(px(PANE_CORNER_PT).into());
        } else {
            modal = modal
                .rounded(px(PANE_CORNER_PT))
                .border_1()
                .border_color(palette.border)
                .child(header)
                .child(subbar)
                .child(body);
        }

        let backdrop = div()
            .id("pdf-viewer-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(ui::rgba(0x00000073))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    cx.stop_propagation();
                    this.dispatch_overlay(OverlayEvent::PdfViewer(PdfViewerEvent::Close), w, cx);
                }),
            )
            .child(modal);

        Some(backdrop.into_any_element())
    }
}

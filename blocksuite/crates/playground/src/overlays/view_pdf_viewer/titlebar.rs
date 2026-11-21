use crate::theme::icons::{self, IconDef};
use blocksuite_editor::i18n::Key;
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SnapshotId, canvas, div, prelude::*,
    px,
};

use crate::{
    PlaygroundView,
    block_flow::format_attachment_byte_size,
    overlays::{OverlayEvent, PdfViewerEvent, PdfViewerState},
    theme::{FONT_SANS, IconPaint, Palette, TYPOGRAPHY},
};

use super::{PDF_VIEWER_DESKTOP_HEADER_H, PdfViewerGeometry};

const TITLEBAR: &str = "overlay.pdf_viewer.titlebar";
const MORE: &str = "overlay.pdf_viewer.more_menu";

fn glyph(icon: &'static IconDef, palette: &Palette) -> AnyElement {
    let paint = IconPaint::from_def(icon);
    let color = palette.icon;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| paint.paint(bounds, color, window, cx),
    )
    .w(px(16.0))
    .h(px(16.0))
    .flex_none()
    .into_any_element()
}

fn title_button(
    id: &'static str,
    snap: SnapshotId,
    width: f32,
    height: f32,
    palette: &Palette,
) -> ui::Stateful<ui::Div> {
    let hover = palette.hover;
    div()
        .id(id)
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(snap, Some(ui::snap_id!("{TITLEBAR}")))
}

impl PlaygroundView {
    pub(super) fn render_pdf_viewer_titlebar(
        &self,
        geom: &PdfViewerGeometry,
        state: &PdfViewerState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoom = format!("{}%", (state.zoom * 100.0).round() as i32);
        let size = format_attachment_byte_size(state.size_bytes);
        let target = if geom.touch_ui { 44.0 } else { 28.0 };
        let file = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .snapshot(
                        ui::snap_id!("overlay.pdf_viewer.filename"),
                        Some(ui::snap_id!("{TITLEBAR}")),
                    )
                    .snapshot_text(state.title.as_str())
                    .child(state.title.clone()),
            )
            .child(div().flex_none().child(size));
        let zoom_out = title_button(
            "pdf-viewer-zoom-out",
            ui::snap_id!("overlay.pdf_viewer.zoom_out"),
            target,
            target,
            palette,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.dispatch_overlay(
                OverlayEvent::PdfViewer(PdfViewerEvent::ZoomDelta(-0.25)),
                window,
                cx,
            );
        }))
        .child(glyph(&icons::MINUS, palette));
        let zoom_reset = title_button(
            "pdf-viewer-zoom-reset",
            ui::snap_id!("overlay.pdf_viewer.zoom_reset"),
            46.0,
            target,
            palette,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.dispatch_overlay(
                OverlayEvent::PdfViewer(PdfViewerEvent::ResetZoom),
                window,
                cx,
            );
        }))
        .snapshot_text(zoom.clone())
        .child(zoom);
        let zoom_in = title_button(
            "pdf-viewer-zoom-in",
            ui::snap_id!("overlay.pdf_viewer.zoom_in"),
            target,
            target,
            palette,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.dispatch_overlay(
                OverlayEvent::PdfViewer(PdfViewerEvent::ZoomDelta(0.25)),
                window,
                cx,
            );
        }))
        .child(glyph(&icons::PLUS, palette));

        let mut bar = div()
            .id("pdf-viewer-titlebar")
            .flex_none()
            .w_full()
            .h(px(if geom.is_phone {
                geom.subbar_h
            } else {
                PDF_VIEWER_DESKTOP_HEADER_H
            }))
            .px(px(if geom.is_phone { 12.0 } else { 16.0 }))
            .border_b_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .flex()
            .items_center()
            .gap(px(4.0))
            .font_family(FONT_SANS)
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .text_color(palette.text_secondary)
            .snapshot(
                ui::snap_id!("{TITLEBAR}"),
                Some(ui::snap_id!("overlay.pdf_viewer")),
            )
            .child(file);
        if !geom.is_phone && self.can_download_blob(&state.source_id) {
            let block = state.block_id.clone();
            bar = bar
                .child(
                    title_button(
                        "pdf-viewer-download",
                        ui::snap_id!("overlay.pdf_viewer.download"),
                        target,
                        target,
                        palette,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.pdf_viewer.more_open = false;
                        this.download_media_block(&block, cx);
                    }))
                    .child(glyph(&icons::DOWNLOAD, palette)),
                )
                .child(
                    title_button(
                        "pdf-viewer-more",
                        ui::snap_id!("overlay.pdf_viewer.more"),
                        target,
                        target,
                        palette,
                    )
                    .snapshot_focused(self.pdf_viewer.more_open)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.pdf_viewer.more_open = !this.pdf_viewer.more_open;
                        cx.notify();
                    }))
                    .child(glyph(&icons::MORE_HORIZONTAL, palette)),
                );
        }
        bar = bar.child(zoom_out).child(zoom_reset).child(zoom_in);
        if !geom.is_phone {
            bar = bar.child(
                title_button(
                    "pdf-viewer-close",
                    ui::snap_id!("overlay.pdf_viewer.close"),
                    target,
                    target,
                    palette,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_pdf_viewer(cx)))
                .child(glyph(&icons::CLOSE, palette)),
            );
        }
        bar.into_any_element()
    }

    pub(super) fn render_pdf_viewer_more(
        &self,
        geom: &PdfViewerGeometry,
        state: &PdfViewerState,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.pdf_viewer.more_open || !self.can_download_blob(&state.source_id) {
            return None;
        }
        let block = state.block_id.clone();
        let download = Key::EditorCommonDownload.t(self.locale);
        let target = if geom.touch_ui { 44.0 } else { 28.0 };
        let hover = palette.hover;
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("pdf-viewer-more-dismiss")
                        .absolute()
                        .inset_0()
                        .top(px(PDF_VIEWER_DESKTOP_HEADER_H))
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.pdf_viewer.more_open = false;
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .right(px(16.0 + 3.0 * target + 46.0 + 4.0 * 4.0))
                        .top(px(PDF_VIEWER_DESKTOP_HEADER_H))
                        .w(px(128.0))
                        .p(px(4.0))
                        .rounded(px(8.0))
                        .bg(palette.panel)
                        .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
                        .snapshot(
                            ui::snap_id!("{MORE}"),
                            Some(ui::snap_id!("overlay.pdf_viewer")),
                        )
                        .child(
                            div()
                                .id("pdf-viewer-more-download")
                                .h(px(target))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .rounded(px(4.0))
                                .text_size(px(TYPOGRAPHY.font_sm_px))
                                .text_color(palette.text_primary)
                                .cursor_pointer()
                                .hover(move |style| style.bg(hover))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.pdf_viewer.more_open = false;
                                    this.download_media_block(&block, cx);
                                }))
                                .snapshot(
                                    ui::snap_id!("overlay.pdf_viewer.more.download"),
                                    Some(ui::snap_id!("{MORE}")),
                                )
                                .snapshot_text(download)
                                .child(glyph(&icons::DOWNLOAD, palette))
                                .child(download),
                        ),
                )
                .into_any_element(),
        )
    }
}

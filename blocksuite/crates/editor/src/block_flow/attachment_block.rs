//! Layout and paint builders for `affine:attachment` (`Card view` and `Embed view` PDF preview),
//! matching BlockSuite `0.27.5` `PDFViewerEmbedded` (`pdf-viewer-embedded.tsx`).

use crate::theme::{FONT_SANS, IconPaint, TYPOGRAPHY};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowPass, FlowRect, InlineAlign, InlineStyle, Prim,
    body::AttachmentPdfControls, embed_card_size, inline::truncate_to_width,
};

pub fn format_attachment_byte_size(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    if b < 1024.0 {
        format!("{} B", bytes.max(0))
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

impl FlowPass<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn attachment_body(
        &mut self,
        block_id: &str,
        name: &str,
        size: i64,
        mime_type: &str,
        source_id: &str,
        caption: &str,
        embed: bool,
        card_style: Option<&str>,
        width: f32,
    ) -> BlockBody {
        let is_pdf = mime_type.eq_ignore_ascii_case("application/pdf")
            || name.to_ascii_lowercase().ends_with(".pdf");
        let pdf_preview = (embed && is_pdf && !source_id.is_empty())
            .then(|| {
                self.input
                    .pdf_previews
                    .and_then(|map| map.get(block_id).or_else(|| map.get(source_id)))
            })
            .flatten();
        let pdf_invalid = pdf_preview.is_some_and(|p| p.page_count == 0);

        let title = if name.is_empty() {
            "Untitled attachment"
        } else {
            name
        };
        let meta = format!("{}  {}", format_attachment_byte_size(size), mime_type);

        if embed && is_pdf && !source_id.is_empty() && !pdf_invalid {
            let pad = 12.0;
            let footer_h = 46.0;
            let min_canvas_h = 253.0;
            let max_canvas_h = 480.0;
            let title_style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_sm_px,
                600.0,
                self.palette.text_primary,
            );
            let page_style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                self.palette.text_secondary,
            );
            let page_label_w = 72.0;
            let title_w = (width - pad * 2.0 - 24.0 - page_label_w - 8.0).max(40.0);
            let title_str = truncate_to_width(self.window, title, &title_style, title_w)
                .text
                .to_string();

            if let Some(pdf) = pdf_preview {
                let avail_w = (width - 2.0 * pad).max(60.0);
                let w_pt = pdf.width_pt.max(1.0);
                let h_pt = pdf.height_pt.max(1.0);
                let scale = (avail_w / w_pt).min(max_canvas_h / h_pt);
                let img_w = (w_pt * scale).round().max(1.0);
                let img_h = (h_pt * scale).round().max(1.0);
                let canvas_h = (img_h + 2.0 * pad).max(min_canvas_h).round();
                let img_x = ((width - img_w) / 2.0).round().max(pad);
                let img_y = ((canvas_h - img_h) / 2.0).round().max(pad);
                let total_h = canvas_h + footer_h;
                let canvas_rect = FlowRect::new(0.0, 0.0, width, canvas_h);
                let img_rect = FlowRect::new(img_x, img_y, img_w, img_h);

                let mut prims = vec![
                    Prim::Quad {
                        rect: FlowRect::new(0.0, 0.0, width, total_h),
                        fill: Some(self.palette.background),
                        border: Some(self.palette.card_border),
                        radius: 8.0,
                        dashed: false,
                    },
                    Prim::Quad {
                        rect: FlowRect::new(
                            1.0,
                            1.0,
                            (width - 2.0).max(1.0),
                            (canvas_h - 1.0).max(1.0),
                        ),
                        fill: Some(self.palette.background_secondary),
                        border: None,
                        radius: 7.0,
                        dashed: false,
                    },
                    Prim::Quad {
                        rect: FlowRect::new(img_x, img_y + 2.0, img_w, img_h),
                        fill: Some(ui::rgba(0x00000018).into()),
                        border: None,
                        radius: 3.0,
                        dashed: false,
                    },
                    Prim::Quad {
                        rect: img_rect,
                        fill: Some(ui::rgb(0xFFFFFF).into()),
                        border: Some(self.palette.border),
                        radius: 2.0,
                        dashed: false,
                    },
                    Prim::Image {
                        rect: img_rect,
                        image: pdf.image.clone(),
                    },
                ];

                let btn_size = 36.0;
                let btn_gap = 10.0;
                let btn_x = (width - 14.0 - btn_size).max(pad);
                let peek_y = (canvas_h - 16.0 - btn_size).max(pad);
                let next_y = (peek_y - btn_gap - btn_size).max(pad);
                let prev_y = (next_y - btn_gap - btn_size).max(pad);
                let prev_rect = FlowRect::new(btn_x, prev_y, btn_size, btn_size);
                let next_rect = FlowRect::new(btn_x, next_y, btn_size, btn_size);
                let peek_rect = FlowRect::new(btn_x, peek_y, btn_size, btn_size);

                let prev_disabled = pdf.page_index == 0;
                let next_disabled = pdf.page_count == 0 || pdf.page_index + 1 >= pdf.page_count;
                for (rect, glyph, disabled) in [
                    (prev_rect, "\u{2191}", prev_disabled),
                    (next_rect, "\u{2193}", next_disabled),
                    (peek_rect, "\u{2197}", false),
                ] {
                    let ink = if disabled {
                        self.palette.text_secondary.opacity(0.35)
                    } else {
                        self.palette.text_primary
                    };
                    prims.push(Prim::Quad {
                        rect: FlowRect::new(rect.x, rect.y + 1.0, rect.w, rect.h),
                        fill: Some(ui::rgba(0x00000012).into()),
                        border: None,
                        radius: 8.0,
                        dashed: false,
                    });
                    prims.push(Prim::Quad {
                        rect,
                        fill: Some(self.palette.background),
                        border: Some(self.palette.border),
                        radius: 8.0,
                        dashed: false,
                    });
                    let glyph_style = InlineStyle::new(FONT_SANS, 15.0, 500.0, ink);
                    prims.push(Prim::Text {
                        x: rect.x,
                        y: rect.y + 8.0,
                        layout: self.plain_inline(
                            glyph,
                            glyph_style,
                            rect.w,
                            20.0,
                            InlineAlign::Center,
                        ),
                        clip: None,
                    });
                }

                let page_label = format!("{} / {}", pdf.page_index + 1, pdf.page_count);
                prims.push(Prim::Quad {
                    rect: FlowRect::new(1.0, canvas_h, (width - 2.0).max(1.0), 1.0),
                    fill: Some(self.palette.border),
                    border: None,
                    radius: 0.0,
                    dashed: false,
                });
                prims.push(Prim::Icon {
                    rect: FlowRect::new(pad, canvas_h + 15.0, 16.0, 16.0),
                    icon: IconPaint::named("AttachmentIcon"),
                    color: self.palette.icon,
                });
                prims.push(Prim::Text {
                    x: pad + 24.0,
                    y: canvas_h + 12.0,
                    layout: self.plain_inline(
                        &title_str,
                        title_style,
                        title_w,
                        22.0,
                        InlineAlign::Left,
                    ),
                    clip: None,
                });
                prims.push(Prim::Text {
                    x: width - pad - page_label_w,
                    y: canvas_h + 13.0,
                    layout: self.plain_inline(
                        &page_label,
                        page_style,
                        page_label_w,
                        20.0,
                        InlineAlign::Right,
                    ),
                    clip: None,
                });

                let mut body = BlockBody {
                    kind: FlowKind::Attachment,
                    width,
                    height: total_h,
                    margin_top: CARD_BLOCK_MARGIN,
                    margin_bottom: CARD_BLOCK_MARGIN,
                    plain: format!("{title} ({page_label})"),
                    prims,
                    text: None,
                    prefix: None,
                    code_scroll: None,
                    pdf_controls: Some(AttachmentPdfControls {
                        canvas: canvas_rect,
                        page_rect: img_rect,
                        prev: prev_rect,
                        next: next_rect,
                        peek: peek_rect,
                        page_index: pdf.page_index,
                        page_count: pdf.page_count,
                    }),
                    table_cells: Vec::new(),
                    caption_slot: None,
                };
                self.push_caption(block_id, &mut body, caption);
                return body;
            }

            // Embedded PDF loading skeleton while async page rasterization is in flight.
            let canvas_h = min_canvas_h;
            let total_h = canvas_h + footer_h;
            let skel_w = 160.0_f32.min((width - 2.0 * pad).max(60.0));
            let skel_h = (canvas_h - 2.0 * pad).max(120.0);
            let skel_x = ((width - skel_w) / 2.0).round().max(pad);
            let skel_y = ((canvas_h - skel_h) / 2.0).round().max(pad);
            let loading_style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                500.0,
                self.palette.text_secondary,
            );
            let prims = vec![
                Prim::Quad {
                    rect: FlowRect::new(0.0, 0.0, width, total_h),
                    fill: Some(self.palette.background),
                    border: Some(self.palette.card_border),
                    radius: 8.0,
                    dashed: false,
                },
                Prim::Quad {
                    rect: FlowRect::new(
                        1.0,
                        1.0,
                        (width - 2.0).max(1.0),
                        (canvas_h - 1.0).max(1.0),
                    ),
                    fill: Some(self.palette.background_secondary),
                    border: None,
                    radius: 7.0,
                    dashed: false,
                },
                Prim::Quad {
                    rect: FlowRect::new(skel_x, skel_y, skel_w, skel_h),
                    fill: Some(self.palette.background),
                    border: Some(self.palette.border),
                    radius: 4.0,
                    dashed: false,
                },
                Prim::Text {
                    x: skel_x,
                    y: skel_y + (skel_h - 20.0) / 2.0,
                    layout: self.plain_inline(
                        "Loading PDF...",
                        loading_style,
                        skel_w,
                        20.0,
                        InlineAlign::Center,
                    ),
                    clip: None,
                },
                Prim::Quad {
                    rect: FlowRect::new(1.0, canvas_h, (width - 2.0).max(1.0), 1.0),
                    fill: Some(self.palette.border),
                    border: None,
                    radius: 0.0,
                    dashed: false,
                },
                Prim::Icon {
                    rect: FlowRect::new(pad, canvas_h + 15.0, 16.0, 16.0),
                    icon: IconPaint::named("AttachmentIcon"),
                    color: self.palette.icon,
                },
                Prim::Text {
                    x: pad + 24.0,
                    y: canvas_h + 12.0,
                    layout: self.plain_inline(
                        &title_str,
                        title_style,
                        title_w,
                        22.0,
                        InlineAlign::Left,
                    ),
                    clip: None,
                },
                Prim::Text {
                    x: width - pad - page_label_w,
                    y: canvas_h + 13.0,
                    layout: self.plain_inline(
                        "- / -",
                        page_style,
                        page_label_w,
                        20.0,
                        InlineAlign::Right,
                    ),
                    clip: None,
                },
            ];
            let mut body = BlockBody {
                kind: FlowKind::Attachment,
                width,
                height: total_h,
                margin_top: CARD_BLOCK_MARGIN,
                margin_bottom: CARD_BLOCK_MARGIN,
                plain: format!("{title} (- / -)"),
                prims,
                text: None,
                prefix: None,
                code_scroll: None,
                pdf_controls: None,
                table_cells: Vec::new(),
                caption_slot: None,
            };
            self.push_caption(block_id, &mut body, caption);
            return body;
        }

        let style = match card_style {
            Some("horizontalThin" | "horizontal") => "horizontalThin",
            Some("cubeThick" | "cube") => "cubeThick",
            _ => "",
        };
        let square = style == "cubeThick";
        let (card_w, card_h) = embed_card_size(style).map_or((width, 64.0), |(w, h)| {
            (if square { width.min(w) } else { width }, h)
        });
        let pad = 12.0;
        let inline = style.is_empty();
        let title_x = pad + if inline { 34.0 } else { 24.0 };
        let title_y = if square {
            card_h - 63.0
        } else {
            (card_h - 42.0) / 2.0
        };
        let banner_space = if square || style.is_empty() {
            0.0
        } else {
            56.0
        };
        let inner_w = if inline {
            (width - 2.0 * pad - 36.0).max(40.0)
        } else {
            (card_w - title_x - pad - banner_space).max(1.0)
        };
        let meta_w = inner_w + if square { 24.0 } else { 0.0 };
        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            600.0,
            self.palette.text_primary,
        );
        let meta_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            400.0,
            self.palette.text_secondary,
        );
        let title_str = truncate_to_width(self.window, title, &title_style, inner_w)
            .text
            .to_string();
        let meta_str = truncate_to_width(self.window, &meta, &meta_style, meta_w)
            .text
            .to_string();
        let mut body = BlockBody {
            kind: FlowKind::Attachment,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: title.to_string(),
            prims: vec![
                Prim::Quad {
                    rect: FlowRect::new(0.0, 0.0, card_w, card_h),
                    fill: Some(self.palette.background),
                    border: Some(self.palette.card_border),
                    radius: 8.0,
                    dashed: false,
                },
                Prim::Icon {
                    rect: if inline {
                        FlowRect::new(pad, 20.0, 24.0, 24.0)
                    } else {
                        FlowRect::new(pad, title_y + 3.0, 16.0, 16.0)
                    },
                    icon: IconPaint::named(if inline { "PageIcon" } else { "AttachmentIcon" }),
                    color: self.palette.icon,
                },
                Prim::Text {
                    x: title_x,
                    y: title_y,
                    layout: self.plain_inline(
                        &title_str,
                        title_style,
                        inner_w,
                        22.0,
                        InlineAlign::Left,
                    ),
                    clip: None,
                },
                Prim::Text {
                    x: if square { pad } else { title_x },
                    y: title_y + 23.0,
                    layout: self.plain_inline(
                        &meta_str,
                        meta_style,
                        meta_w,
                        18.0,
                        InlineAlign::Left,
                    ),
                    clip: None,
                },
            ],
            text: None,
            prefix: None,
            code_scroll: None,
            pdf_controls: None,
            table_cells: Vec::new(),
            caption_slot: None,
        };
        if !inline {
            let (x, y) = if square {
                (pad, pad)
            } else {
                ((card_w - pad - 44.0).max(pad), (card_h - 44.0) / 2.0)
            };
            body.prims.push(Prim::Icon {
                rect: FlowRect::new(x, y, 44.0, 44.0),
                icon: IconPaint::named("FileIcon"),
                color: self.palette.icon,
            });
        }
        self.push_caption(block_id, &mut body, caption);
        body
    }
}

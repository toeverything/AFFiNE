//! Layout and paint builders for `affine:attachment` (`Card view` and `Embed view` PDF preview),
//! matching BlockSuite `0.27.5` `PDFViewerEmbedded` (`pdf-viewer-embedded.tsx`).

use ui_kit::polychrome_svg::{schedule_dropped_polychrome_svgs, svg_render_image_at_size};
use ui_tokens::file_icons::{FILE_ICON_NONE, file_icon_svg};

use crate::{
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    AttachmentControls, AttachmentPdfControls, BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowPass,
    FlowRect, InlineAlign, InlineStyle, Prim, embed_card_size,
    inline::{shape, truncate_to_width},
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

fn attachment_icon_svg(name: &str, mime_type: &str) -> &'static str {
    let extension = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    let icon = file_icon_svg(extension);
    if icon != FILE_ICON_NONE {
        return icon;
    }

    let mime = mime_type.split(';').next().unwrap_or_default().trim();
    let mime = mime.to_ascii_lowercase();
    let subtype = mime.split_once('/').map_or("", |(_, subtype)| subtype);
    file_icon_svg(match subtype {
        "svg+xml" => "svg",
        "x-zip-compressed" => "zip",
        "x-rar-compressed" | "vnd.rar" => "rar",
        "x-msdownload" => "exe",
        "x-apple-diskimage" => "dmg",
        "msword" => "doc",
        "vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "vnd.ms-excel" => "xls",
        "vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "vnd.ms-powerpoint" => "ppt",
        "vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "plain" => "txt",
        "markdown" => "md",
        "javascript" => "js",
        "rss+xml" => "rss",
        "x-matroska" => "mkv",
        "x-msvideo" => "avi",
        "mpeg" if mime.starts_with("audio/") => "mp3",
        _ => subtype,
    })
}

fn attachment_file_icon(
    name: &str,
    mime_type: &str,
    rect: FlowRect,
    color: ui::Hsla,
    scale_factor: f32,
) -> Prim {
    let svg = attachment_icon_svg(name, mime_type);
    match svg_render_image_at_size(svg, rect.w, rect.h, scale_factor) {
        Some(image) => Prim::Image {
            rect,
            image,
            clip: None,
        },
        None => Prim::Icon {
            rect,
            icon: IconPaint::named("FileIcon"),
            color,
        },
    }
}

impl FlowPass<'_> {
    #[allow(clippy::too_many_arguments)]
    fn push_pdf_footer(
        &self,
        prims: &mut Vec<Prim>,
        width: f32,
        canvas_h: f32,
        pad: f32,
        title: &str,
        page_label: &str,
        title_style: InlineStyle,
        page_style: InlineStyle,
    ) {
        const FOOTER_GAP: f32 = 12.0;
        const ICON_SIZE: f32 = 16.0;
        const ICON_TEXT_GAP: f32 = 8.0;

        prims.push(Prim::Quad {
            rect: FlowRect::new(1.0, canvas_h, (width - 2.0).max(1.0), 1.0),
            fill: Some(self.palette.border),
            border: None,
            radius: 0.0,
            dashed: false,
        });
        let right_edge = (width - pad).max(0.0);
        if pad + ICON_SIZE <= right_edge {
            prims.push(Prim::Icon {
                rect: FlowRect::new(pad, canvas_h + 15.0, ICON_SIZE, ICON_SIZE),
                icon: IconPaint::named("AttachmentIcon"),
                color: self.palette.icon,
            });
        }

        let title_x = pad + ICON_SIZE + ICON_TEXT_GAP;
        let max_page_w = (right_edge - title_x).max(0.0);
        let raw_page_w = f32::from(shape(self.window, page_label, &page_style).width()).ceil();
        let (page_str, page_w) = if raw_page_w <= max_page_w && !page_label.is_empty() {
            (page_label.to_string(), raw_page_w)
        } else if max_page_w >= 1.0 && !page_label.is_empty() {
            let truncated = truncate_to_width(self.window, page_label, &page_style, max_page_w);
            let actual_w = f32::from(truncated.width()).ceil();
            if actual_w <= max_page_w {
                (truncated.text.to_string(), actual_w)
            } else {
                (String::new(), 0.0)
            }
        } else {
            (String::new(), 0.0)
        };
        let page_x = (right_edge - page_w).max(title_x);
        let title_avail_w = if page_w > 0.0 {
            (page_x - FOOTER_GAP - title_x).max(0.0)
        } else {
            (right_edge - title_x).max(0.0)
        };
        if title_avail_w >= 1.0 && !title.is_empty() {
            let truncated = truncate_to_width(self.window, title, &title_style, title_avail_w);
            if f32::from(truncated.width()) <= title_avail_w {
                let title_str = truncated.text.to_string();
                prims.push(Prim::Text {
                    x: title_x,
                    y: canvas_h + 12.0,
                    layout: self.plain_inline(
                        &title_str,
                        title_style,
                        title_avail_w,
                        22.0,
                        InlineAlign::Left,
                    ),
                    clip: None,
                });
            }
        }
        if page_w >= 1.0 && !page_str.is_empty() {
            prims.push(Prim::Text {
                x: page_x,
                y: canvas_h + 13.0,
                layout: self.plain_inline(&page_str, page_style, page_w, 20.0, InlineAlign::Right),
                clip: None,
            });
        }
    }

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
        let is_pdf = blocksuite_playground_doc::read::is_pdf_attachment(name, mime_type);
        let pdf_preview = (embed && is_pdf && !source_id.is_empty())
            .then(|| {
                self.input
                    .pdf_previews
                    .and_then(|map| map.get(block_id).or_else(|| map.get(source_id)))
            })
            .flatten();
        let pdf_invalid = pdf_preview.is_some_and(|p| p.page_count == 0);

        let title = if name.is_empty() {
            Key::EditorAttachmentUntitled.t(self.input.locale)
        } else {
            name
        };
        let meta = format!("{}  {}", format_attachment_byte_size(size), mime_type);

        if embed
            && !source_id.is_empty()
            && blocksuite_playground_doc::read::is_audio_attachment(name, mime_type)
            && super::has_audio_playback_host()
        {
            let mut body = self.audio_attachment_body(title, size, width);
            self.push_caption(block_id, &mut body, caption);
            return body;
        }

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
                        clip: None,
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
                for (rect, icon_def, disabled) in [
                    (prev_rect, &ui_tokens::icons::ARROW_UP_SMALL, prev_disabled),
                    (
                        next_rect,
                        &ui_tokens::icons::ARROW_DOWN_SMALL,
                        next_disabled,
                    ),
                    (peek_rect, &ui_tokens::icons::CENTER_PEEK, false),
                ] {
                    let ink = if disabled {
                        self.palette.text_secondary.opacity(0.35)
                    } else {
                        self.palette.icon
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
                    prims.push(Prim::Icon {
                        rect: FlowRect::new(rect.x + 8.0, rect.y + 8.0, 20.0, 20.0),
                        icon: IconPaint::from_def(icon_def),
                        color: ink,
                    });
                }

                let page_label = format!("{} / {}", pdf.page_index + 1, pdf.page_count);
                self.push_pdf_footer(
                    &mut prims,
                    width,
                    canvas_h,
                    pad,
                    title,
                    &page_label,
                    title_style,
                    page_style,
                );

                let mut body = BlockBody {
                    kind: FlowKind::Attachment,
                    deleted_embed_card: false,
                    width,
                    height: total_h,
                    margin_top: CARD_BLOCK_MARGIN,
                    margin_bottom: CARD_BLOCK_MARGIN,
                    plain: format!("{title} ({page_label})").into(),
                    prims,
                    text: None,
                    prefix: None,
                    code_scroll: None,
                    attachment_controls: Some(Box::new(AttachmentControls::Pdf(
                        AttachmentPdfControls {
                            canvas: canvas_rect,
                            page_rect: img_rect,
                            prev: prev_rect,
                            next: next_rect,
                            peek: peek_rect,
                            page_index: pdf.page_index,
                            page_count: pdf.page_count,
                        },
                    ))),
                    table_cells: Default::default(),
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
                        Key::EditorAttachmentLoadingPdf.t(self.input.locale),
                        loading_style,
                        skel_w,
                        20.0,
                        InlineAlign::Center,
                    ),
                    clip: None,
                },
            ];
            self.push_pdf_footer(
                &mut prims,
                width,
                canvas_h,
                pad,
                title,
                "- / -",
                title_style,
                page_style,
            );
            let mut body = BlockBody {
                kind: FlowKind::Attachment,
                deleted_embed_card: false,
                width,
                height: total_h,
                margin_top: CARD_BLOCK_MARGIN,
                margin_bottom: CARD_BLOCK_MARGIN,
                plain: format!("{title} (- / -)").into(),
                prims,
                text: None,
                prefix: None,
                code_scroll: None,
                attachment_controls: None,
                table_cells: Default::default(),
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
            deleted_embed_card: false,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: ui::SharedString::from(title),
            prims: vec![
                Prim::Quad {
                    rect: FlowRect::new(0.0, 0.0, card_w, card_h),
                    fill: Some(self.palette.background),
                    border: Some(self.palette.card_border),
                    radius: 8.0,
                    dashed: false,
                },
                if inline {
                    attachment_file_icon(
                        name,
                        mime_type,
                        FlowRect::new(pad, 20.0, 24.0, 24.0),
                        self.palette.icon,
                        self.window.scale_factor(),
                    )
                } else {
                    Prim::Icon {
                        rect: FlowRect::new(pad, title_y + 3.0, 16.0, 16.0),
                        icon: IconPaint::named("AttachmentIcon"),
                        color: self.palette.icon,
                    }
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
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        if !inline {
            const FILE_ICON_SIZE: f32 = 40.0;
            let (x, y) = if square {
                (pad, pad)
            } else {
                (
                    (card_w - pad - FILE_ICON_SIZE).max(pad),
                    (card_h - FILE_ICON_SIZE) / 2.0,
                )
            };
            body.prims.push(attachment_file_icon(
                name,
                mime_type,
                FlowRect::new(x, y, FILE_ICON_SIZE, FILE_ICON_SIZE),
                self.palette.icon,
                self.window.scale_factor(),
            ));
        }
        schedule_dropped_polychrome_svgs(self.window);
        self.push_caption(block_id, &mut body, caption);
        body
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Arc;

    use blocksuite_playground_doc::read::{
        BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText,
    };
    use ui::{AppContext, Application, Direction, HeadlessPlatform, RenderImage, WindowOptions};

    use crate::{
        block_flow::{BlockFlow, FlowInput, FormFactor, ImageSlot, PdfPreviewPage, Prim},
        theme::PlaygroundTheme,
    };

    #[test]
    fn attachment_file_icons_use_extension_mime_and_generic_fallback() {
        use super::{FlowRect, attachment_file_icon, attachment_icon_svg};
        use ui_tokens::file_icons::{FILE_ICON_NONE, FILE_ICON_PDF, FILE_ICON_PNG, FILE_ICON_ZIP};

        for (name, mime, expected) in [
            ("report.PDF", "application/octet-stream", FILE_ICON_PDF),
            ("image.PNG", "application/pdf", FILE_ICON_PNG),
            ("bundle", "application/x-zip-compressed", FILE_ICON_ZIP),
            ("bundle.unknown", "application/zip", FILE_ICON_ZIP),
            ("unknown.ext", "application/octet-stream", FILE_ICON_NONE),
        ] {
            assert_eq!(attachment_icon_svg(name, mime), expected, "{name}");
            assert!(
                matches!(
                    attachment_file_icon(
                        name,
                        mime,
                        FlowRect::new(0.0, 0.0, 40.0, 40.0),
                        ui::black(),
                        1.0,
                    ),
                    Prim::Image { .. }
                ),
                "{name} should rasterize as a multicolor image"
            );
        }
    }

    #[test]
    fn attachment_file_icons_fill_their_box_in_device_pixels() {
        use super::{FlowRect, attachment_file_icon};

        for (side, scale_factor, pixels) in [
            (40.0, 1.0, 40),
            (40.0, 2.0, 80),
            (40.0, 3.0, 120),
            (24.0, 2.0, 48),
        ] {
            let rect = FlowRect::new(0.0, 0.0, side, side);
            let Prim::Image { image, .. } =
                attachment_file_icon("report.pdf", "", rect, ui::black(), scale_factor)
            else {
                panic!("{side} px at {scale_factor}x should rasterize as an image");
            };
            let size = image.size(0);
            assert_eq!(
                (size.width.0, size.height.0),
                (pixels, pixels),
                "{side} px at {scale_factor}x"
            );
        }
    }

    #[test]
    fn embedded_pdf_floating_buttons_emit_registered_icons_and_disabled_alpha() {
        let mut buf = image::RgbaImage::new(4, 4);
        for px in buf.pixels_mut() {
            *px = image::Rgba([255, 255, 255, 255]);
        }
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
        let snapshot = PageSnapshot {
            doc_id: "doc-pdf".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "root".into(),
                flavour: "affine:page".into(),
                version: None,
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                props: BTreeMap::new(),
                children: vec![BlockNode {
                    id: "note-1".into(),
                    flavour: "affine:note".into(),
                    version: None,
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: String::new(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![BlockNode {
                        id: "pdf-1".into(),
                        flavour: "affine:attachment".into(),
                        version: None,
                        content: BlockContent::Attachment {
                            name: "spec.pdf".into(),
                            size: 2048,
                            mime_type: "application/pdf".into(),
                            source_id: "blob-pdf".into(),
                            embed: true,
                            caption: String::new(),
                        },
                        props: BTreeMap::new(),
                        children: Vec::new(),
                    }],
                }],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let theme = PlaygroundTheme::Light;
        let palette = theme.palette();
        let disabled_ink = palette.text_secondary.opacity(0.35);
        let titles = BTreeMap::new();
        let images: HashMap<String, ImageSlot> = HashMap::new();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let mut flow = BlockFlow::new();
                for (page_index, expected_colors) in [
                    (0usize, [disabled_ink, palette.icon, palette.icon]),
                    (1usize, [palette.icon, disabled_ink, palette.icon]),
                ] {
                    let mut previews = HashMap::new();
                    previews.insert(
                        "pdf-1".to_string(),
                        PdfPreviewPage {
                            page_index,
                            page_count: 2,
                            image: Arc::clone(&image),
                            width_pt: 400.0,
                            height_pt: 300.0,
                        },
                    );
                    let input = FlowInput {
                        typography: Default::default(),
                        snapshot: &snapshot,
                        width: 720.0,
                        theme,
                        page_titles: &titles,
                        images: &images,
                        pdf_previews: Some(&previews),
                        doc_directory: None,
                        equation_draft: None,
                        env_rev: page_index as u64 + 1,
                        direction: Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: FormFactor::Desktop,
                        default_code_line_numbers: None,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    };
                    let laid = flow.layout(&input, window);
                    let blk = laid.block("pdf-1").expect("pdf attachment block");
                    let btn_icons: Vec<(&str, ui::Hsla)> = blk
                        .body
                        .prims
                        .iter()
                        .filter_map(|p| match p {
                            Prim::Icon { icon, color, .. }
                                if matches!(
                                    icon.key(),
                                    "ArrowUpSmallIcon" | "ArrowDownSmallIcon" | "CenterPeekIcon"
                                ) =>
                            {
                                Some((icon.key(), *color))
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        btn_icons,
                        vec![
                            ("ArrowUpSmallIcon", expected_colors[0]),
                            ("ArrowDownSmallIcon", expected_colors[1]),
                            ("CenterPeekIcon", expected_colors[2]),
                        ],
                        "page_index={page_index}"
                    );
                }
            })
            .expect("update window");
        });
    }

    #[test]
    fn embedded_pdf_footer_never_overlaps_across_narrow_and_wide_widths() {
        let mut buf = image::RgbaImage::new(4, 4);
        for px in buf.pixels_mut() {
            *px = image::Rgba([255, 255, 255, 255]);
        }
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
        let snapshot = PageSnapshot {
            doc_id: "doc-pdf-narrow".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "root".into(),
                flavour: "affine:page".into(),
                version: None,
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                props: BTreeMap::new(),
                children: vec![BlockNode {
                    id: "note-1".into(),
                    flavour: "affine:note".into(),
                    version: None,
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: String::new(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![BlockNode {
                        id: "pdf-1".into(),
                        flavour: "affine:attachment".into(),
                        version: None,
                        content: BlockContent::Attachment {
                            name: "quarterly-architecture-specification-2027-final.pdf".into(),
                            size: 2048,
                            mime_type: "application/pdf".into(),
                            source_id: "blob-pdf".into(),
                            embed: true,
                            caption: String::new(),
                        },
                        props: BTreeMap::new(),
                        children: Vec::new(),
                    }],
                }],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).expect("register fonts"));
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let titles = BTreeMap::new();
        let images: HashMap<String, ImageSlot> = HashMap::new();
        let mut previews = HashMap::new();
        previews.insert(
            "pdf-1".to_string(),
            PdfPreviewPage {
                page_index: 1023,
                page_count: 2048,
                image,
                width_pt: 400.0,
                height_pt: 300.0,
            },
        );

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let mut flow = BlockFlow::new();
                for with_preview in [true, false] {
                    for width in [20.0, 49.0, 80.0, 110.0, 140.0, 180.0, 220.0, 280.0, 640.0] {
                        let input = FlowInput {
                            typography: Default::default(),
                            snapshot: &snapshot,
                            width,
                            theme: PlaygroundTheme::Light,
                            page_titles: &titles,
                            images: &images,
                            pdf_previews: with_preview.then_some(&previews),
                            doc_directory: None,
                            equation_draft: None,
                            env_rev: if with_preview { 1 } else { 2 },
                            direction: Direction::Ltr,
                            locale: ui_i18n::Locale::En,
                            form_factor: FormFactor::Desktop,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        };
                        let laid = flow.layout(&input, window);
                        let blk = laid.block("pdf-1").expect("pdf block");
                        let footer_top = blk.body.height - 46.0;
                        let footer_icon = blk.body.prims.iter().find_map(|p| match p {
                            Prim::Icon { rect, icon, .. }
                                if rect.y >= footer_top && icon.key() == "AttachmentIcon" =>
                            {
                                Some(*rect)
                            }
                            _ => None,
                        });
                        if let Some(icon_rect) = footer_icon {
                            assert!(
                                icon_rect.x >= 0.0 && icon_rect.right() <= width - 12.0 + 0.5,
                                "width={width} preview={with_preview}: icon_rect={icon_rect:?} overflows"
                            );
                        }
                        let footer_texts: Vec<(f32, f32, String)> = blk
                            .body
                            .prims
                            .iter()
                            .filter_map(|p| match p {
                                Prim::Text { x, y, layout, .. } if *y >= footer_top => {
                                    let text: String = layout
                                        .pieces
                                        .iter()
                                        .map(|pc| pc.shaped.text.as_ref())
                                        .collect();
                                    Some((*x, *x + layout.content_width(), text))
                                }
                                _ => None,
                            })
                            .collect();
                        for &(left, right, _) in &footer_texts {
                            assert!(
                                left >= 0.0,
                                "width={width} preview={with_preview}: text left={left} < 0"
                            );
                            if let Some(icon_rect) = footer_icon {
                                assert!(
                                    left >= icon_rect.right(),
                                    "width={width} preview={with_preview}: text left={left} overlaps icon right={}",
                                    icon_rect.right()
                                );
                            }
                            assert!(
                                right <= width - 12.0 + 0.5,
                                "width={width} preview={with_preview}: text right={right} overflows card width={width}"
                            );
                        }
                        if footer_texts.len() == 2 {
                            let (_, title_right, _) = &footer_texts[0];
                            let (page_left, _, _) = &footer_texts[1];
                            assert!(
                                title_right + 12.0 - 0.5 <= *page_left,
                                "width={width} preview={with_preview}: title_right={title_right} violates 12px gap before page_left={page_left}"
                            );
                        }
                        if width >= 140.0 {
                            let expected_page = if with_preview { "1024 / 2048" } else { "- / -" };
                            assert!(
                                footer_texts.iter().any(|(_, _, text)| text == expected_page),
                                "width={width} preview={with_preview}: expected page label {expected_page:?} in {footer_texts:?}"
                            );
                        }
                    }
                }
            })
            .expect("update window");
        });
    }
}

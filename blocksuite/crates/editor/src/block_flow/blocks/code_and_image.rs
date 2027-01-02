use std::rc::Rc;

use crate::{
    i18n::Key,
    theme::{FONT_CODE, FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::*;

impl FlowPass<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::block_flow) fn code_body(
        &mut self,
        block_id: &str,
        language: &str,
        wrap: bool,
        explicit_line_number: Option<bool>,
        collapsed: bool,
        text: &str,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        const CODE_COLLAPSED_LINES: usize = 8;
        const COLLAPSED_SCROLLBAR_PADDING: f32 = 8.0;
        let (pad_y, pad_x) = code_padding_for_form_factor(self.input.form_factor);
        let font_size = TYPOGRAPHY.font_base_px
            * self
                .input
                .typography
                .as_ref()
                .map_or(1.0, EditorTypography::scale)
            - 3.0;
        let line_height = font_size + 8.0;
        let code_style = InlineStyle::new(FONT_CODE, font_size, 400.0, self.palette.text_primary);
        let number_style =
            InlineStyle::new(FONT_SANS, font_size, 400.0, self.palette.text_secondary);
        let show_line_numbers = explicit_line_number.unwrap_or_else(|| {
            resolve_code_line_number_default(
                self.input.default_code_line_numbers,
                self.input.form_factor,
            )
        });
        let code_x = if show_line_numbers {
            pad_x + CODE_GUTTER
        } else {
            pad_x
        };
        let code_width = (width - code_x - pad_x).max(1.0);

        let is_collapsed_cut = collapsed && text.split('\n').nth(CODE_COLLAPSED_LINES).is_some();

        let code_baseline = baseline_in_line(line_height, &shape(self.window, "Ag", &code_style));
        let mut empty_shaped: Option<ui::ShapedLine> = None;
        let mut line_scratch = inline::CodeLineScratch::default();
        let highlighted_lines = crate::highlight::highlight_block_cached(block_id, language, text);
        let theme_mode = self.input.theme.mode();
        let limit = collapsed
            .then_some(CODE_COLLAPSED_LINES)
            .unwrap_or(usize::MAX);
        let est_lines = highlighted_lines.len().min(limit);
        let prims_per_line = if show_line_numbers { 2 } else { 1 };
        let fade_prims = if is_collapsed_cut { 10 } else { 0 };
        let mut prims = Vec::with_capacity(1 + est_lines * prims_per_line + fade_prims);
        prims.push(Prim::Quad {
            rect: FlowRect::new(0.0, 0.0, width, 0.0),
            fill: Some(self.palette.code_background),
            border: None,
            radius: CODE_RADIUS,
            dashed: false,
        });
        let mut y = pad_y;
        let mut code_pieces = Vec::with_capacity(est_lines);
        let mut line_offset = 0;
        let mut source_offset = 0;
        let mut widest_line = 0.0_f32;
        for (index, line) in text.split('\n').take(limit).enumerate() {
            let hl_spans = highlighted_lines
                .get(index)
                .map(|hl| hl.spans.as_slice())
                .unwrap_or(&[]);
            let layout = Rc::new(inline::layout_highlighted_code_line_with_scratch(
                line,
                &code_style,
                hl_spans,
                theme_mode,
                if wrap { code_width } else { f32::MAX },
                line_height,
                code_baseline,
                self.window,
                &mut line_scratch,
            ));
            if show_line_numbers {
                // Line numbers sit on the baseline of the code they count.
                let number = Rc::new(inline::layout_code_line_number(
                    index + 1,
                    &number_style,
                    line_height,
                    code_baseline,
                    self.window,
                ));
                prims.push(Prim::Text {
                    x: pad_x,
                    y,
                    layout: number,
                    clip: None,
                });
            }
            let height = layout.height();
            // Empty lines have a caret stop at x=0 even when no glyph was shaped.
            if layout.pieces.is_empty() {
                let shaped = empty_shaped
                    .get_or_insert_with(|| shape(self.window, "", &code_style))
                    .clone();
                code_pieces.push(InlinePiece {
                    line: line_offset,
                    x: 0.0,
                    visible_width: 0.0,
                    baseline_shift: 0.0,
                    shaped,
                    source_start: source_offset,
                    source_len: 0,
                });
            }
            for piece in &layout.pieces {
                code_pieces.push(InlinePiece {
                    line: line_offset + piece.line,
                    source_start: source_offset + piece.source_start,
                    ..piece.clone()
                });
            }
            line_offset += layout.line_count;
            source_offset += layout.laid_out_utf16_end() + 1;
            widest_line = widest_line.max(layout.content_width());
            prims.push(if wrap {
                Prim::Text {
                    x: code_x,
                    y,
                    layout,
                    clip: None,
                }
            } else {
                // Unwrapped lines stop at the block's padding edge and scroll sideways.
                Prim::CodeLine {
                    x: code_x,
                    y,
                    layout,
                    clip: FlowRect::new(code_x, y, code_width, height),
                }
            });
            y += height;
        }
        let max_scroll_x = (widest_line - code_width).max(0.0).ceil();
        let code_scroll = (!wrap && max_scroll_x > 0.0).then(|| CodeScroll {
            area: FlowRect::new(code_x, pad_y, code_width, y - pad_y),
            max_x: max_scroll_x,
            initial_x: 0.0,
        });
        let bottom_padding = if is_collapsed_cut {
            code_scroll.map_or(0.0, |_| COLLAPSED_SCROLLBAR_PADDING)
        } else {
            pad_y
        };
        let height = y + bottom_padding;

        if let Some(Prim::Quad { rect, .. }) = prims.first_mut() {
            rect.h = height;
        }
        if is_collapsed_cut {
            // Fade the last 80 px of a collapsed code block to its background.
            const FADE_BANDS: usize = 10;
            let fade_h = 80.0_f32.min(height);
            let band_h = fade_h / FADE_BANDS as f32;
            for i in 0..FADE_BANDS {
                let t = (i + 1) as f32 / FADE_BANDS as f32;
                let by = (height - fade_h + i as f32 * band_h).max(0.0);
                let bh = (height - by).min(band_h + 0.75).max(0.0);
                prims.push(Prim::Quad {
                    rect: FlowRect::new(0.0, by, width, bh),
                    fill: Some(self.palette.code_background.opacity(t)),
                    border: None,
                    radius: if i + 1 == FADE_BANDS {
                        CODE_RADIUS
                    } else {
                        0.0
                    },
                    dashed: false,
                });
            }
        }

        let flow_layout = FlowTextLayout::Plain(Rc::new(InlineLayout {
            pieces: code_pieces,
            line_count: line_offset,
            line_height,
            width: code_width,
            baseline: code_baseline,
            align: InlineAlign::Left,
        }));
        let plain = flow_layout.shared_plain(text);
        let mut body = BlockBody {
            kind: FlowKind::Code,
            deleted_embed_card: false,
            width,
            height,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain,
            prims,
            text: Some(FlowText {
                x: code_x,
                y: pad_y,
                layout: flow_layout,
                plain_utf16_len: crate::inline_input::utf16_len(text),
            }),
            prefix: None,
            code_scroll,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(block_id, &mut body, caption);
        body
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::block_flow) fn image_body(
        &mut self,
        block_id: &str,
        source_id: &str,
        image_width: Option<f64>,
        image_height: Option<f64>,
        text_align: Option<BlockAlign>,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        let (image_width, image_height) = match self.image_resize_preview {
            Some((id, pw, ph)) if id == block_id => (Some(f64::from(pw)), Some(f64::from(ph))),
            _ => (image_width, image_height),
        };
        let align_x = |item_w: f32| -> f32 {
            match text_align.unwrap_or(BlockAlign::Center) {
                BlockAlign::Left => 0.0,
                BlockAlign::Right => (width - item_w).max(0.0),
                BlockAlign::Center => ((width - item_w) / 2.0).floor().max(0.0),
            }
        };
        let slot = self.input.images.get(source_id);
        let natural = slot.and_then(ImageSlot::natural_size);
        let mut prims = Vec::new();
        let plain;
        let (w, h);
        match slot {
            Some(ImageSlot::Ready(image)) => {
                (w, h) = image_box_size(image_width, image_height, natural, width);
                let x = align_x(w);
                plain = ui::SharedString::from(caption);
                prims.push(Prim::Image {
                    rect: FlowRect::new(x, 0.0, w, h),
                    image: image.clone(),
                    clip: None,
                });
            }
            Some(ImageSlot::Unavailable) => {
                // Match Web `image-block-fallback.ts`: full-width compact error card (78px tall),
                // no raw `sourceId` hash exposed.
                w = width;
                h = 78.0;
                let msg = Key::EditorImageLoadingFailed.t(self.input.locale);
                plain = ui::SharedString::new_static(msg);
                prims.push(Prim::Quad {
                    rect: FlowRect::new(0.0, 0.0, w, h),
                    fill: Some(self.palette.background_secondary),
                    border: Some(self.palette.border),
                    radius: 8.0,
                    dashed: false,
                });
                let icon_color = self
                    .input
                    .theme
                    .css_var("--affine-error-color")
                    .unwrap_or(self.palette.text_secondary);
                let pad_x = 16.0;
                let icon_size = 16.0;
                let icon_y = ((h - icon_size) / 2.0).floor();
                prims.push(Prim::Icon {
                    rect: FlowRect::new(pad_x, icon_y, icon_size, icon_size),
                    icon: IconPaint::named("WarningIcon"),
                    color: icon_color,
                });
                let text_x = pad_x + icon_size + 8.0;
                let inner = (w - text_x - pad_x).max(1.0);
                let style = InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_sm_px,
                    500.0,
                    self.palette.text_secondary,
                );
                let line_h = 22.0;
                let shaped = truncate_to_width(self.window, msg, &style, inner);
                let layout =
                    self.plain_inline(&shaped.text, style, inner, line_h, InlineAlign::Left);
                prims.push(Prim::Text {
                    x: text_x,
                    y: ((h - line_h) / 2.0).floor(),
                    layout,
                    clip: None,
                });
            }
            None | Some(ImageSlot::Loading(_)) => {
                // The placeholder takes the box that the image gets, so the pixels replace it in
                // place when the header gave the size.
                (w, h) = image_box_size(image_width, image_height, natural, width);
                let x = align_x(w);
                let locale = self.input.locale;
                let wordings = [
                    Key::EditorImageLoading.t(locale),
                    Key::EditorCommonLoading.t(locale),
                ];
                let status = wordings[0];
                plain = ui::SharedString::new_static(status);
                prims.push(Prim::Quad {
                    rect: FlowRect::new(x, 0.0, w, h),
                    fill: Some(self.palette.background_secondary),
                    border: Some(self.palette.border),
                    radius: 8.0,
                    dashed: false,
                });
                let inner = (w - 24.0).max(1.0);
                let status_style = InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_sm_px,
                    500.0,
                    self.palette.text_secondary,
                );
                let fitting = wordings
                    .iter()
                    .find(|wording| {
                        f32::from(shape(self.window, wording, &status_style).width()) <= inner
                    })
                    .unwrap_or(&status);
                let line_h = 22.0;
                let y = ((h - line_h) / 2.0).floor().max(0.0);
                let shaped = truncate_to_width(self.window, fitting, &status_style, inner);
                let layout = self.plain_inline(
                    &shaped.text,
                    status_style,
                    inner,
                    line_h,
                    InlineAlign::Center,
                );
                prims.push(Prim::Text {
                    x: x + 12.0,
                    y,
                    layout,
                    clip: None,
                });
            }
        }
        let _ = source_id;

        let mut body = BlockBody {
            kind: FlowKind::Image,
            deleted_embed_card: false,
            width,
            height: h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain,
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(block_id, &mut body, caption);
        body
    }
}

/// Box of an image block, in whole pixels: the document size first, then the document width with
/// the natural aspect ratio, then the natural size, else 480 × 270. A box wider than `width`
/// narrows to it and keeps its ratio. Non-finite, non-positive, or overflowing dimensions fall
/// back safely to finite positive pixel sizes.
fn image_box_size(
    doc_width: Option<f64>,
    doc_height: Option<f64>,
    natural: Option<(u32, u32)>,
    width: f32,
) -> (f32, f32) {
    const DEFAULT_SIZE: (f64, f64) = (480.0, 270.0);
    let doc_w = doc_width.filter(|v| v.is_finite() && *v > 0.0);
    let doc_h = doc_height.filter(|v| v.is_finite() && *v > 0.0);
    let natural = natural.filter(|&(nw, nh)| nw > 0 && nh > 0);
    let clamp_width = (width.is_finite() && width >= 0.0).then_some(f64::from(width));

    let fit = |(mut w, mut h): (f64, f64)| -> Option<(f32, f32)> {
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return None;
        }
        if let Some(max_w) = clamp_width
            && w > max_w
        {
            h *= max_w / w;
            w = max_w;
        }
        let (wf, hf) = (w as f32, h as f32);
        if !wf.is_finite() || !hf.is_finite() {
            return None;
        }
        Some((wf.round().max(1.0), hf.round().max(1.0)))
    };

    let raw = match (doc_w, doc_h, natural) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((nw, nh))) => (w, w * (f64::from(nh) / f64::from(nw))),
        (_, _, Some((nw, nh))) => (f64::from(nw), f64::from(nh)),
        _ => DEFAULT_SIZE,
    };
    fit(raw)
        .or_else(|| natural.and_then(|(nw, nh)| fit((f64::from(nw), f64::from(nh)))))
        .or_else(|| fit(DEFAULT_SIZE))
        .unwrap_or((1.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::image_box_size;

    #[test]
    fn image_box_size_guards_non_finite_non_positive_and_overflow_inputs() {
        let cases: [(
            &str,
            Option<f64>,
            Option<f64>,
            Option<(u32, u32)>,
            f32,
            (f32, f32),
        ); 18] = [
            (
                "doc_both_normal",
                Some(300.0),
                Some(120.0),
                Some((640, 400)),
                450.0,
                (300.0, 120.0),
            ),
            (
                "doc_w_with_natural",
                Some(300.0),
                None,
                Some((640, 400)),
                450.0,
                (300.0, 188.0),
            ),
            (
                "natural_clamped",
                None,
                None,
                Some((1600, 900)),
                450.0,
                (450.0, 253.0),
            ),
            ("default_clamped", None, None, None, 450.0, (450.0, 253.0)),
            (
                "doc_w_nan",
                Some(f64::NAN),
                Some(100.0),
                Some((640, 400)),
                450.0,
                (450.0, 281.0),
            ),
            (
                "doc_h_inf",
                Some(200.0),
                Some(f64::INFINITY),
                Some((640, 400)),
                450.0,
                (200.0, 125.0),
            ),
            (
                "doc_both_inf",
                Some(f64::INFINITY),
                Some(f64::INFINITY),
                None,
                450.0,
                (450.0, 253.0),
            ),
            (
                "doc_neg_inf",
                Some(f64::NEG_INFINITY),
                Some(100.0),
                None,
                450.0,
                (450.0, 253.0),
            ),
            (
                "doc_zero_and_neg",
                Some(0.0),
                Some(-10.0),
                None,
                450.0,
                (450.0, 253.0),
            ),
            (
                "doc_h_f32_overflow",
                Some(10.0),
                Some(1e308),
                None,
                450.0,
                (450.0, 253.0),
            ),
            (
                "doc_both_huge_ratio_one",
                Some(1e308),
                Some(1e308),
                None,
                450.0,
                (450.0, 450.0),
            ),
            (
                "doc_w_huge_aspect_f32_overflow",
                Some(1e38),
                None,
                Some((1, 1000)),
                450.0,
                (450.0, 450_000.0),
            ),
            (
                "doc_w_max_aspect_f64_overflow",
                Some(1e308),
                None,
                Some((1, u32::MAX)),
                450.0,
                (1.0, u32::MAX as f32),
            ),
            (
                "natural_zero_width",
                Some(200.0),
                None,
                Some((0, 400)),
                450.0,
                (450.0, 253.0),
            ),
            (
                "natural_zero_height",
                None,
                None,
                Some((400, 0)),
                450.0,
                (450.0, 253.0),
            ),
            (
                "container_width_nan",
                Some(200.0),
                Some(100.0),
                None,
                f32::NAN,
                (200.0, 100.0),
            ),
            (
                "container_width_inf",
                Some(1e308),
                Some(1e308),
                None,
                f32::INFINITY,
                (480.0, 270.0),
            ),
            (
                "container_width_zero",
                Some(200.0),
                Some(100.0),
                None,
                0.0,
                (1.0, 1.0),
            ),
        ];
        for (label, doc_w, doc_h, natural, width, want) in cases {
            let got = image_box_size(doc_w, doc_h, natural, width);
            assert!(
                got.0.is_finite() && got.1.is_finite() && got.0 >= 1.0 && got.1 >= 1.0,
                "{label}: non-finite or non-positive result {got:?}"
            );
            assert_eq!(got, want, "{label}");
        }
    }
}

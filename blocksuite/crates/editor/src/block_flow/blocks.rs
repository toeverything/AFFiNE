use std::rc::Rc;

use blocksuite_playground_doc::{
    read::{RichText, TextAlign as BlockAlign},
    schema::{ListType, ParagraphType},
};

use crate::{
    i18n::Key,
    theme::{FONT_CODE, FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::*;

impl FlowPass<'_> {
    pub(super) fn paragraph_body(
        &mut self,
        kind: ParagraphType,
        text: &RichText,
        collapsed: bool,
        width: f32,
        align: BlockAlign,
    ) -> BlockBody {
        self.paragraph_body_with_history(kind, text, collapsed, width, align, None)
    }

    pub(super) fn paragraph_body_with_history(
        &mut self,
        kind: ParagraphType,
        text: &RichText,
        collapsed: bool,
        width: f32,
        align: BlockAlign,
        history: Option<(u64, Option<&BlockBody>)>,
    ) -> BlockBody {
        let spec = self.input.typography.as_ref().map_or_else(
            || paragraph_spec(kind),
            |typography| typography.paragraph_spec(kind),
        );
        let (pad_start, pad_top, pad_bottom) = match kind {
            ParagraphType::Quote => QUOTE_PADDING,
            _ => (0.0, 0.0, 0.0),
        };
        let text_x = match self.direction {
            ui::Direction::Ltr => pad_start,
            ui::Direction::Rtl => 0.0,
        };
        let ink = self
            .text_color_override
            .unwrap_or(self.palette.text_primary);
        let width_for_text = width - pad_start;
        let prepared = self.prepare_block_text(text, &spec, ink, align);
        let previous = history.and_then(|(_, body)| {
            let body = body?;
            let FlowTextLayout::Rich(layout) = &body.text.as_ref()?.layout else {
                return None;
            };
            (layout.lines().len() >= 2).then_some((body.plain.as_str(), layout.as_ref()))
        });
        let layout = if let (Some((environment, _)), Some((paragraph, style))) =
            (history, prepared.as_ref())
            && style.font_family.as_ref() == FONT_SANS
            && !previous.is_some_and(|(old, _)| text.plain.starts_with(old))
        {
            let previous = previous
                .filter(|(old, layout)| {
                    layout.wrap_key.is_some()
                        && layout.lines()[..layout.lines().len() - 1]
                            .iter()
                            .all(|line| {
                                old.as_bytes()
                                    .get((line.source_utf16.end as usize).saturating_sub(1))
                                    == Some(&b' ')
                            })
                })
                .map(|(old, layout)| {
                    let prefix = text
                        .plain
                        .bytes()
                        .zip(old.bytes())
                        .take_while(|(a, b)| a == b)
                        .count();
                    let suffix = text.plain.as_bytes()[prefix..]
                        .iter()
                        .rev()
                        .zip(old.as_bytes()[prefix..].iter().rev())
                        .take_while(|(a, b)| a == b)
                        .count();
                    (layout, prefix..old.len() - suffix)
                });
            FlowTextLayout::Rich(std::sync::Arc::new(paragraph.layout_after_edit(
                self.window.text_system(),
                style,
                width_for_text.max(1.0),
                (environment, &text.plain, previous),
            )))
        } else {
            self.layout_block_text(
                prepared.as_ref(),
                &text.plain,
                &spec,
                ink,
                width_for_text,
                align,
            )
        };
        let height = pad_top + layout.height() + pad_bottom;
        let is_quote = kind == ParagraphType::Quote;
        let prims = if !is_quote && !collapsed {
            Vec::new()
        } else {
            let mut prims = Vec::with_capacity(usize::from(is_quote) + usize::from(collapsed) + 1);
            if is_quote {
                let bar_x = mirror_x_in_width(0.0, QUOTE_BAR_WIDTH, width, self.direction);
                prims.push(Prim::Quad {
                    rect: FlowRect::new(
                        bar_x,
                        pad_top,
                        QUOTE_BAR_WIDTH,
                        height - pad_top - pad_bottom,
                    ),
                    fill: Some(self.palette.quote),
                    border: None,
                    radius: QUOTE_BAR_WIDTH / 2.0,
                    dashed: false,
                });
            }
            if collapsed {
                // A collapsed heading or paragraph with children hides its subtree; a marker in
                // the logical inline-start gutter, on its first line, makes the fold reachable.
                prims.push(Prim::Chevron {
                    rect: heading_marker_rect_for_direction(
                        spec.line_height,
                        width,
                        self.direction,
                    ),
                    collapsed: true,
                    color: self.palette.icon,
                });
            }
            prims.push(layout.prim(text_x, pad_top));
            prims
        };
        BlockBody {
            kind: FlowKind::Paragraph(kind),
            width,
            height,
            margin_top: spec.margin_top,
            margin_bottom: spec.margin_bottom,
            plain: text.plain.clone(),
            prims,
            text: Some(FlowText {
                x: text_x,
                y: pad_top,
                layout,
                plain_utf16_len: crate::inline_input::utf16_len(&text.plain),
            }),
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        }
    }

    pub(super) fn list_body(
        &mut self,
        kind: ListType,
        checked: bool,
        collapsed: bool,
        text: &RichText,
        numbered_index: u32,
        list_depth: usize,
        width: f32,
        align: BlockAlign,
    ) -> BlockBody {
        let typography = self.input.typography.as_ref();
        let spec = typography.map_or_else(
            || paragraph_spec(ParagraphType::Text),
            |typography| typography.paragraph_spec(ParagraphType::Text),
        );
        let scale = typography.map_or(1.0, EditorTypography::scale);
        let ink = if kind == ListType::Todo && checked {
            self.palette.text_secondary
        } else {
            self.text_color_override
                .unwrap_or(self.palette.text_primary)
        };
        let line_height = spec.line_height;
        let marker = self.palette.list_marker;
        let mut prims = Vec::with_capacity(2 + usize::from(collapsed && kind != ListType::Toggle));
        let mut prefix_span = LIST_PREFIX_WIDTH;
        let prefix;
        // Every prefix is placed against the first line of text, never the whole block.
        let prefix_height = match kind {
            ListType::Toggle => line_height,
            _ => LIST_PREFIX_WIDTH * scale,
        };
        let center_y = (prefix_height / 2.0).floor();

        match kind {
            ListType::Bulleted => {
                let (size, filled, radius) = match list_depth % 4 {
                    0 => (6.0, true, 3.0),
                    1 => (6.0, false, 3.0),
                    2 => (6.0, true, 1.0),
                    _ => (6.0, false, 1.0),
                };
                let origin = (LIST_PREFIX_WIDTH - size) / 2.0;
                let x = mirror_x_in_width(origin, size, width, self.direction);
                prefix = FlowRect::new(x, center_y - size / 2.0, size, size);
                prims.push(Prim::Quad {
                    rect: prefix,
                    fill: filled.then_some(marker),
                    border: (!filled).then_some(marker),
                    radius,
                    dashed: false,
                });
            }
            ListType::Numbered => {
                // The smaller number shares the baseline of the item's first line.
                let label = number_prefix(numbered_index, list_depth);
                let style = InlineStyle::new(
                    self.input.font_family(),
                    TYPOGRAPHY.font_sm_px * scale,
                    400.0,
                    marker,
                );
                let layout = Rc::new(layout_inline(
                    &label,
                    &style,
                    f32::MAX,
                    line_height,
                    InlineBaseline::At(spec.baseline),
                    InlineAlign::Left,
                    self.window,
                ));
                let label_width = layout.content_width().ceil();
                prefix_span = (2.0 + label_width.max(22.0)).max(LIST_PREFIX_WIDTH);
                let x = mirror_x_in_width(2.0, label_width, width, self.direction);
                prefix = FlowRect::new(x, 0.0, label_width, line_height);
                prims.push(Prim::Text {
                    x,
                    y: 0.0,
                    layout,
                    clip: None,
                });
            }
            ListType::Todo => {
                let (icon, color) = if checked {
                    ("CheckBoxCheckSolidIcon", self.palette.brand)
                } else {
                    ("CheckBoxUnIcon", self.palette.icon)
                };
                let x = mirror_x_in_width(0.0, 20.0, width, self.direction);
                prefix = FlowRect::new(x, center_y - 10.0, 20.0, 20.0);
                prims.push(Prim::Icon {
                    rect: prefix,
                    icon: IconPaint::named(icon),
                    color,
                });
            }
            ListType::Toggle => {
                let x = mirror_x_in_width(2.0, 20.0, width, self.direction);
                prefix = FlowRect::new(x, center_y - 10.0, 20.0, 20.0);
                prims.push(Prim::Chevron {
                    rect: prefix,
                    collapsed,
                    color: marker,
                });
            }
        }

        if collapsed && kind != ListType::Toggle {
            prims.push(Prim::Chevron {
                rect: heading_marker_rect_for_direction(line_height, width, self.direction),
                collapsed: true,
                color: self.palette.icon,
            });
        }
        // The prefix stays at the logical start edge; only the text box follows the alignment.
        let text_x = match self.direction {
            ui::Direction::Ltr => prefix_span,
            ui::Direction::Rtl => 0.0,
        };
        let layout = self.block_text(text, &spec, ink, width - prefix_span, align);
        let height = layout.height().max(prefix_height);
        prims.push(layout.prim(text_x, 0.0));
        BlockBody {
            kind: FlowKind::List(kind),
            width,
            height,
            margin_top: spec.margin_top,
            margin_bottom: spec.margin_bottom,
            plain: text.plain.clone(),
            prims,
            text: Some(FlowText {
                x: text_x,
                y: 0.0,
                layout,
                plain_utf16_len: crate::inline_input::utf16_len(&text.plain),
            }),
            prefix: Some(prefix),
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        }
    }

    pub(super) fn divider_body(&mut self, width: f32) -> BlockBody {
        BlockBody {
            kind: FlowKind::Divider,
            width,
            height: DIVIDER_HEIGHT,
            margin_top: TYPOGRAPHY.paragraph_space_px,
            margin_bottom: 0.0,
            plain: String::new(),
            prims: vec![Prim::Quad {
                rect: FlowRect::new(8.0, DIVIDER_HEIGHT / 2.0, (width - 16.0).max(0.0), 1.0),
                fill: Some(self.palette.divider),
                border: None,
                radius: 0.0,
                dashed: false,
            }],
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        }
    }

    /// Append a centered caption across the full block width (matching `0.27.5`
    /// `captioned-block-component.ts:47-62` + `block-caption.ts:30,37`).
    /// Emits a [`CaptionSlot`] whenever `caption` is non-empty or `block_id` is being edited in place.
    pub(super) fn push_caption(&self, block_id: &str, body: &mut BlockBody, caption: &str) {
        let draft = self.caption_draft.filter(|d| d.block_id == block_id);
        let (text, is_placeholder, color) = match draft {
            Some(draft) if draft.text.is_empty() => {
                let placeholder = Key::EditorCaptionPlaceholder.t(self.input.locale);
                (placeholder, true, self.palette.placeholder)
            }
            Some(draft) => (draft.text.as_str(), false, self.palette.icon),
            None if !caption.is_empty() => (caption, false, self.palette.icon),
            None => return,
        };
        let w = body.width.max(1.0);
        let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_sm_px, 400.0, color);
        let layout = self.plain_inline(text, style, w, 22.0, InlineAlign::Center);
        let y = body.height + CAPTION_GAP;
        let slot_h = layout.height().max(22.0);
        body.height = y + slot_h;
        body.caption_slot = Some(Box::new(super::CaptionSlot {
            rect: FlowRect::new(0.0, y, w, slot_h),
            text_origin: (0.0, y),
            layout: layout.clone(),
            is_placeholder,
        }));
        body.prims.push(Prim::Text {
            x: 0.0,
            y,
            layout,
            clip: None,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn code_body(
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
        let (pad_y, pad_x) = super::code_padding_for_form_factor(self.input.form_factor);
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
            super::resolve_code_line_number_default(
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
        let mut line_scratch = super::inline::CodeLineScratch::default();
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
            let layout = Rc::new(super::inline::layout_highlighted_code_line_with_scratch(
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
                let number = Rc::new(super::inline::layout_code_line_number(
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

        let mut body = BlockBody {
            kind: FlowKind::Code,
            width,
            height,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: text.to_string(),
            prims,
            text: Some(FlowText {
                x: code_x,
                y: pad_y,
                layout: FlowTextLayout::Plain(Rc::new(InlineLayout {
                    pieces: code_pieces,
                    line_count: line_offset,
                    line_height,
                    width: code_width,
                    baseline: code_baseline,
                    align: InlineAlign::Left,
                })),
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
    pub(super) fn image_body(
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
                plain = caption.to_string();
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
                plain = msg.to_string();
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
                plain = status.to_string();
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
/// narrows to it and keeps its ratio.
fn image_box_size(
    doc_width: Option<f64>,
    doc_height: Option<f64>,
    natural: Option<(u32, u32)>,
    width: f32,
) -> (f32, f32) {
    let (mut w, mut h) = match (doc_width, doc_height, natural) {
        (Some(w), Some(h), _) => (w as f32, h as f32),
        (Some(w), None, Some((nw, nh))) => (w as f32, w as f32 * nh as f32 / nw as f32),
        (_, _, Some((nw, nh))) => (nw as f32, nh as f32),
        _ => (480.0, 270.0),
    };
    if w > width && w > 0.0 {
        h *= width / w;
        w = width;
    }
    (w.round().max(1.0), h.round().max(1.0))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, RichText};
    use ui::{
        AppContext as _, Application, Bounds, Direction, HeadlessPlatform, WindowBounds,
        WindowOptions, point, px, size,
    };

    use crate::block_flow::{BlockFlow, FlowInput, FormFactor, Prim};
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    #[test]
    fn collapsed_code_body_streams_at_most_eight_lines_and_handles_edge_cases() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
            let _ = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    let cases: [(&str, &str, bool, bool, Option<bool>, usize, bool); 7] = [
                        ("empty_collapsed", "", true, false, Some(true), 1, false),
                        ("one_line_collapsed", "a", true, false, Some(true), 1, false),
                        (
                            "eight_lines_exact",
                            "1\n2\n3\n4\n5\n6\n7\n8",
                            true,
                            false,
                            Some(true),
                            8,
                            false,
                        ),
                        (
                            "eight_lines_trailing_nl_cuts",
                            "1\n2\n3\n4\n5\n6\n7\n8\n",
                            true,
                            false,
                            Some(true),
                            8,
                            true,
                        ),
                        (
                            "nine_lines_collapsed_cuts",
                            "1\n2\n3\n4\n5\n6\n7\n8\n9",
                            true,
                            false,
                            Some(false),
                            8,
                            true,
                        ),
                        (
                            "nine_lines_expanded",
                            "1\n2\n3\n4\n5\n6\n7\n8\n9",
                            false,
                            false,
                            Some(true),
                            9,
                            false,
                        ),
                        (
                            "wrapped_long_line_collapsed",
                            &"word ".repeat(80),
                            true,
                            true,
                            Some(true),
                            1,
                            false,
                        ),
                    ];
                    let titles = BTreeMap::new();
                    let images = HashMap::new();
                    for (label, code, collapsed, wrap, line_num, expected_min_lines, expect_fade) in
                        cases
                    {
                        let mut code_props = BTreeMap::new();
                        if collapsed {
                            code_props
                                .insert("prop:collapsed".into(), serde_json::Value::Bool(true));
                        }
                        if let Some(ln) = line_num {
                            code_props
                                .insert("prop:lineNumber".into(), serde_json::Value::Bool(ln));
                        }
                        let code_node = BlockNode {
                            id: format!("code-{label}"),
                            flavour: "affine:code".into(),
                            version: None,
                            content: BlockContent::Code {
                                language: "plain text".into(),
                                text: code.into(),
                                caption: String::new(),
                                wrap,
                            },
                            props: code_props,
                            children: Vec::new(),
                        };
                        let note = BlockNode {
                            id: "note".into(),
                            flavour: "affine:note".into(),
                            version: None,
                            content: BlockContent::Note {
                                display_mode:
                                    blocksuite_playground_doc::read::NoteDisplayMode::Both,
                                xywh: String::new(),
                                background: serde_json::Value::Null,
                                hidden: false,
                            },
                            props: BTreeMap::new(),
                            children: vec![code_node],
                        };
                        let root = BlockNode {
                            id: "root".into(),
                            flavour: "affine:page".into(),
                            version: None,
                            content: BlockContent::Page {
                                title: RichText::default(),
                            },
                            props: BTreeMap::new(),
                            children: vec![note],
                        };
                        let snap = PageSnapshot {
                            doc_id: "code-test".into(),
                            surface_ref_registration: Default::default(),
                            root: Some(root),
                            detached: Vec::new(),
                            lookup: Default::default(),
                        };
                        let mut flow = BlockFlow::new();
                        let input = FlowInput {
                            typography: Default::default(),
                            snapshot: &snap,
                            width: 480.0,
                            theme: PlaygroundTheme::Light,
                            page_titles: &titles,
                            images: &images,
                            pdf_previews: None,
                            doc_directory: None,
                            equation_draft: None,
                            env_rev: 0,
                            direction: Direction::Ltr,
                            locale: ui_i18n::Locale::En,
                            form_factor: FormFactor::Desktop,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        };
                        let laid = flow.layout(&input, window);
                        let blk = laid.block(&format!("code-{label}")).expect("code block");
                        let text = blk.body.text.as_ref().expect("code text");
                        if wrap {
                            assert!(
                                text.layout.line_count() > expected_min_lines,
                                "{label}: expected soft-wrapped lines"
                            );
                        } else {
                            assert_eq!(
                                text.layout.line_count(),
                                expected_min_lines,
                                "{label}: line count mismatch"
                            );
                        }
                        let quad_count = blk
                            .body
                            .prims
                            .iter()
                            .filter(|p| matches!(p, Prim::Quad { .. }))
                            .count();
                        // Base background quad (1) + optional 10 fade bands (80px) when cut.
                        assert_eq!(
                            quad_count,
                            if expect_fade { 11 } else { 1 },
                            "{label}: fade band quad count mismatch"
                        );
                    }
                    cx.new(|_| ui::Empty)
                },
            );
        });
        drop(app);
    }

    #[test]
    fn code_body_line_numbers_empty_lines_and_utf16_source_offsets_match_expected() {
        use crate::block_flow::{
            FlowTextLayout, InlineAlign, InlineBaseline, InlineStyle, layout_inline,
        };
        use crate::theme::{FONT_CODE, FONT_SANS, TYPOGRAPHY};

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
            let _ = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    let code = "\nlet emoji = \"🚀👨‍👩‍👧‍👦\";\n\n// 中文注释 with long wrapped suffix: alpha beta gamma delta epsilon zeta eta theta iota kappa\nlet end = 42;\n";
                    let lines: Vec<&str> = code.split('\n').collect();
                    let titles = BTreeMap::new();
                    let images = HashMap::new();

                    let theme = PlaygroundTheme::Light;
                    let palette = theme.palette();
                    let font_size = TYPOGRAPHY.font_base_px - 3.0;
                    let line_height = font_size + 8.0;
                    let code_style =
                        InlineStyle::new(FONT_CODE, font_size, 400.0, palette.text_primary);
                    let number_style =
                        InlineStyle::new(FONT_SANS, font_size, 400.0, palette.text_secondary);

                    for wrap in [false, true] {
                        let mut code_props = BTreeMap::new();
                        code_props.insert("prop:lineNumber".into(), serde_json::Value::Bool(true));
                        let code_node = BlockNode {
                            id: format!("code-wrap-{wrap}"),
                            flavour: "affine:code".into(),
                            version: None,
                            content: BlockContent::Code {
                                language: "rust".into(),
                                text: code.into(),
                                caption: String::new(),
                                wrap,
                            },
                            props: code_props,
                            children: Vec::new(),
                        };
                        let note = BlockNode {
                            id: "note".into(),
                            flavour: "affine:note".into(),
                            version: None,
                            content: BlockContent::Note {
                                display_mode:
                                    blocksuite_playground_doc::read::NoteDisplayMode::Both,
                                xywh: String::new(),
                                background: serde_json::Value::Null,
                                hidden: false,
                            },
                            props: BTreeMap::new(),
                            children: vec![code_node],
                        };
                        let root = BlockNode {
                            id: "root".into(),
                            flavour: "affine:page".into(),
                            version: None,
                            content: BlockContent::Page {
                                title: RichText::default(),
                            },
                            props: BTreeMap::new(),
                            children: vec![note],
                        };
                        let snap = PageSnapshot {
                            doc_id: "code-utf16-test".into(),
                            surface_ref_registration: Default::default(),
                            root: Some(root),
                            detached: Vec::new(),
                            lookup: Default::default(),
                        };
                        let mut flow = BlockFlow::new();
                        let input = FlowInput {
                            typography: Default::default(),
                            snapshot: &snap,
                            width: 360.0,
                            theme,
                            page_titles: &titles,
                            images: &images,
                            pdf_previews: None,
                            doc_directory: None,
                            equation_draft: None,
                            env_rev: 0,
                            direction: Direction::Ltr,
                            locale: ui_i18n::Locale::En,
                            form_factor: FormFactor::Desktop,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        };
                        let laid = flow.layout(&input, window);
                        let blk = laid
                            .block(&format!("code-wrap-{wrap}"))
                            .expect("code block");

                        // Slot 0 background quad matches final block height.
                        match blk.body.prims.first() {
                            Some(Prim::Quad { rect, .. }) => {
                                assert_eq!(rect.h, blk.body.height, "wrap={wrap}: quad height");
                            }
                            _ => panic!("wrap={wrap}: first prim must be background quad"),
                        }

                        // Line number prims sit at pad_x and match `layout_inline` bitwise.
                        let (_, pad_x) = super::super::code_padding_for_form_factor(FormFactor::Desktop);
                        let number_prims: Vec<_> = blk
                            .body
                            .prims
                            .iter()
                            .filter_map(|p| match p {
                                Prim::Text { x, layout, .. } if (*x - pad_x).abs() < 0.01 => {
                                    Some(layout)
                                }
                                _ => None,
                            })
                            .collect();
                        assert_eq!(number_prims.len(), lines.len(), "wrap={wrap}: line numbers");
                        for (idx, got_num) in number_prims.iter().enumerate() {
                            let expected_num = layout_inline(
                                &(idx + 1).to_string(),
                                &number_style,
                                f32::MAX,
                                line_height,
                                InlineBaseline::Of(&code_style),
                                InlineAlign::Left,
                                window,
                            );
                            assert_eq!(got_num.width, f32::MAX);
                            assert_eq!(got_num.baseline, expected_num.baseline);
                            assert_eq!(got_num.pieces.len(), 1);
                            assert_eq!(
                                got_num.pieces[0].baseline_shift,
                                expected_num.pieces[0].baseline_shift,
                                "wrap={wrap} line={}: baseline_shift",
                                idx + 1
                            );
                            assert_eq!(
                                got_num.pieces[0].shaped.text.as_ref(),
                                expected_num.pieces[0].shaped.text.as_ref()
                            );
                        }

                        // Verify every logical line's UTF-16 source_start and empty-line caret stops.
                        let FlowTextLayout::Plain(ref plain_layout) =
                            blk.body.text.as_ref().expect("code text").layout
                        else {
                            panic!("expected plain code layout");
                        };
                        let mut expected_offset = 0usize;
                        let mut piece_idx = 0usize;
                        for (line_idx, logical_line) in lines.iter().enumerate() {
                            let expected_len = logical_line.encode_utf16().count();
                            let first_piece =
                                &plain_layout.pieces[piece_idx];
                            assert_eq!(
                                first_piece.source_start, expected_offset,
                                "wrap={wrap} line={line_idx}: source_start"
                            );
                            if expected_len == 0 {
                                assert_eq!(first_piece.source_len, 0);
                                piece_idx += 1;
                            } else {
                                let mut covered = 0usize;
                                while covered < expected_len {
                                    let p = &plain_layout.pieces[piece_idx];
                                    assert_eq!(p.source_start, expected_offset + covered);
                                    covered += p.source_len;
                                    piece_idx += 1;
                                }
                                assert_eq!(covered, expected_len);
                            }
                            expected_offset += expected_len + 1;
                        }
                        assert_eq!(piece_idx, plain_layout.pieces.len());
                    }
                    cx.new(|_| ui::Empty)
                },
            );
        });
        drop(app);
    }

    #[test]
    fn plain_paragraph_omits_prims_allocation_while_quote_and_collapsed_keep_exact_prims() {
        use blocksuite_playground_doc::schema::ParagraphType;

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
            let _ = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    let para =
                        |id: &str, kind: ParagraphType, collapsed: bool, text: &str| BlockNode {
                            id: id.into(),
                            flavour: "affine:paragraph".into(),
                            version: None,
                            content: BlockContent::Paragraph {
                                kind,
                                text: RichText {
                                    plain: text.into(),
                                    delta: vec![y_octo::TextDeltaOp::Insert {
                                        insert: y_octo::TextInsert::Text(text.into()),
                                        format: None,
                                    }],
                                },
                                collapsed,
                                text_align: None,
                            },
                            props: BTreeMap::new(),
                            children: Vec::new(),
                        };
                    let note = BlockNode {
                        id: "note".into(),
                        flavour: "affine:note".into(),
                        version: None,
                        content: BlockContent::Note {
                            display_mode: blocksuite_playground_doc::read::NoteDisplayMode::Both,
                            xywh: String::new(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        props: BTreeMap::new(),
                        children: vec![
                            para("plain", ParagraphType::Text, false, "Plain paragraph"),
                            para("quote", ParagraphType::Quote, false, "Quoted text"),
                            para("folded", ParagraphType::H2, true, "Folded heading"),
                        ],
                    };
                    let root = BlockNode {
                        id: "root".into(),
                        flavour: "affine:page".into(),
                        version: None,
                        content: BlockContent::Page {
                            title: RichText::default(),
                        },
                        props: BTreeMap::new(),
                        children: vec![note],
                    };
                    let snapshot = PageSnapshot {
                        doc_id: "page".into(),
                        surface_ref_registration: Default::default(),
                        root: Some(root),
                        detached: Vec::new(),
                        lookup: Default::default(),
                    };
                    let pages = BTreeMap::new();
                    let images = HashMap::new();
                    let mut flow = BlockFlow::new();
                    let layout = flow.layout(
                        &FlowInput {
                            typography: None,
                            snapshot: &snapshot,
                            width: 752.0,
                            theme: PlaygroundTheme::Light,
                            page_titles: &pages,
                            images: &images,
                            pdf_previews: None,
                            doc_directory: None,
                            equation_draft: None,
                            env_rev: 0,
                            direction: Direction::Ltr,
                            locale: ui_i18n::Locale::En,
                            form_factor: FormFactor::Desktop,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        },
                        window,
                    );
                    let plain = layout.block("plain").expect("plain block");
                    assert!(plain.body.prims.is_empty());
                    assert_eq!(plain.body.prims.capacity(), 0);
                    assert_eq!(plain.body.prim_count(), 1);
                    assert_eq!((*plain.body).clone().into_prims().len(), 1);
                    assert_eq!(
                        crate::block_flow::display_sig::block_drawn_link_snapshot(&plain.body).1,
                        vec!["Plain paragraph".to_string()]
                    );

                    let quote = layout.block("quote").expect("quote block");
                    assert_eq!(quote.body.prims.len(), 2);
                    assert_eq!(quote.body.prims.capacity(), 2);

                    let folded = layout.block("folded").expect("folded block");
                    assert_eq!(folded.body.prims.len(), 2);
                    assert_eq!(folded.body.prims.capacity(), 2);
                    cx.new(|_| ui::Empty)
                },
            );
        });
        drop(app);
    }
}

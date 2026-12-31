mod code_and_image;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use blocksuite_playground_doc::{
    read::{RichText, TextAlign as BlockAlign},
    schema::{ListType, ParagraphType},
};

use crate::{
    i18n::Key,
    rich_text::{PreparedRichParagraph, RichParagraphStyle},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::*;

fn delta_matches_plain(delta: &[y_octo::TextDeltaOp], plain: &str) -> bool {
    let mut rest = plain;
    for op in delta {
        let y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(chunk),
            ..
        } = op
        else {
            return false;
        };
        let Some(tail) = rest.strip_prefix(chunk.as_str()) else {
            return false;
        };
        rest = tail;
    }
    rest.is_empty()
}

fn prepared_plain_utf16_len(
    prepared: Option<&(PreparedRichParagraph<'_>, RichParagraphStyle)>,
    text: &RichText,
) -> usize {
    if let Some((paragraph, _)) = prepared
        && delta_matches_plain(&text.delta, &text.plain)
    {
        return paragraph.index().utf16_len() as usize;
    }
    crate::inline_input::utf16_len(&text.plain)
}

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
        let plain_utf16_len = prepared_plain_utf16_len(prepared.as_ref(), text);
        let previous = history.and_then(|(_, body)| {
            let body = body?;
            let FlowTextLayout::Rich(layout) = &body.text.as_ref()?.layout else {
                return None;
            };
            (layout.lines().len() >= 2).then_some((body.plain.as_str(), layout.as_ref()))
        });
        let layout = match (history, prepared) {
            (Some((environment, _)), Some((paragraph, style)))
                if style.font_family.as_ref() == FONT_SANS
                    && !previous.is_some_and(|(old, _)| text.plain.starts_with(old)) =>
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
                let font = self.resolved_base_font(&paragraph, &style);
                FlowTextLayout::Rich(std::sync::Arc::new(paragraph.into_layout_after_edit(
                    self.window.text_system(),
                    &style,
                    width_for_text.max(1.0),
                    (environment, &text.plain, previous),
                    font,
                )))
            }
            (_, prepared) => {
                self.layout_block_text(prepared, &text.plain, &spec, ink, width_for_text, align)
            }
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
            plain: layout.shared_plain(&text.plain),
            prims,
            text: Some(FlowText {
                x: text_x,
                y: pad_top,
                layout,
                plain_utf16_len,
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
        let prepared = self.prepare_block_text(text, &spec, ink, align);
        let plain_utf16_len = prepared_plain_utf16_len(prepared.as_ref(), text);
        let layout = self.layout_block_text(
            prepared,
            &text.plain,
            &spec,
            ink,
            width - prefix_span,
            align,
        );
        let height = layout.height().max(prefix_height);
        prims.push(layout.prim(text_x, 0.0));
        BlockBody {
            kind: FlowKind::List(kind),
            width,
            height,
            margin_top: spec.margin_top,
            margin_bottom: spec.margin_bottom,
            plain: layout.shared_plain(&text.plain),
            prims,
            text: Some(FlowText {
                x: text_x,
                y: 0.0,
                layout,
                plain_utf16_len,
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
            plain: ui::SharedString::new_static(""),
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
}

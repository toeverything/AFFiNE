mod code_and_image;
pub(super) mod plain_cache;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use blocksuite_playground_doc::{
    read::{RichText, TextAlign as BlockAlign},
    schema::{ListType, ParagraphType},
};

use crate::{
    i18n::Key,
    rich_text::PreparedRichParagraph,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use plain_cache::PlainCacheLookup;

use super::*;

#[cfg(test)]
thread_local! {
    static PLAIN_PARAGRAPH_LAYOUT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn is_exact_single_plain_text_delta(text: &RichText) -> bool {
    matches!(
        text.delta.as_slice(),
        [y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(chunk),
            format: None,
        }] if chunk.as_str() == text.plain.as_str()
    )
}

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
    prepared: Option<&PreparedRichParagraph<'_>>,
    text: &RichText,
) -> usize {
    if let Some(paragraph) = prepared
        && delta_matches_plain(&text.delta, &text.plain)
    {
        return paragraph.index().utf16_len() as usize;
    }
    crate::inline_input::utf16_len(&text.plain)
}

fn all_wrapped_lines_end_with_space(text: &str, utf16_ends: impl IntoIterator<Item = u64>) -> bool {
    if text.is_ascii() {
        let bytes = text.as_bytes();
        return utf16_ends.into_iter().all(|utf16_end| {
            usize::try_from(utf16_end)
                .ok()
                .and_then(|end| end.checked_sub(1))
                .and_then(|idx| bytes.get(idx))
                == Some(&b' ')
        });
    }
    let mut chars = text.chars();
    let mut units = 0usize;
    let mut prev_end = 0usize;
    let mut last_was_space = false;
    for utf16_end in utf16_ends {
        let Ok(end) = usize::try_from(utf16_end) else {
            return false;
        };
        if end == 0 || end < prev_end {
            return false;
        }
        if end == prev_end {
            if !last_was_space {
                return false;
            }
            continue;
        }
        while units < end {
            let Some(ch) = chars.next() else {
                return false;
            };
            units += ch.len_utf16();
            last_was_space = ch == ' ';
        }
        if units != end || !last_was_space {
            return false;
        }
        prev_end = end;
    }
    true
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
        let cache_eligible = self.dirty.is_none()
            && kind == ParagraphType::Text
            && self.direction == ui::Direction::Ltr
            && !collapsed
            && self.text_preedit.is_none()
            && self.input.equation_draft.is_none()
            && self.caption_draft.is_none()
            && history.as_ref().is_none_or(|(_, body)| body.is_none())
            && !text.plain.is_empty()
            && is_exact_single_plain_text_delta(text);
        let text_system = self.window.text_system();
        let admit_info = if cache_eligible {
            let width_bits = width_for_text.to_bits();
            let font_cache_key_before = text_system.font_cache_key();
            let text_system_ptr = std::ptr::from_ref(text_system) as usize;
            let dpr = self.window.scale_factor();
            match self.resolved_fonts.lookup_plain_paragraph(
                self.input,
                self.container_text_style,
                dpr,
                &spec,
                ink,
                width_bits,
                align,
                font_cache_key_before,
                text_system_ptr,
                &text.plain,
            ) {
                Some((
                    PlainCacheLookup::Hit {
                        layout,
                        shared_plain,
                        plain_utf16_len,
                    },
                    _,
                )) => {
                    let layout = FlowTextLayout::Rich(layout);
                    let height = pad_top + layout.height() + pad_bottom;
                    return BlockBody {
                        kind: FlowKind::Paragraph(kind),
                        deleted_embed_card: false,
                        width,
                        height,
                        margin_top: spec.margin_top,
                        margin_bottom: spec.margin_bottom,
                        plain: shared_plain,
                        prims: Vec::new(),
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
                    };
                }
                Some((
                    PlainCacheLookup::Miss {
                        admit: true,
                        fingerprint,
                    },
                    bits,
                )) => Some((fingerprint, bits, font_cache_key_before)),
                _ => None,
            }
        } else {
            None
        };

        let prepared = self.prepare_block_text(text, &spec, ink, align);
        let plain_utf16_len = if cache_eligible && let Some((paragraph, _)) = prepared.as_ref() {
            paragraph.index().utf16_len() as usize
        } else {
            prepared_plain_utf16_len(prepared.as_ref().map(|(paragraph, _)| paragraph), text)
        };
        let previous = history.and_then(|(_, body)| {
            let body = body?;
            let FlowTextLayout::Rich(layout) = &body.text.as_ref()?.layout else {
                return None;
            };
            (layout.lines().len() >= 2).then_some((body.plain.as_str(), layout.as_ref()))
        });
        let (layout, publish_family) = match (history, prepared) {
            (Some((environment, _)), Some((paragraph, style)))
                if style.font_family.as_ref() == FONT_SANS
                    && !previous.is_some_and(|(old, _)| text.plain.starts_with(old)) =>
            {
                let can_publish =
                    admit_info.is_some() && paragraph.has_plain_span() && !style.gfx_per_delta_rtl;
                let publish_family = can_publish.then(|| style.font_family.clone());
                let previous = previous
                    .filter(|(old, layout)| {
                        layout.wrap_key.is_some()
                            && all_wrapped_lines_end_with_space(
                                old,
                                layout.lines()[..layout.lines().len() - 1]
                                    .iter()
                                    .map(|line| line.source_utf16.end),
                            )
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
                #[cfg(test)]
                if cache_eligible {
                    PLAIN_PARAGRAPH_LAYOUT_CALLS.with(|c| c.set(c.get() + 1));
                }
                let layout =
                    FlowTextLayout::Rich(std::sync::Arc::new(paragraph.into_layout_after_edit(
                        self.window.text_system(),
                        &style,
                        width_for_text.max(1.0),
                        (environment, &text.plain, previous),
                        font,
                    )));
                (layout, publish_family)
            }
            (_, Some((paragraph, style))) => {
                let can_publish =
                    admit_info.is_some() && paragraph.has_plain_span() && !style.gfx_per_delta_rtl;
                let publish_family = can_publish.then(|| style.font_family.clone());
                let font = self.resolved_base_font(&paragraph, &style);
                #[cfg(test)]
                if cache_eligible {
                    PLAIN_PARAGRAPH_LAYOUT_CALLS.with(|c| c.set(c.get() + 1));
                }
                let layout =
                    FlowTextLayout::Rich(std::sync::Arc::new(paragraph.into_layout_with_font(
                        self.window.text_system(),
                        &style,
                        width_for_text.max(1.0),
                        font,
                    )));
                (layout, publish_family)
            }
            (_, None) => (
                self.layout_block_text(None, &text.plain, &spec, ink, width_for_text, align),
                None,
            ),
        };
        let shared_plain = if let (
            Some((fingerprint, bits, font_cache_key_before)),
            Some(font_family),
            FlowTextLayout::Rich(rich),
        ) = (admit_info, publish_family, &layout)
            && rich.wrap_key.is_none()
            && rich.inline_decorations().is_empty()
            && rich.lines().len() <= 1
            && text_system.font_cache_key() == font_cache_key_before
            && let Some(shared_text) = rich.shared_full_text(&text.plain)
        {
            self.resolved_fonts.store_plain_paragraph(
                fingerprint,
                shared_text.clone(),
                font_family,
                bits,
                plain_utf16_len,
                std::sync::Arc::clone(rich),
            );
            Some(shared_text)
        } else {
            None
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
            deleted_embed_card: false,
            width,
            height,
            margin_top: spec.margin_top,
            margin_bottom: spec.margin_bottom,
            plain: shared_plain.unwrap_or_else(|| layout.shared_plain(&text.plain)),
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
        let plain_utf16_len =
            prepared_plain_utf16_len(prepared.as_ref().map(|(paragraph, _)| paragraph), text);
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
            deleted_embed_card: false,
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
            deleted_embed_card: false,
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

#[cfg(test)]
mod pass_plain_cache_tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, RichText};
    use ui::{
        AppContext as _, Application, Bounds, Direction, FontWeight, HeadlessPlatform,
        WindowBounds, WindowOptions, point, px, size,
    };

    use super::{
        BlockFlow, FlowInput, FormFactor, PLAIN_PARAGRAPH_LAYOUT_CALLS,
        plain_cache::{MAX_PLAIN_CACHE_ENTRIES, PlainCacheLookup},
    };
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    #[test]
    fn pass_plain_cache_two_strike_alternating_key_dimensions_and_guards() {
        use std::{collections::BTreeSet, rc::Rc, sync::Arc};

        use blocksuite_playground_doc::{
            read::TextAlign as BlockAlign,
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        use super::{EditorFontStyle, FlowTextLayout};
        use crate::rich_text::{CaretPosition, LaidOutRichParagraph, WrapAffinity};

        fn plain_rich_text(text: &str) -> RichText {
            RichText {
                plain: text.into(),
                delta: vec![y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(text.into()),
                    format: None,
                }],
            }
        }

        fn formatted_rich_text(text: &str) -> RichText {
            RichText {
                plain: text.into(),
                delta: vec![y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text(text.into()),
                    format: Some([("bold".into(), y_octo::Any::True)].into()),
                }],
            }
        }

        fn plain_paragraph_node(id: &str, text: &str, align: Option<BlockAlign>) -> BlockNode {
            BlockNode {
                id: id.into(),
                flavour: "affine:paragraph".into(),
                version: None,
                content: BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: plain_rich_text(text),
                    collapsed: false,
                    text_align: align,
                },
                props: BTreeMap::new(),
                children: Vec::new(),
            }
        }

        fn wrap_in_page(children: Vec<BlockNode>) -> PageSnapshot {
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
                children,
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
            PageSnapshot {
                doc_id: "pass-plain-cache-test".into(),
                surface_ref_registration: Default::default(),
                root: Some(root),
                detached: Vec::new(),
                lookup: Default::default(),
            }
        }

        fn rich_arc<'a>(
            layout: &'a super::FlowLayout,
            id: &str,
        ) -> (&'a Rc<super::BlockBody>, &'a Arc<LaidOutRichParagraph>) {
            let block = layout.block(id).expect("block");
            let FlowTextLayout::Rich(arc) = &block.body.text.as_ref().expect("text").layout else {
                panic!("{id}: expected rich layout");
            };
            (&block.body, arc)
        }

        fn make_input<'a>(
            snapshot: &'a PageSnapshot,
            titles: &'a BTreeMap<String, String>,
            images: &'a HashMap<String, super::ImageSlot>,
            width: f32,
        ) -> FlowInput<'a> {
            FlowInput {
                typography: None,
                snapshot,
                width,
                theme: PlaygroundTheme::Light,
                page_titles: titles,
                images,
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
            }
        }

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).expect("fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(800.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    let titles = BTreeMap::new();
                    let images = HashMap::new();

                    // 1. Two-strike admission: 1st lays out (seen), 2nd lays out (admitted),
                    // 3rd hits cache without increasing layout call count.
                    PLAIN_PARAGRAPH_LAYOUT_CALLS.with(|c| c.set(0));
                    let snapshot = wrap_in_page(vec![
                        plain_paragraph_node("a0", "Shared plain line", None),
                        plain_paragraph_node("a1", "Shared plain line", None),
                        plain_paragraph_node("a2", "Shared plain line", None),
                        plain_paragraph_node("b0", "Other plain text!", None),
                        plain_paragraph_node("eq0", "alpha-1", None),
                        plain_paragraph_node("eq1", "beta--2", None),
                        plain_paragraph_node("al0", "Aligned line", Some(BlockAlign::Left)),
                        plain_paragraph_node("al1", "Aligned line", Some(BlockAlign::Left)),
                        plain_paragraph_node("al2", "Aligned line", Some(BlockAlign::Center)),
                    ]);
                    let mut flow = BlockFlow::new();
                    let layout =
                        flow.layout(&make_input(&snapshot, &titles, &images, 600.0), window);
                    let (_, arc_a0) = rich_arc(&layout, "a0");
                    let (body_a1, arc_a1) = rich_arc(&layout, "a1");
                    let (body_a2, arc_a2) = rich_arc(&layout, "a2");
                    let (_, arc_b0) = rich_arc(&layout, "b0");
                    assert!(
                        !Arc::ptr_eq(arc_a0, arc_a1),
                        "1st occurrence only records seen; 2nd admits"
                    );
                    assert!(
                        Arc::ptr_eq(arc_a1, arc_a2),
                        "3rd occurrence must hit cache and share Arc"
                    );
                    assert!(
                        !Rc::ptr_eq(body_a1, body_a2),
                        "BlockBody Rc must stay distinct per block"
                    );
                    assert!(
                        !Arc::ptr_eq(arc_a2, arc_b0),
                        "different text must not share"
                    );
                    assert_eq!(
                        layout
                            .block("a2")
                            .expect("a2")
                            .body
                            .text
                            .as_ref()
                            .expect("t")
                            .plain_utf16_len,
                        "Shared plain line".encode_utf16().count(),
                        "cached hit must preserve plain_utf16_len"
                    );
                    let (_, arc_eq0) = rich_arc(&layout, "eq0");
                    let (_, arc_eq1) = rich_arc(&layout, "eq1");
                    assert!(!Arc::ptr_eq(arc_eq0, arc_eq1));
                    let (_, arc_al1) = rich_arc(&layout, "al1");
                    let (_, arc_al2) = rich_arc(&layout, "al2");
                    assert!(!Arc::ptr_eq(arc_al1, arc_al2), "different align must miss");
                    // 9 blocks total, only a2 hit => 8 layout calls.
                    assert_eq!(PLAIN_PARAGRAPH_LAYOUT_CALLS.with(|c| c.get()), 8);

                    // 2. Deterministic non-adjacent cache hits: A, A, B, B, C, C, A, B, C.
                    // Each string admits on its 2nd adjacent strike with any random seed,
                    // and the final non-adjacent A, B, C all hit with zero extra layout calls.
                    PLAIN_PARAGRAPH_LAYOUT_CALLS.with(|c| c.set(0));
                    let alt_snap = wrap_in_page(vec![
                        plain_paragraph_node("r1a", "Alternating alpha", None),
                        plain_paragraph_node("r2a", "Alternating alpha", None),
                        plain_paragraph_node("r1b", "Alternating beta", None),
                        plain_paragraph_node("r2b", "Alternating beta", None),
                        plain_paragraph_node("r1c", "Alternating gamma", None),
                        plain_paragraph_node("r2c", "Alternating gamma", None),
                        plain_paragraph_node("r3a", "Alternating alpha", None),
                        plain_paragraph_node("r3b", "Alternating beta", None),
                        plain_paragraph_node("r3c", "Alternating gamma", None),
                    ]);
                    let mut alt_flow = BlockFlow::new();
                    let alt_layout =
                        alt_flow.layout(&make_input(&alt_snap, &titles, &images, 600.0), window);
                    assert_eq!(
                        PLAIN_PARAGRAPH_LAYOUT_CALLS.with(|c| c.get()),
                        6,
                        "final non-adjacent A,B,C must add zero layout calls"
                    );
                    for (r1, r2, r3) in [
                        ("r1a", "r2a", "r3a"),
                        ("r1b", "r2b", "r3b"),
                        ("r1c", "r2c", "r3c"),
                    ] {
                        let (_, a1) = rich_arc(&alt_layout, r1);
                        let (_, a2) = rich_arc(&alt_layout, r2);
                        let (_, a3) = rich_arc(&alt_layout, r3);
                        assert!(!Arc::ptr_eq(a1, a2));
                        assert!(Arc::ptr_eq(a2, a3), "{r3} must share {r2}");
                    }

                    // 2b. Non-ASCII surrogate pair UTF-16 length on cache hit ("中😀" = 3 UTF-16 units).
                    let surrogate_snap = wrap_in_page(vec![
                        plain_paragraph_node("u0", "中😀", None),
                        plain_paragraph_node("u1", "中😀", None),
                        plain_paragraph_node("u2", "中😀", None),
                    ]);
                    let mut surrogate_flow = BlockFlow::new();
                    let surrogate_layout = surrogate_flow.layout(
                        &make_input(&surrogate_snap, &titles, &images, 600.0),
                        window,
                    );
                    let (_, u1) = rich_arc(&surrogate_layout, "u1");
                    let (_, u2) = rich_arc(&surrogate_layout, "u2");
                    assert!(
                        Arc::ptr_eq(u1, u2),
                        "3rd non-ASCII paragraph must hit cache"
                    );
                    assert_eq!(
                        surrogate_layout
                            .block("u2")
                            .expect("u2")
                            .body
                            .text
                            .as_ref()
                            .expect("t")
                            .plain_utf16_len,
                        3,
                        "cached hit must preserve UTF-16 surrogate pair length"
                    );

                    // 3. Unique paragraphs must not bloat cache (0 entries stored),
                    // and repeated distinct paragraphs stay bounded at MAX_PLAIN_CACHE_ENTRIES.
                    let empty_snap = wrap_in_page(Vec::new());
                    let mut unique_flow = BlockFlow::new();
                    let unique_inp = make_input(&empty_snap, &titles, &images, 600.0);
                    let unique_len = unique_flow.with_pass(
                        &unique_inp,
                        window,
                        None,
                        (0, BTreeSet::new()),
                        None,
                        |pass, _| {
                            for i in 0..64 {
                                let rt = plain_rich_text(&format!("unique-line-{i}"));
                                let _ = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &rt,
                                    false,
                                    600.0,
                                    BlockAlign::Left,
                                );
                            }
                            pass.resolved_fonts.cache.borrow().plain_cache_len()
                        },
                    );
                    assert_eq!(
                        unique_len, 0,
                        "1-strike unique lines must never enter cache"
                    );

                    let mut cap_flow = BlockFlow::new();
                    let cap_inp = make_input(&empty_snap, &titles, &images, 600.0);
                    let cap_len = cap_flow.with_pass(
                        &cap_inp,
                        window,
                        None,
                        (0, BTreeSet::new()),
                        None,
                        |pass, _| {
                            for i in 0..(MAX_PLAIN_CACHE_ENTRIES + 16) {
                                let rt = plain_rich_text(&format!("cap-{i}"));
                                for _ in 0..2 {
                                    let _ = pass.paragraph_body(
                                        ParagraphType::Text,
                                        &rt,
                                        false,
                                        600.0,
                                        BlockAlign::Left,
                                    );
                                }
                            }
                            pass.resolved_fonts.cache.borrow().plain_cache_len()
                        },
                    );
                    assert_eq!(cap_len, MAX_PLAIN_CACHE_ENTRIES);

                    // 4. Key dimension flip matrix: warm 2x, assert 3rd hits on control and misses
                    // when flipping width, color, font_generation, align, or any style bit.
                    let sample = plain_rich_text("Guard check line");
                    let run_triple = |mutate: &dyn Fn(
                        &mut super::FlowPass<'_>,
                        &mut f32,
                        &mut BlockAlign,
                    )|
                     -> bool {
                        let mut triple_flow = BlockFlow::new();
                        let inp = make_input(&empty_snap, &titles, &images, 600.0);
                        triple_flow.with_pass(
                            &inp,
                            window,
                            None,
                            (0, BTreeSet::new()),
                            None,
                            |pass, _| {
                                let _ = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &sample,
                                    false,
                                    600.0,
                                    BlockAlign::Left,
                                );
                                let second = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &sample,
                                    false,
                                    600.0,
                                    BlockAlign::Left,
                                );
                                let FlowTextLayout::Rich(arc1) =
                                    &second.text.as_ref().expect("text").layout
                                else {
                                    panic!("expected rich");
                                };
                                let arc1 = Arc::clone(arc1);
                                let mut width3 = 600.0;
                                let mut align3 = BlockAlign::Left;
                                mutate(pass, &mut width3, &mut align3);
                                let third = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &sample,
                                    false,
                                    width3,
                                    align3,
                                );
                                let FlowTextLayout::Rich(arc2) =
                                    &third.text.as_ref().expect("text").layout
                                else {
                                    panic!("expected rich");
                                };
                                Arc::ptr_eq(&arc1, arc2)
                            },
                        )
                    };
                    assert!(run_triple(&|_, _, _| {}), "control 3rd must share");
                    assert!(!run_triple(&|_, w, _| *w = 520.0), "width flip must miss");
                    assert!(
                        !run_triple(&|_, _, a| *a = BlockAlign::Right),
                        "align flip must miss"
                    );
                    assert!(
                        !run_triple(&|pass, _, _| {
                            pass.text_color_override = Some(ui::rgba(0x1122_33ff).into());
                        }),
                        "color flip must miss"
                    );
                    assert!(
                        !run_triple(&|pass, _, _| {
                            pass.window
                                .text_system()
                                .add_fonts(Vec::new())
                                .expect("bump");
                        }),
                        "font_generation flip must miss"
                    );

                    // Direct cache key matrix flipping every remaining dimension:
                    // text, font_family, font_size, bold (base_weight), italic (base_italic),
                    // line_height, baseline_offset, letter_spacing, theme, dpr,
                    // font_cache_key (system_id & generation), text_system_ptr.
                    let mut key_flow = BlockFlow::new();
                    let key_inp = make_input(&empty_snap, &titles, &images, 600.0);
                    key_flow.with_pass(
                        &key_inp,
                        window,
                        None,
                        (0, BTreeSet::new()),
                        None,
                        |pass, _| {
                            for _ in 0..2 {
                                let _ = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &sample,
                                    false,
                                    600.0,
                                    BlockAlign::Left,
                                );
                            }
                            let spec = super::paragraph_spec(ParagraphType::Text);
                            let base_style = {
                                let (_, style_ref) = pass
                                    .prepare_block_text(
                                        &sample,
                                        &spec,
                                        pass.palette.text_primary,
                                        BlockAlign::Left,
                                    )
                                    .expect("prepared");
                                style_ref.clone()
                            };
                            let ts = pass.window.text_system();
                            let base_fk = ts.font_cache_key();
                            let base_ptr = std::ptr::from_ref(ts) as usize;
                            let base_w = 600.0f32.to_bits();

                            let is_hit = |plain: &str,
                                          w: u32,
                                          a: BlockAlign,
                                          s: &crate::rich_text::RichParagraphStyle,
                                          fk: (u64, usize),
                                          ptr: usize| {
                                matches!(
                                    pass.resolved_fonts
                                        .cache
                                        .borrow_mut()
                                        .lookup_plain_with_style(plain, w, a, s, fk, ptr,),
                                    PlainCacheLookup::Hit { .. }
                                )
                            };
                            assert!(
                                is_hit(
                                    &sample.plain,
                                    base_w,
                                    BlockAlign::Left,
                                    &base_style,
                                    base_fk,
                                    base_ptr
                                ),
                                "exact key must hit"
                            );
                            assert!(
                                !is_hit(
                                    "Guard check linX",
                                    base_w,
                                    BlockAlign::Left,
                                    &base_style,
                                    base_fk,
                                    base_ptr
                                ),
                                "text flip must miss"
                            );
                            assert!(
                                !is_hit(
                                    &sample.plain,
                                    base_w,
                                    BlockAlign::Left,
                                    &base_style,
                                    (base_fk.0 + 1, base_fk.1),
                                    base_ptr
                                ),
                                "font_cache_key system_id flip must miss"
                            );
                            assert!(
                                !is_hit(
                                    &sample.plain,
                                    base_w,
                                    BlockAlign::Left,
                                    &base_style,
                                    (base_fk.0, base_fk.1 + 1),
                                    base_ptr
                                ),
                                "font_cache_key generation flip must miss"
                            );
                            assert!(
                                !is_hit(
                                    &sample.plain,
                                    base_w,
                                    BlockAlign::Left,
                                    &base_style,
                                    base_fk,
                                    base_ptr + 8
                                ),
                                "text_system_ptr flip must miss"
                            );

                            let style_mutators: [(
                                &str,
                                fn(&mut crate::rich_text::RichParagraphStyle),
                            ); 9] = [
                                ("font_family", |s| {
                                    s.font_family = EditorFontStyle::Serif.family().into();
                                }),
                                ("font_size", |s| s.font_size += 1.0),
                                ("base_weight_bold", |s| s.base_weight = FontWeight(700.0)),
                                ("base_italic", |s| s.base_italic = !s.base_italic),
                                ("line_height", |s| s.line_height += 2.0),
                                ("baseline_offset", |s| s.baseline_offset = Some(19.5)),
                                ("letter_spacing", |s| s.letter_spacing += 0.5),
                                ("dpr", |s| s.dpr += 1.0),
                                ("theme", |s| s.theme = PlaygroundTheme::Dark),
                            ];
                            for (name, mutate_style) in style_mutators {
                                let mut s = base_style.clone();
                                mutate_style(&mut s);
                                assert!(
                                    !is_hit(
                                        &sample.plain,
                                        base_w,
                                        BlockAlign::Left,
                                        &s,
                                        base_fk,
                                        base_ptr
                                    ),
                                    "{name} flip must miss"
                                );
                            }
                        },
                    );

                    // 5. Negative cases: empty, formatted delta, collapsed, preedit, multi-line/wrap_key.
                    let mut neg_flow = BlockFlow::new();
                    let neg_inp = make_input(&empty_snap, &titles, &images, 600.0);
                    neg_flow.with_pass(
                        &neg_inp,
                        window,
                        None,
                        (0, BTreeSet::new()),
                        None,
                        |pass, _| {
                            // Empty text must not cache.
                            let empty_rt = plain_rich_text("");
                            for _ in 0..3 {
                                let _ = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &empty_rt,
                                    false,
                                    600.0,
                                    BlockAlign::Left,
                                );
                            }
                            assert_eq!(pass.resolved_fonts.cache.borrow().plain_cache_len(), 0);

                            // Formatted delta must not cache or hit plain entry.
                            let bold_rt = formatted_rich_text("Guard check line");
                            for _ in 0..3 {
                                let _ = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &bold_rt,
                                    false,
                                    600.0,
                                    BlockAlign::Left,
                                );
                            }
                            assert_eq!(pass.resolved_fonts.cache.borrow().plain_cache_len(), 0);

                            // Collapsed paragraph must not cache.
                            for _ in 0..3 {
                                let _ = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &sample,
                                    true,
                                    600.0,
                                    BlockAlign::Left,
                                );
                            }
                            assert_eq!(pass.resolved_fonts.cache.borrow().plain_cache_len(), 0);

                            // Multi-line wrapped paragraph (with wrap_key via history) must not enter cache.
                            let long_rt = plain_rich_text(&"wrapping word ".repeat(30));
                            let b1 = pass.paragraph_body_with_history(
                                ParagraphType::Text,
                                &long_rt,
                                false,
                                180.0,
                                BlockAlign::Left,
                                Some((1, None)),
                            );
                            let b2 = pass.paragraph_body_with_history(
                                ParagraphType::Text,
                                &long_rt,
                                false,
                                180.0,
                                BlockAlign::Left,
                                Some((1, None)),
                            );
                            let b3 = pass.paragraph_body_with_history(
                                ParagraphType::Text,
                                &long_rt,
                                false,
                                180.0,
                                BlockAlign::Left,
                                Some((1, None)),
                            );
                            let FlowTextLayout::Rich(l2) = &b2.text.as_ref().expect("t").layout
                            else {
                                panic!("expected rich");
                            };
                            let FlowTextLayout::Rich(l3) = &b3.text.as_ref().expect("t").layout
                            else {
                                panic!("expected rich");
                            };
                            assert!(l2.lines().len() >= 2 && l2.wrap_key.is_some());
                            assert!(!Arc::ptr_eq(l2, l3), "wrapped/multi-line must not share");
                            assert_eq!(pass.resolved_fonts.cache.borrow().plain_cache_len(), 0);
                            let _ = b1;

                            // 5b. Warm-cache negative guards: warm plain text into cache (2x + hit),
                            // then check that same-text formatted, collapsed, and delta!=plain never
                            // reuse the warm cached Arc.
                            let _ = pass.paragraph_body(
                                ParagraphType::Text,
                                &sample,
                                false,
                                600.0,
                                BlockAlign::Left,
                            );
                            let warm2 = pass.paragraph_body(
                                ParagraphType::Text,
                                &sample,
                                false,
                                600.0,
                                BlockAlign::Left,
                            );
                            let warm3 = pass.paragraph_body(
                                ParagraphType::Text,
                                &sample,
                                false,
                                600.0,
                                BlockAlign::Left,
                            );
                            let FlowTextLayout::Rich(warm_arc2) =
                                &warm2.text.as_ref().expect("t").layout
                            else {
                                panic!("expected rich");
                            };
                            let FlowTextLayout::Rich(warm_arc3) =
                                &warm3.text.as_ref().expect("t").layout
                            else {
                                panic!("expected rich");
                            };
                            assert!(Arc::ptr_eq(warm_arc2, warm_arc3), "warm cache must hit");

                            let bold_body = pass.paragraph_body(
                                ParagraphType::Text,
                                &bold_rt,
                                false,
                                600.0,
                                BlockAlign::Left,
                            );
                            let FlowTextLayout::Rich(bold_arc) =
                                &bold_body.text.as_ref().expect("t").layout
                            else {
                                panic!("expected rich");
                            };
                            assert!(
                                !Arc::ptr_eq(warm_arc2, bold_arc),
                                "formatted delta must not reuse warm plain cache"
                            );

                            let collapsed_body = pass.paragraph_body(
                                ParagraphType::Text,
                                &sample,
                                true,
                                600.0,
                                BlockAlign::Left,
                            );
                            let FlowTextLayout::Rich(collapsed_arc) =
                                &collapsed_body.text.as_ref().expect("t").layout
                            else {
                                panic!("expected rich");
                            };
                            assert!(
                                !Arc::ptr_eq(warm_arc2, collapsed_arc),
                                "collapsed paragraph must not reuse warm plain cache"
                            );
                            assert!(
                                collapsed_body.prims.iter().any(|p| matches!(
                                    p,
                                    super::Prim::Chevron {
                                        collapsed: true,
                                        ..
                                    }
                                )),
                                "collapsed paragraph must emit collapse chevron"
                            );

                            let mismatched_rt = RichText {
                                plain: sample.plain.clone(),
                                delta: vec![y_octo::TextDeltaOp::Insert {
                                    insert: y_octo::TextInsert::Text("Different delta".into()),
                                    format: None,
                                }],
                            };
                            let mismatched_body = pass.paragraph_body(
                                ParagraphType::Text,
                                &mismatched_rt,
                                false,
                                600.0,
                                BlockAlign::Left,
                            );
                            let FlowTextLayout::Rich(mismatched_arc) =
                                &mismatched_body.text.as_ref().expect("t").layout
                            else {
                                panic!("expected rich");
                            };
                            assert!(
                                !Arc::ptr_eq(warm_arc2, mismatched_arc),
                                "delta != plain must not reuse warm plain cache"
                            );
                            assert_eq!(
                                mismatched_body.text.as_ref().expect("t").plain_utf16_len,
                                sample.plain.encode_utf16().count()
                            );
                        },
                    );

                    // Preedit active must not cache.
                    let preedit = super::TextPreedit {
                        block_id: "p0".into(),
                        text: plain_rich_text("Guard check line"),
                        hidden_blocks: Vec::new(),
                    };
                    let mut pre_flow = BlockFlow::new();
                    let pre_inp = make_input(&empty_snap, &titles, &images, 600.0);
                    let pre_len = pre_flow.with_pass(
                        &pre_inp,
                        window,
                        None,
                        (0, BTreeSet::new()),
                        Some(&preedit),
                        |pass, _| {
                            for _ in 0..3 {
                                let _ = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &sample,
                                    false,
                                    600.0,
                                    BlockAlign::Left,
                                );
                            }
                            pass.resolved_fonts.cache.borrow().plain_cache_len()
                        },
                    );
                    assert_eq!(pre_len, 0, "active preedit must not populate plain cache");

                    // 6. Edit middle shared paragraph + undo preserves caret geometry and layout.
                    let mut doc = PageDocSession::new("edit-undo-share", 1).expect("doc");
                    doc.add_block(
                        "page",
                        BlockSpec::Page {
                            title: "Doc".into(),
                        },
                        None,
                        None,
                        0,
                    )
                    .expect("page");
                    doc.add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("page"),
                        None,
                        0,
                    )
                    .expect("note");
                    for id in ["p0", "p1", "p2", "p3"] {
                        doc.add_block(
                            id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Shared line".into(),
                            },
                            Some("note"),
                            None,
                            0,
                        )
                        .expect("paragraph");
                    }
                    doc.stop_capturing().expect("stop_capturing");
                    let snap0 = doc.read_page_snapshot().expect("snap0");
                    let mut edit_flow = BlockFlow::new();
                    let mut layout0 =
                        edit_flow.layout(&make_input(&snap0, &titles, &images, 600.0), window);
                    let (_, s1) = rich_arc(&layout0, "p1");
                    let (_, s2) = rich_arc(&layout0, "p2");
                    let (_, s3) = rich_arc(&layout0, "p3");
                    assert!(Arc::ptr_eq(s1, s2) && Arc::ptr_eq(s2, s3));

                    doc.splice_editable_text("p2", &[(6..6, " mid")], 1000)
                        .expect("splice");
                    doc.stop_capturing().expect("stop_capturing");
                    let snap1 = doc.read_page_snapshot().expect("snap1");
                    let dirty = BTreeSet::from(["p2".to_string()]);
                    let inp1 = make_input(&snap1, &titles, &images, 600.0);
                    edit_flow
                        .relayout_in_place(&mut layout0, &inp1, window, &dirty, true, None)
                        .expect("in-place relayout");
                    let (_, e1) = rich_arc(&layout0, "p1");
                    let (_, e2) = rich_arc(&layout0, "p2");
                    let (_, e3) = rich_arc(&layout0, "p3");
                    assert!(Arc::ptr_eq(e1, e3));
                    assert!(!Arc::ptr_eq(e1, e2));
                    assert_eq!(
                        layout0.block("p2").expect("p2").body.plain.as_str(),
                        "Shared mid line"
                    );

                    let cold1 = BlockFlow::new().layout(&inp1, window);
                    let (_, cold_e2) = rich_arc(&cold1, "p2");
                    let pos = CaretPosition {
                        utf16_offset: 10,
                        affinity: WrapAffinity::Downstream,
                    };
                    assert_eq!(e2.caret_line_and_x(pos), cold_e2.caret_line_and_x(pos));

                    assert!(doc.undo().expect("undo").is_some());
                    let snap2 = doc.read_page_snapshot().expect("snap2");
                    let inp2 = make_input(&snap2, &titles, &images, 600.0);
                    edit_flow
                        .relayout_in_place(&mut layout0, &inp2, window, &dirty, true, None)
                        .expect("undo in-place relayout");
                    assert_eq!(
                        layout0.block("p2").expect("p2").body.plain.as_str(),
                        "Shared line"
                    );
                    let cold2 = BlockFlow::new().layout(&inp2, window);
                    for id in ["p0", "p1", "p2", "p3"] {
                        let (_, got) = rich_arc(&layout0, id);
                        let (_, want) = rich_arc(&cold2, id);
                        let caret_pos = CaretPosition {
                            utf16_offset: 6,
                            affinity: WrapAffinity::Downstream,
                        };
                        assert_eq!(
                            got.caret_line_and_x(caret_pos),
                            want.caret_line_and_x(caret_pos)
                        );
                        assert_eq!(
                            layout0.block(id).expect("b").rect(),
                            cold2.block(id).expect("b").rect()
                        );
                    }
                    cx.new(|_| ui::Empty)
                },
            )
            .expect("open headless window");
        });
        drop(app);
    }

    #[test]
    fn line_ends_with_space_maps_utf16_offsets_across_multibyte_and_surrogate_text() {
        let single_cases: [(&str, &str, u64, bool); 10] = [
            ("ascii_space", "hello world", 6, true),
            ("ascii_non_space", "hello world", 5, false),
            ("ascii_zero_offset_with_leading_space", " hello", 0, false),
            ("cjk_space_after_char", "中 a b", 2, true),
            ("cjk_non_space_at_utf8_space_byte", "中 a123", 4, false),
            ("emoji_surrogate_space", "😀 a", 3, true),
            ("emoji_non_space_at_utf8_space_byte", "😀 a12", 5, false),
            ("emoji_mid_surrogate", "😀 a", 1, false),
            ("non_ascii_out_of_bounds", "😀 ", 10, false),
            ("u64_max_offset", "a ", u64::MAX, false),
        ];
        for (label, text, utf16_end, want) in single_cases {
            assert_eq!(
                super::all_wrapped_lines_end_with_space(text, [utf16_end]),
                want,
                "{label}"
            );
        }

        let multi_cases: [(&str, &str, &[u64], bool); 6] = [
            ("ascii_multi_line_spaces", "one two three", &[4, 8], true),
            ("cjk_multi_line_spaces", "中 文 测 试", &[2, 4, 6], true),
            ("emoji_multi_line_spaces", "😀 a 🚀 b", &[3, 5, 8], true),
            (
                "emoji_second_line_mid_surrogate",
                "😀 a 🚀 b",
                &[3, 6],
                false,
            ),
            ("non_monotonic_offsets_rejected", "中 文 测", &[4, 2], false),
            ("empty_line_list_is_true", "😀", &[], true),
        ];
        for (label, text, ends, want) in multi_cases {
            assert_eq!(
                super::all_wrapped_lines_end_with_space(text, ends.iter().copied()),
                want,
                "{label}"
            );
        }
    }
}

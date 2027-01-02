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
        let prepared = self.prepare_block_text(text, &spec, ink, align);
        let (has_slot, may_publish) = self.resolved_fonts.borrow().adjacent_plain_flags();
        let try_adjacent = self.dirty.is_none()
            && kind == ParagraphType::Text
            && self.direction == ui::Direction::Ltr
            && !collapsed
            && self.text_preedit.is_none()
            && self.input.equation_draft.is_none()
            && self.caption_draft.is_none()
            && history.as_ref().is_none_or(|(_, body)| body.is_none())
            && (has_slot || may_publish);
        let exact_single_plain_delta = try_adjacent && is_exact_single_plain_text_delta(text);
        let plain_utf16_len =
            if exact_single_plain_delta && let Some((paragraph, _)) = prepared.as_ref() {
                paragraph.index().utf16_len() as usize
            } else {
                prepared_plain_utf16_len(prepared.as_ref(), text)
            };
        let block_idx = self.blocks.len();
        let width_bits = width_for_text.to_bits();
        let text_system = self.window.text_system();
        let text_system_ptr = std::ptr::from_ref(text_system) as usize;
        let font_cache_key_before = if exact_single_plain_delta {
            Some(text_system.font_cache_key())
        } else {
            if has_slot {
                self.clear_adjacent_plain_paragraph_cache();
            }
            None
        };
        let cached_layout = if has_slot
            && let (Some(font_cache_key), Some((paragraph, style))) =
                (font_cache_key_before, prepared.as_ref())
            && paragraph.has_plain_span()
            && !style.gfx_per_delta_rtl
        {
            self.resolved_fonts
                .borrow_mut()
                .take_adjacent_plain_paragraph(
                    block_idx,
                    &text.plain,
                    width_bits,
                    align,
                    style,
                    font_cache_key,
                    text_system_ptr,
                )
        } else {
            None
        };
        let (layout, shared_plain) = if let Some((cached, shared_text)) = cached_layout {
            (FlowTextLayout::Rich(cached), Some(shared_text))
        } else {
            let publish_allowed = may_publish && font_cache_key_before.is_some();
            let previous = history.and_then(|(_, body)| {
                let body = body?;
                let FlowTextLayout::Rich(layout) = &body.text.as_ref()?.layout else {
                    return None;
                };
                (layout.lines().len() >= 2).then_some((body.plain.as_str(), layout.as_ref()))
            });
            let (layout, post_style) = match (history, prepared) {
                (Some((environment, _)), Some((paragraph, style)))
                    if style.font_family.as_ref() == FONT_SANS
                        && !previous.is_some_and(|(old, _)| text.plain.starts_with(old)) =>
                {
                    let can_publish =
                        publish_allowed && paragraph.has_plain_span() && !style.gfx_per_delta_rtl;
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
                    let layout = FlowTextLayout::Rich(std::sync::Arc::new(
                        paragraph.into_layout_after_edit(
                            self.window.text_system(),
                            &style,
                            width_for_text.max(1.0),
                            (environment, &text.plain, previous),
                            font,
                        ),
                    ));
                    (layout, can_publish.then_some(style))
                }
                (_, Some((paragraph, style))) => {
                    let can_publish =
                        publish_allowed && paragraph.has_plain_span() && !style.gfx_per_delta_rtl;
                    let font = self.resolved_base_font(&paragraph, &style);
                    let layout =
                        FlowTextLayout::Rich(std::sync::Arc::new(paragraph.into_layout_with_font(
                            self.window.text_system(),
                            &style,
                            width_for_text.max(1.0),
                            font,
                        )));
                    (layout, can_publish.then_some(style))
                }
                (_, None) => (
                    self.layout_block_text(None, &text.plain, &spec, ink, width_for_text, align),
                    None,
                ),
            };
            let shared_plain =
                if let (Some(font_cache_key), Some(style), FlowTextLayout::Rich(rich)) =
                    (font_cache_key_before, post_style.as_ref(), &layout)
                    && rich.wrap_key.is_none()
                    && rich.inline_decorations().is_empty()
                    && text_system.font_cache_key() == font_cache_key
                    && let Some(shared_text) = rich.shared_full_text(&text.plain)
                {
                    self.resolved_fonts
                        .borrow_mut()
                        .store_adjacent_plain_paragraph(
                            block_idx.saturating_add(1),
                            shared_text.clone(),
                            width_bits,
                            align,
                            style,
                            font_cache_key,
                            text_system_ptr,
                            std::sync::Arc::clone(rich),
                        );
                    Some(shared_text)
                } else {
                    if has_slot {
                        self.clear_adjacent_plain_paragraph_cache();
                    }
                    None
                };
            (layout, shared_plain)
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

#[cfg(test)]
mod adjacent_plain_tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, RichText};
    use ui::{
        AppContext as _, Application, Bounds, Direction, HeadlessPlatform, WindowBounds,
        WindowOptions, point, px, size,
    };

    use super::{BlockFlow, FlowInput, FormFactor};
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    #[test]
    fn adjacent_plain_paragraphs_share_rich_layout_and_enforce_style_and_edit_guards() {
        use std::{collections::BTreeSet, rc::Rc, sync::Arc};

        use blocksuite_playground_doc::{
            read::TextAlign as BlockAlign,
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        use super::{ContainerTextStyle, EditorFontStyle, EditorTypography, FlowTextLayout};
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
                doc_id: "adjacent-share-test".into(),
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
            let _ = cx.open_window(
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

                    // 1. Adjacent identical A / A / B, equal-length distinct text, and different align.
                    let snapshot = wrap_in_page(vec![
                        plain_paragraph_node("a0", "Shared plain line", None),
                        plain_paragraph_node("a1", "Shared plain line", None),
                        plain_paragraph_node("b0", "Other plain text!", None),
                        plain_paragraph_node("eq0", "alpha-1", None),
                        plain_paragraph_node("eq1", "beta--2", None),
                        plain_paragraph_node("al0", "Aligned line", Some(BlockAlign::Left)),
                        plain_paragraph_node("al1", "Aligned line", Some(BlockAlign::Center)),
                    ]);
                    let mut flow = BlockFlow::new();
                    let layout =
                        flow.layout(&make_input(&snapshot, &titles, &images, 600.0), window);
                    let (body_a0, arc_a0) = rich_arc(&layout, "a0");
                    let (body_a1, arc_a1) = rich_arc(&layout, "a1");
                    let (_, arc_b0) = rich_arc(&layout, "b0");
                    assert!(Arc::ptr_eq(arc_a0, arc_a1), "adjacent identical must share");
                    assert!(
                        !Rc::ptr_eq(body_a0, body_a1),
                        "BlockBody Rc must stay distinct per block"
                    );
                    assert!(
                        !Arc::ptr_eq(arc_a1, arc_b0),
                        "different text must not share"
                    );
                    let (_, arc_eq0) = rich_arc(&layout, "eq0");
                    let (_, arc_eq1) = rich_arc(&layout, "eq1");
                    assert!(
                        !Arc::ptr_eq(arc_eq0, arc_eq1),
                        "equal-length different text must not share"
                    );
                    let (_, arc_al0) = rich_arc(&layout, "al0");
                    let (_, arc_al1) = rich_arc(&layout, "al1");
                    assert!(
                        !Arc::ptr_eq(arc_al0, arc_al1),
                        "different alignment must not share"
                    );

                    // 2. Same text with width, color, font family, and font_generation changes.
                    let empty_snap = wrap_in_page(Vec::new());
                    let sample = plain_rich_text("Guard check line");
                    let run_pair = |mutate: &dyn Fn(&mut super::FlowPass<'_>, &mut f32)| -> bool {
                        let mut pair_flow = BlockFlow::new();
                        let inp = make_input(&empty_snap, &titles, &images, 600.0);
                        pair_flow.with_pass(
                            &inp,
                            window,
                            None,
                            (0, BTreeSet::new()),
                            None,
                            |pass, _| {
                                let first = Rc::new(pass.paragraph_body(
                                    ParagraphType::Text,
                                    &sample,
                                    false,
                                    600.0,
                                    BlockAlign::Left,
                                ));
                                let FlowTextLayout::Rich(arc0) =
                                    &first.text.as_ref().expect("text").layout
                                else {
                                    panic!("expected rich");
                                };
                                let arc0 = Arc::clone(arc0);
                                pass.blocks.push(super::FlowBlock {
                                    block_id: "p0".into(),
                                    is_title_block: false,
                                    x: 0.0,
                                    y: 0.0,
                                    has_gutter_chevron: false,
                                    args: super::BodyArgs {
                                        width: 600.0,
                                        list_depth: 0,
                                        align: BlockAlign::Left,
                                    },
                                    body: first,
                                });
                                let mut width2 = 600.0;
                                mutate(pass, &mut width2);
                                let second = pass.paragraph_body(
                                    ParagraphType::Text,
                                    &sample,
                                    false,
                                    width2,
                                    BlockAlign::Left,
                                );
                                let FlowTextLayout::Rich(arc1) =
                                    &second.text.as_ref().expect("text").layout
                                else {
                                    panic!("expected rich");
                                };
                                Arc::ptr_eq(&arc0, arc1)
                            },
                        )
                    };
                    assert!(run_pair(&|_, _| {}), "control pair must share");
                    assert!(!run_pair(&|_, w| *w = 520.0), "width change must not share");
                    assert!(
                        !run_pair(&|pass, _| {
                            pass.text_color_override = Some(ui::rgba(0x1122_33ff).into());
                        }),
                        "color change must not share"
                    );
                    assert!(
                        !run_pair(&|pass, _| {
                            pass.window
                                .text_system()
                                .add_fonts(Vec::new())
                                .expect("bump");
                        }),
                        "font generation change must not share"
                    );

                    // Font family change must not share.
                    let mut font_flow = BlockFlow::new();
                    let inp_sans = make_input(&empty_snap, &titles, &images, 600.0);
                    let shared_across_font = font_flow.with_pass(
                        &inp_sans,
                        window,
                        None,
                        (0, BTreeSet::new()),
                        None,
                        |pass, _| {
                            let first = Rc::new(pass.paragraph_body(
                                ParagraphType::Text,
                                &sample,
                                false,
                                600.0,
                                BlockAlign::Left,
                            ));
                            pass.blocks.push(super::FlowBlock {
                                block_id: "p0".into(),
                                is_title_block: false,
                                x: 0.0,
                                y: 0.0,
                                has_gutter_chevron: false,
                                args: super::BodyArgs {
                                    width: 600.0,
                                    list_depth: 0,
                                    align: BlockAlign::Left,
                                },
                                body: first,
                            });
                            let spec = super::paragraph_spec(ParagraphType::Text);
                            let (_, mut style) = pass
                                .prepare_block_text(
                                    &sample,
                                    &spec,
                                    pass.palette.text_primary,
                                    BlockAlign::Left,
                                )
                                .expect("prepared");
                            let ts = pass.window.text_system();
                            let font_key = ts.font_cache_key();
                            let ts_ptr = std::ptr::from_ref(ts) as usize;
                            style.font_family = EditorFontStyle::Serif.family().into();
                            pass.resolved_fonts
                                .borrow_mut()
                                .take_adjacent_plain_paragraph(
                                    1,
                                    &sample.plain,
                                    600.0f32.to_bits(),
                                    BlockAlign::Left,
                                    &style,
                                    font_key,
                                    ts_ptr,
                                )
                                .is_some()
                        },
                    );
                    assert!(!shared_across_font, "font family change must not share");
                    let _ = (ContainerTextStyle::default(), EditorTypography::default());

                    // 3. Edit middle shared paragraph + undo preserves caret geometry and layout.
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
                    for id in ["p0", "p1", "p2"] {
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
                    let (_, s0) = rich_arc(&layout0, "p0");
                    let (_, s1) = rich_arc(&layout0, "p1");
                    let (_, s2) = rich_arc(&layout0, "p2");
                    assert!(Arc::ptr_eq(s0, s1) && Arc::ptr_eq(s1, s2));

                    doc.splice_editable_text("p1", &[(6..6, " mid")], 1000)
                        .expect("splice");
                    doc.stop_capturing().expect("stop_capturing");
                    let snap1 = doc.read_page_snapshot().expect("snap1");
                    let dirty = BTreeSet::from(["p1".to_string()]);
                    let inp1 = make_input(&snap1, &titles, &images, 600.0);
                    edit_flow
                        .relayout_in_place(&mut layout0, &inp1, window, &dirty, true, None)
                        .expect("in-place relayout");
                    let (_, e0) = rich_arc(&layout0, "p0");
                    let (_, e1) = rich_arc(&layout0, "p1");
                    let (_, e2) = rich_arc(&layout0, "p2");
                    assert!(Arc::ptr_eq(e0, e2));
                    assert!(!Arc::ptr_eq(e0, e1));
                    assert_eq!(
                        layout0.block("p1").expect("p1").body.plain.as_str(),
                        "Shared mid line"
                    );

                    let cold1 = BlockFlow::new().layout(&inp1, window);
                    let (_, cold_e1) = rich_arc(&cold1, "p1");
                    let pos = CaretPosition {
                        utf16_offset: 10,
                        affinity: WrapAffinity::Downstream,
                    };
                    assert_eq!(e1.caret_line_and_x(pos), cold_e1.caret_line_and_x(pos));

                    assert!(doc.undo().expect("undo").is_some());
                    let snap2 = doc.read_page_snapshot().expect("snap2");
                    let inp2 = make_input(&snap2, &titles, &images, 600.0);
                    edit_flow
                        .relayout_in_place(&mut layout0, &inp2, window, &dirty, true, None)
                        .expect("undo in-place relayout");
                    assert_eq!(
                        layout0.block("p1").expect("p1").body.plain.as_str(),
                        "Shared line"
                    );
                    let cold2 = BlockFlow::new().layout(&inp2, window);
                    for id in ["p0", "p1", "p2"] {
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
            );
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

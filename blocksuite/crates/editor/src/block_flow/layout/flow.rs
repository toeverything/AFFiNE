use std::rc::Rc;

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, RichText, TextAlign as BlockAlign, active_transcription_child,
};
use ui::Hsla;

use super::*;

impl<'a> FlowPass<'a> {
    pub(super) fn take_layout(&mut self) -> FlowLayout {
        debug_assert!(self.blocks.windows(2).all(|w| w[0].y <= w[1].y));
        // The pass checks each value it adds to `y`. The stored blocks show the rest.
        let exact_int_y = self.exact_int_y
            && is_exact_f32_int(self.y)
            && self.blocks.iter().all(|b| {
                is_exact_f32_int(b.y)
                    && is_exact_f32_int(b.body.height)
                    && is_exact_f32_int(b.body.margin_top)
                    && is_exact_f32_int(b.body.margin_bottom)
            });
        let mut lookup = FlowLookup::default();
        lookup.set_exact_int_y(exact_int_y);
        lookup.set_has_callout(self.has_callout);
        lookup.set_folded_ids(std::mem::take(&mut self.folded_ids));
        FlowLayout {
            blocks: std::mem::take(&mut self.blocks),
            width: self.input.width,
            height: self.y,
            direction: self.direction,
            stats: self.stats,
            lookup,
        }
    }

    /// Place `nodes` as siblings at `x` within `max_right`, collapsing margins with `inherited_align`.
    pub(super) fn flow(
        &mut self,
        nodes: &[BlockNode],
        x: f32,
        max_right: f32,
        list_depth: usize,
        inherited_align: BlockAlign,
        env: FlowEnvironment,
    ) {
        let mut collapsed_heading: Option<u8> = None;
        for (idx, node) in nodes.iter().enumerate() {
            if self
                .text_preedit
                .is_some_and(|preedit| preedit.is_hidden(&node.id))
            {
                self.clear_adjacent_plain_paragraph_cache();
                continue;
            }
            if let Some(level) = collapsed_heading {
                match node.heading_level() {
                    Some(next) if next <= level => collapsed_heading = None,
                    _ => {
                        self.clear_adjacent_plain_paragraph_cache();
                        continue;
                    }
                }
            }
            if node.is_edgeless_only() {
                self.clear_adjacent_plain_paragraph_cache();
                continue;
            }
            if let BlockContent::Transcription(_) = node.content {
                self.clear_adjacent_plain_paragraph_cache();
                self.flow_transcription(
                    &node.children,
                    x,
                    max_right,
                    list_depth,
                    inherited_align,
                    env,
                );
                self.clear_adjacent_plain_paragraph_cache();
                continue;
            }

            let width = (max_right - x).max(0.0);
            let block_x = match self.direction {
                ui::Direction::Ltr => x,
                ui::Direction::Rtl => (self.input.width - max_right).max(0.0),
            };
            let align = match &node.content {
                BlockContent::Paragraph { text_align, .. }
                | BlockContent::List { text_align, .. } => text_align.unwrap_or(inherited_align),
                _ => inherited_align,
            };
            let args = BodyArgs {
                width,
                list_depth: u16::try_from(list_depth).unwrap_or(u16::MAX),
                align,
            };
            let may_publish = self.dirty.is_none()
                && matches!(
                    (&node.content, nodes.get(idx + 1).map(|next| &next.content)),
                    (
                        BlockContent::Paragraph {
                            kind: blocksuite_playground_doc::schema::ParagraphType::Text,
                            text: current,
                            ..
                        },
                        Some(BlockContent::Paragraph {
                            kind: blocksuite_playground_doc::schema::ParagraphType::Text,
                            text: next,
                            ..
                        }),
                    ) if current.plain == next.plain
                );
            self.resolved_fonts
                .borrow_mut()
                .set_adjacent_plain_publish_hint(may_publish);
            let body = match self.reuse_clean_body(&node.id) {
                Some(cached) => {
                    self.clear_adjacent_plain_paragraph_cache();
                    cached
                }
                None => self.body_for(node, args, env),
            };
            let (margin_top, height, margin_bottom, kind) =
                (body.margin_top, body.height, body.margin_bottom, body.kind);
            // Check the raw height here: a callout later stores its wrapped height instead.
            self.exact_int_y &= is_exact_f32_int(margin_top)
                && is_exact_f32_int(height)
                && is_exact_f32_int(margin_bottom)
                && is_exact_f32_int(self.y);
            let gap = self
                .pending_margin
                .map_or(margin_top, |previous| previous.max(margin_top));
            self.y += gap;
            let block_idx = self.blocks.len();
            let block_top = self.y;
            let is_callout = matches!(node.content, BlockContent::Callout { .. });
            let callout_has_own_text = matches!(
                &node.content,
                BlockContent::Callout { text, .. } if !text.plain.trim().is_empty()
            );
            let next_sibling = nodes[idx + 1..].iter().find(|n| {
                !n.is_edgeless_only()
                    && !self
                        .text_preedit
                        .is_some_and(|preedit| preedit.is_hidden(&n.id))
            });
            if matches!(kind, FlowKind::EmbedLinkedDoc | FlowKind::EmbedSyncedDoc) {
                self.has_embedded_doc = true;
            }
            if is_callout {
                self.has_callout = true;
            }
            self.blocks.push(FlowBlock {
                block_id: node.id.clone(),
                is_title_block: false,
                x: block_x,
                y: self.y,
                has_gutter_chevron: node_has_gutter_chevron(kind, node, next_sibling),
                args,
                body,
            });
            self.y += height;
            self.pending_margin = Some(margin_bottom);

            let folded = self.folded(node);
            if folded {
                self.folded_ids.insert(node.id.clone());
            }
            let (shows_children, child_depth) = match &node.content {
                BlockContent::List { .. } => (!folded, list_depth + 1),
                BlockContent::Database(_) | BlockContent::Unknown(_) => (false, 0),
                BlockContent::Attachment { .. } => (!node.content.attachment_hides_children(), 0),
                _ => (!folded, 0),
            };
            if shows_children && !node.children.is_empty() {
                self.clear_adjacent_plain_paragraph_cache();
                if is_callout {
                    // Horizontal callout layout (`callout-block-styles.ts:11`, `padding: 5px 10px`):
                    // emoji sits at `(x + 10, block_top + 5)` and child content starts on the
                    // SAME row at `(x + 44, block_top + 5)` with width `width - 54`.
                    let pad_top = rich_blocks::CALLOUT_PAD_Y;
                    let pad_x = rich_blocks::CALLOUT_PAD_X;
                    let child_gap = if callout_has_child_gutter_chevron(&node.children) {
                        rich_blocks::CALLOUT_CHEVRON_GUTTER
                    } else {
                        rich_blocks::CALLOUT_CONTENT_GAP
                    };
                    let content_indent = pad_x + rich_blocks::CALLOUT_ICON_SLOT + child_gap;
                    let start_y = if callout_has_own_text {
                        self.y
                    } else {
                        block_top + pad_top
                    };
                    self.y = start_y;
                    self.pending_margin = None;
                    let child_start_idx = self.blocks.len();
                    let child_x = x + content_indent;
                    let child_max_right = (x + width - pad_x).max(child_x + 1.0);
                    self.flow(
                        &node.children,
                        child_x,
                        child_max_right,
                        child_depth,
                        align,
                        env,
                    );
                    // Suppress top margin of the first child so it aligns directly with the emoji.
                    if !callout_has_own_text
                        && let Some(first_child) = self.blocks.get(child_start_idx)
                    {
                        let shift_up = first_child.y - start_y;
                        if shift_up > 0.0 {
                            for child_blk in &mut self.blocks[child_start_idx..] {
                                child_blk.y -= shift_up;
                            }
                            self.y -= shift_up;
                        }
                    }
                    let content_bottom = self.blocks[child_start_idx..]
                        .iter()
                        .map(|b| b.rect().bottom())
                        .fold(start_y, f32::max);
                    let wrapped_h =
                        (content_bottom - block_top + pad_top).max(rich_blocks::CALLOUT_MIN_HEIGHT);
                    let mut wrapped = (*self.blocks[block_idx].body).clone();
                    wrapped.height = wrapped_h;
                    if let Some(Prim::Quad { rect, .. }) = wrapped.prims.first_mut() {
                        rect.h = wrapped_h;
                    }
                    self.blocks[block_idx].body = Rc::new(wrapped);
                    self.y = block_top + wrapped_h;
                    self.exact_int_y &= is_exact_f32_int(wrapped_h) && is_exact_f32_int(self.y);
                    self.pending_margin = Some(rich_blocks::CALLOUT_MARGIN_Y);
                } else if matches!(node.content, BlockContent::Attachment { .. }) {
                    // An embedded audio attachment renders only its last `affine:transcription`
                    // child inside its own box (`audio-attachment-block.ts:74-85`, `audio-block.tsx`).
                    if let Some(tr) = active_transcription_child(node) {
                        self.pending_margin = Some(0.0);
                        self.flow(
                            std::slice::from_ref(tr),
                            x,
                            max_right,
                            child_depth,
                            align,
                            env,
                        );
                        self.pending_margin =
                            Some(self.pending_margin.unwrap_or(0.0).max(margin_bottom));
                    }
                } else {
                    // The own row of the block has no bottom margin. The bottom margin of the
                    // last child collapses through the children container into the block margin.
                    self.pending_margin = Some(0.0);
                    self.flow(
                        &node.children,
                        x + CHILD_INDENT,
                        max_right,
                        child_depth,
                        align,
                        env,
                    );
                    self.pending_margin =
                        Some(self.pending_margin.unwrap_or(0.0).max(margin_bottom));
                }
                self.clear_adjacent_plain_paragraph_cache();
            }

            if folded && let Some(level) = node.heading_level() {
                collapsed_heading = Some(level);
            }
        }
    }

    pub(in crate::block_flow) fn plain_inline(
        &self,
        text: &str,
        style: InlineStyle,
        width: f32,
        line_height: f32,
        align: InlineAlign,
    ) -> Rc<InlineLayout> {
        Rc::new(layout_inline(
            text,
            &style,
            width,
            line_height,
            InlineBaseline::Of(&style),
            align,
            self.window,
        ))
    }

    /// Lay out rich text for a block with the shared paragraph engine (falling back to plain text).
    pub(in crate::block_flow) fn block_text(
        &self,
        text: &RichText,
        spec: &TextSpec,
        ink: Hsla,
        width: f32,
        align: BlockAlign,
    ) -> FlowTextLayout {
        let prepared = self.prepare_block_text(text, spec, ink, align);
        self.layout_block_text(prepared, &text.plain, spec, ink, width, align)
    }
}

use blocksuite_playground_doc::schema::ListType;
use ui::Direction;

use super::{
    BTreeSet, BlockAlign, BlockContent, BlockFlow, BlockNode, BodyArgs, CHILD_INDENT, FlowBlock,
    FlowEnvironment, FlowInput, FlowLayout, FlowStats, FormFactor, Rc, TextPreedit, Window,
    node_has_gutter_chevron,
    reuse::{
        is_splice_eligible_body_node, is_splice_eligible_kind, is_splice_eligible_node,
        top_level_node_align,
    },
};

#[cfg(test)]
thread_local! {
    static REPARENT_LAYOUT_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl BlockFlow {
    /// Update the two bodies and the margins where a leaf enters or leaves its parent.
    /// The leaf keeps its position in the layout's depth-first block order.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn relayout_reparent_splice(
        &mut self,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        window: &Window,
        note_id: &str,
        inner_id: &str,
        block_id: &str,
        inner_slot: usize,
        indented: bool,
        calendar_can_add: bool,
        text_preedit: Option<&TextPreedit>,
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        if self.has_embedded_doc
            || self.has_surface_ref_affected_by_note(note_id)
            || text_preedit.is_some()
            || input.equation_draft.is_some()
            || input.direction != previous.direction
            || input.width != previous.width
        {
            return Err((previous, 0));
        }
        let Some(note) = input.snapshot.root.as_ref().and_then(|root| {
            root.children
                .iter()
                .find(|node| node.id == note_id && node.is_page_visible_note())
        }) else {
            return Err((previous, 0));
        };
        let Some(inner) = note.children.get(inner_slot).filter(|node| {
            node.id == inner_id
                && is_splice_eligible_body_node(node, &self.local_collapsed, &self.local_expanded)
        }) else {
            return Err((previous, 0));
        };
        let siblings_after_inner = &note.children[inner_slot + 1..];
        let (block, children, after) = if indented {
            let Some((block, children)) = inner.children.split_last() else {
                return Err((previous, 0));
            };
            (block, children, siblings_after_inner)
        } else {
            let Some((block, after)) = siblings_after_inner.split_first() else {
                return Err((previous, 0));
            };
            (block, inner.children.as_slice(), after)
        };
        let eligible_leaf = |node: &BlockNode| {
            !previous.lookup.is_folded(&node.id)
                && is_splice_eligible_node(node, &self.local_collapsed, &self.local_expanded)
        };
        if block.id != block_id || !eligible_leaf(block) || !children.iter().all(eligible_leaf) {
            return Err((previous, 0));
        }
        let before = &note.children[..inner_slot];
        let prev_visible = before.iter().rev().find(|node| !node.is_edgeless_only());
        let next_visible = after.iter().find(|node| !node.is_edgeless_only());
        if [before.last(), after.first(), prev_visible, next_visible]
            .into_iter()
            .flatten()
            .any(|node| {
                matches!(
                    node.content,
                    BlockContent::List {
                        kind: ListType::Numbered,
                        ..
                    }
                )
            })
        {
            return Err((previous, 0));
        }

        let default_align = self
            .container_text_style
            .default_align
            .unwrap_or_else(|| input.start_align());
        let inner_args = reparent_body_args(input, inner, default_align, 0.0, 0);
        let nested_depth = u16::from(matches!(inner.content, BlockContent::List { .. }));
        let block_args = |node, nested| {
            if nested {
                reparent_body_args(input, node, inner_args.align, CHILD_INDENT, nested_depth)
            } else {
                reparent_body_args(input, node, default_align, 0.0, 0)
            }
        };
        let nested_x = if input.direction == Direction::Ltr {
            CHILD_INDENT
        } else {
            0.0
        };
        let Some(inner_idx) = previous.position(inner_id) else {
            return Err((previous, 0));
        };
        let block_idx = inner_idx + children.len() + 1;
        let Some(old_block) = previous.blocks.get(block_idx) else {
            return Err((previous, 0));
        };
        let cached = |flow_block: &FlowBlock, node: &BlockNode| {
            !flow_block.is_title_block
                && flow_block.block_id == node.id
                && self
                    .bodies
                    .get(node.id.as_str())
                    .is_some_and(|(_, body)| Rc::ptr_eq(body, &flow_block.body))
        };
        let old_inner = &previous.blocks[inner_idx];
        let prev_idx = block_idx - 1;
        let old_prev = &previous.blocks[prev_idx];
        if previous.lookup.is_folded(inner_id)
            || !cached(old_inner, inner)
            || old_inner.x != 0.0
            || old_inner.args != inner_args
            || !is_splice_eligible_kind(old_inner.body.kind)
            || !cached(old_block, block)
            || old_block.x != if indented { 0.0 } else { nested_x }
            || old_block.args != block_args(block, !indented)
            || !is_splice_eligible_kind(old_block.body.kind)
            || children.last().is_some_and(|child| {
                !cached(old_prev, child)
                    || old_prev.x != nested_x
                    || old_prev.args != block_args(child, true)
                    || !is_splice_eligible_kind(old_prev.body.kind)
            })
        {
            return Err((previous, 0));
        }

        let tail_start = block_idx + 1;
        let old_next = previous.blocks.get(tail_start);
        match (next_visible, old_next) {
            (Some(node), Some(old))
                if cached(old, node)
                    && old.x == 0.0
                    && old.args.width == inner_args.width
                    && old.args.list_depth == 0 => {}
            (None, None) => {}
            _ => return Err((previous, 0)),
        }
        let outer_prev_idx = prev_visible.and_then(|node| previous.position(&node.id));
        let mut layout = match Rc::try_unwrap(previous) {
            Ok(layout) => layout,
            Err(previous) => return Err((previous, 0)),
        };

        let args = block_args(block, indented);
        let dirty = BTreeSet::from([inner.id.clone(), block.id.clone()]);
        let phone_calendar_can_add = calendar_can_add && input.form_factor == FormFactor::Phone;
        let old_inner = &layout.blocks[inner_idx];
        let (bodies, stats) = self.with_pass(
            input,
            window,
            Some(&dirty),
            (0, BTreeSet::new()),
            None,
            |pass, env_fp| {
                let env = FlowEnvironment::new(env_fp, phone_calendar_can_add);
                let old_inner_cache = pass.previous.get(inner_id).cloned();
                let had_mention = pass.mention_blocks.contains(inner_id);
                let new_inner = pass.body_for(inner, inner_args, env);
                if new_inner.margin_top != old_inner.body.margin_top
                    || (!children.is_empty() && new_inner.height != old_inner.body.height)
                {
                    if let Some(entry) = old_inner_cache {
                        pass.previous
                            .insert(ui::SharedString::from(inner.id.as_str()), entry);
                    }
                    if had_mention {
                        pass.mention_blocks.insert(inner.id.clone());
                    } else {
                        pass.mention_blocks.remove(inner_id);
                    }
                    return (None, pass.stats);
                }
                let new_block = pass.body_for(block, args, env);
                (Some((new_inner, new_block)), pass.stats)
            },
        );
        let Some((new_inner, new_block)) = bodies else {
            return Err((Rc::new(layout), stats.laid_out));
        };

        let old_prev = &layout.blocks[prev_idx];
        let old_block = &layout.blocks[block_idx];
        let (prev_bottom, child_margin) = if children.is_empty() {
            (old_inner.y + new_inner.height, 0.0)
        } else {
            (
                old_prev.y + old_prev.body.height,
                old_prev.body.margin_bottom,
            )
        };
        let prev_margin = if indented {
            child_margin
        } else if children.is_empty() {
            new_inner.margin_bottom
        } else {
            child_margin.max(new_inner.margin_bottom)
        };
        let new_y = prev_bottom + prev_margin.max(new_block.margin_top);
        let exit_margin = if indented {
            new_block.margin_bottom.max(new_inner.margin_bottom)
        } else {
            new_block.margin_bottom
        };
        let new_bottom = new_y + new_block.height;
        let dy = if let Some(next) = layout.blocks.get(tail_start) {
            new_bottom + exit_margin.max(next.body.margin_top) - next.y
        } else {
            let old_margin = if indented {
                old_block.body.margin_bottom
            } else {
                old_block
                    .body
                    .margin_bottom
                    .max(old_inner.body.margin_bottom)
            };
            let old_end = old_block.y + old_block.body.height + old_margin;
            new_bottom + exit_margin - old_end
        };

        let new_inner_next = if indented { next_visible } else { Some(block) };
        let placed_inner = &mut layout.blocks[inner_idx];
        placed_inner.has_gutter_chevron =
            node_has_gutter_chevron(new_inner.kind, inner, new_inner_next);
        placed_inner.body = new_inner;
        let placed_block = &mut layout.blocks[block_idx];
        placed_block.has_gutter_chevron = node_has_gutter_chevron(
            new_block.kind,
            block,
            if indented { None } else { next_visible },
        );
        placed_block.body = new_block;
        placed_block.args = args;
        placed_block.x = if indented { nested_x } else { 0.0 };
        placed_block.y = new_y;

        if let Some((idx, node)) = outer_prev_idx.zip(prev_visible) {
            let sibling = &mut layout.blocks[idx];
            sibling.has_gutter_chevron =
                node_has_gutter_chevron(sibling.body.kind, node, Some(inner));
        }
        if let Some(node) = children.last() {
            let sibling = &mut layout.blocks[prev_idx];
            sibling.has_gutter_chevron =
                node_has_gutter_chevron(sibling.body.kind, node, indented.then_some(block));
        }
        if dy != 0.0 {
            for tail in &mut layout.blocks[tail_start..] {
                tail.y += dy;
            }
            layout.height += dy;
        }
        let old_len = layout.blocks.len();
        layout.lookup.patch_after_splice(
            &layout.blocks,
            old_len,
            0,
            0,
            0,
            inner_idx..(block_idx + 1),
            dy,
            false,
        );
        layout.stats = FlowStats {
            laid_out: stats.laid_out,
            reused: layout.blocks.len().saturating_sub(stats.laid_out),
        };
        #[cfg(test)]
        REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
        Ok(Rc::new(layout))
    }
}

fn reparent_body_args(
    input: &FlowInput<'_>,
    node: &BlockNode,
    inherited_align: BlockAlign,
    logical_x: f32,
    list_depth: u16,
) -> BodyArgs {
    BodyArgs {
        width: (input.width - logical_x).max(0.0),
        list_depth,
        align: top_level_node_align(node, inherited_align),
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{read::PageSnapshot, schema::ParagraphType};
    use ui::{AppContext as _, Application, EmptyView, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::block_flow::layout::{
        splice::tests::{assert_layouts_exact, expect_err, input, page_of},
        tests::{node, paragraph, rich},
    };
    use crate::block_flow::{EquationDraft, FlowStructuralSplice};
    use crate::theme::register_bundled_fonts;

    fn note(page: &mut PageSnapshot) -> &mut BlockNode {
        &mut page.root.as_mut().unwrap().children[0]
    }

    fn move_leaf(page: &mut PageSnapshot, slot: usize, indented: bool) {
        let siblings = &mut note(page).children;
        if indented {
            let block = siblings.remove(slot + 1);
            siblings[slot].children.push(block);
        } else {
            let block = siblings[slot].children.pop().unwrap();
            siblings.insert(slot + 1, block);
        }
    }

    fn numbered() -> BlockContent {
        BlockContent::List {
            kind: ListType::Numbered,
            checked: false,
            text: rich("numbered"),
            order: Some(1),
            numbered_index: Some(1),
            text_align: None,
            collapsed: false,
        }
    }

    #[test]
    fn reparent_layout_splice_matches_cold_layout_for_both_directions() {
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let win = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView))
                .unwrap();
            win.update(cx, |_, window, _| {
                let titles = Default::default();
                let images = Default::default();
                let mut saw_wrap_change = false;
                for (count, slot, leaf_count, direction, width) in [
                    (9998, 0, 0, Direction::Ltr, 680.0),
                    (9998, 4999, 2, Direction::Rtl, 680.0),
                    (9998, 9996, 0, Direction::Ltr, 680.0),
                    (8, 0, 0, Direction::Rtl, 132.0),
                    (8, 3, 2, Direction::Ltr, 132.0),
                    (8, 6, 2, Direction::Rtl, 132.0),
                ] {
                    let mut page = page_of(count);
                    let inner_id = format!("p{slot}");
                    let block_id = format!("p{}", slot + 1);
                    let children = &mut note(&mut page).children;
                    let inner = &mut children[slot];
                    if leaf_count == 0 {
                        inner.content = BlockContent::Paragraph {
                            kind: ParagraphType::Quote,
                            text: rich("Quote"),
                            text_align: Some(BlockAlign::Right),
                            collapsed: false,
                        };
                    } else {
                        inner.flavour = "affine:list".into();
                        inner.content = BlockContent::List {
                            kind: ListType::Bulleted,
                            checked: false,
                            text: rich("List"),
                            order: None,
                            numbered_index: None,
                            text_align: Some(BlockAlign::Center),
                            collapsed: false,
                        };
                    }
                    inner.children = (0..leaf_count)
                        .map(|i| {
                            node(
                                format!("child{i}"),
                                "affine:paragraph",
                                paragraph("Earlier child"),
                                vec![],
                            )
                        })
                        .collect();
                    let moved = &mut children[slot + 1];
                    let text = "The quick brown fox jumps over the lazy dog.";
                    if leaf_count > 0 {
                        moved.flavour = "affine:list".into();
                        moved.content = BlockContent::List {
                            kind: ListType::Bulleted,
                            checked: false,
                            text: rich(text),
                            order: None,
                            numbered_index: None,
                            text_align: None,
                            collapsed: false,
                        };
                    } else {
                        moved.content = paragraph(text);
                    }
                    let mut flow = BlockFlow::new();
                    let initial = FlowInput {
                        width,
                        ..input(&page, &titles, &images, direction)
                    };
                    let mut previous = Rc::new(flow.layout(&initial, window));
                    let allocation = previous.blocks.as_ptr();
                    let index = previous.position(&block_id).unwrap();
                    let height = previous.blocks[index].body.height;
                    let start_hits = REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.get());
                    for (step, indented) in [true, false, true].into_iter().enumerate() {
                        if count >= crate::block_flow::body::LOOKUP_MIN_BLOCKS {
                            assert!(previous.position(&block_id).is_some());
                            assert!(previous.cull_index().is_some());
                            assert!(previous.audio_block_indices().is_empty());
                        }
                        let builds_before = crate::block_flow::FlowLookup::build_counts();
                        move_leaf(&mut page, slot, indented);
                        let input = FlowInput {
                            width,
                            ..input(&page, &titles, &images, direction)
                        };
                        previous = flow
                            .relayout_structural_splice(
                                previous,
                                &input,
                                window,
                                FlowStructuralSplice::Reparent {
                                    note_id: "note",
                                    inner_id: &inner_id,
                                    block_id: &block_id,
                                    inner_slot: slot,
                                    indented,
                                },
                                false,
                                None,
                            )
                            .unwrap_or_else(|_| panic!("splice refused for {count}/{slot}/{step}"));
                        previous.assert_lookup_matches_cold();
                        if count >= crate::block_flow::body::LOOKUP_MIN_BLOCKS {
                            assert!(previous.position(&block_id).is_some());
                            assert!(previous.cull_index().is_some());
                            assert!(previous.audio_block_indices().is_empty());
                            assert_eq!(
                                crate::block_flow::FlowLookup::build_counts(),
                                builds_before,
                                "{count}/{slot}/{step}: reparent must not rebuild ids/cull/audio"
                            );
                        }
                        let cold = BlockFlow::new().layout(&input, window);
                        let label = format!("{count}/{slot}/{step}/{direction:?}");
                        assert_layouts_exact(&previous, &cold, &[&inner_id, &block_id], &label);
                        let got = &previous.blocks[index];
                        assert_eq!(got.block_id, block_id);
                        assert_eq!(got.args, cold.blocks[index].args);
                        assert_eq!(got.args.list_depth, u16::from(indented && leaf_count > 0));
                        if leaf_count > 0 {
                            let Some(crate::block_flow::Prim::Quad { fill, border, .. }) =
                                got.body.prims.first()
                            else {
                                panic!("{label}: missing list prefix");
                            };
                            assert_eq!(got.body.prefix, cold.blocks[index].body.prefix);
                            assert_eq!(fill.is_some(), !indented);
                            assert_eq!(border.is_some(), indented);
                        }
                        assert_eq!(allocation, previous.blocks.as_ptr());
                        assert_eq!(
                            previous.blocks[index - leaf_count - 1].has_gutter_chevron,
                            indented || leaf_count > 0
                        );
                        assert!(previous.stats.laid_out <= 2);
                        if width == 132.0 && indented && got.body.height != height {
                            saw_wrap_change = true;
                        }
                    }
                    assert_eq!(
                        REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.get()),
                        start_hits + 3
                    );
                }
                assert!(
                    saw_wrap_change,
                    "the narrow column must exercise a wrap change"
                );
            })
            .unwrap();
        });
    }

    #[test]
    fn reparent_layout_splice_rejects_unsupported_old_layout_and_new_tree() {
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let win = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView))
                .unwrap();
            win.update(cx, |_, window, _| {
                let titles = Default::default();
                let images = Default::default();
                let preedit = TextPreedit {
                    block_id: "p1".into(),
                    text: rich("composing"),
                    hidden_blocks: Vec::new(),
                };
                let equation = EquationDraft::Inline {
                    block_id: "p1".into(),
                    utf16_offset: 0,
                    latex: "x".into(),
                };
                for guard in [
                    "heading",
                    "numbered",
                    "callout",
                    "other-note",
                    "embed",
                    "surface-ref",
                    "shared",
                    "width",
                    "direction",
                    "preedit",
                    "equation",
                    "collapsed",
                    "expanded",
                    "wrong-index",
                ] {
                    let mut old = page_of(4);
                    let mut extra_note = note(&mut old).clone();
                    extra_note.id = "other-note".into();
                    extra_note.children = vec![node(
                        "other",
                        "affine:paragraph",
                        paragraph("Other"),
                        vec![],
                    )];
                    let slot = if guard == "other-note" { 2 } else { 0 };
                    match guard {
                        "heading" => note(&mut old).children[0].children.push(node(
                            "heading",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::H2,
                                text: rich("Fold"),
                                text_align: None,
                                collapsed: true,
                            },
                            vec![],
                        )),
                        "numbered" => note(&mut old).children[2].content = numbered(),
                        "callout" => note(&mut old).children[0].children.push(node(
                            "callout",
                            "affine:callout",
                            BlockContent::Callout {
                                icon: String::new(),
                                text: rich("Callout"),
                                background_color: None,
                            },
                            vec![],
                        )),
                        "other-note" => old.root.as_mut().unwrap().children.push(extra_note),
                        "embed" => note(&mut old).children.push(node(
                            "embed",
                            "affine:embed-linked-doc",
                            BlockContent::EmbedLinkedDoc {
                                page_id: "other-page".into(),
                                style: "vertical".into(),
                                caption: String::new(),
                            },
                            vec![],
                        )),
                        "surface-ref" => {
                            if let BlockContent::Note { xywh, .. } = &mut note(&mut old).content {
                                *xywh = "[10,10,400,400]".into();
                            }
                            extra_note.children = vec![node(
                                "ref",
                                "affine:surface-ref",
                                BlockContent::SurfaceRef {
                                    reference: "frame".into(),
                                    ref_flavour: "affine:frame".into(),
                                    caption: String::new(),
                                },
                                vec![],
                            )];
                            old.root.as_mut().unwrap().children.extend([
                                node(
                                    "surface",
                                    "affine:surface",
                                    BlockContent::Surface {
                                        element_count: 0,
                                        elements: vec![],
                                    },
                                    vec![node(
                                        "frame",
                                        "affine:frame",
                                        BlockContent::Frame {
                                            title: rich("Frame"),
                                            xywh: "[0,0,600,600]".into(),
                                        },
                                        vec![],
                                    )],
                                ),
                                extra_note,
                            ]);
                        }
                        _ => {}
                    }
                    let mut edited = old.clone();
                    move_leaf(&mut edited, slot, true);
                    let mut flow = BlockFlow::new();
                    let mut previous =
                        flow.layout(&input(&old, &titles, &images, Direction::Ltr), window);
                    if guard == "wrong-index" {
                        previous.blocks.swap(2, 3);
                    }
                    let previous = Rc::new(previous);
                    let allocation = previous.blocks.as_ptr();
                    let shared = (guard == "shared").then(|| previous.clone());
                    let mut args = input(&edited, &titles, &images, Direction::Ltr);
                    match guard {
                        "width" => args.width -= 1.0,
                        "direction" => args.direction = Direction::Rtl,
                        "equation" => args.equation_draft = Some(&equation),
                        "collapsed" => {
                            flow.local_collapsed.insert("p0".into());
                        }
                        "expanded" => {
                            flow.local_expanded.insert("p1".into());
                        }
                        "surface-ref" => assert!(flow.has_surface_ref_affected_by_note("note")),
                        "embed" => assert!(flow.has_embedded_doc),
                        _ => {}
                    }
                    let hits = REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.get());
                    let (returned, laid_out) = expect_err(
                        flow.relayout_structural_splice(
                            previous,
                            &args,
                            window,
                            FlowStructuralSplice::Reparent {
                                note_id: "note",
                                inner_id: &format!("p{slot}"),
                                block_id: &format!("p{}", slot + 1),
                                inner_slot: slot,
                                indented: true,
                            },
                            false,
                            (guard == "preedit").then_some(&preedit),
                        ),
                        guard,
                    );
                    assert_eq!(allocation, returned.blocks.as_ptr(), "{guard}");
                    assert_eq!(laid_out, 0, "{guard}");
                    assert_eq!(
                        hits,
                        REPARENT_LAYOUT_SPLICE_HITS.with(|hits| hits.get()),
                        "{guard}"
                    );
                    if let Some(shared) = shared {
                        assert!(Rc::ptr_eq(&shared, &returned));
                    }
                }
            })
            .unwrap();
        });
    }
}

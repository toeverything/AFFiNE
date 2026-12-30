//! Incremental [`FlowLayout`] splice for reordering one top-level leaf block within its note.

use super::{
    BlockContent, BlockFlow, BlockNode, FlowBlock, FlowInput, FlowLayout, FlowStats, Rc,
    TextPreedit, insert_splice::is_numbered_list, is_exact_f32_int, node_has_gutter_chevron,
};

#[cfg(test)]
thread_local! {
    static REORDER_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REORDER_TAIL_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn is_empty_paragraph(node: &BlockNode) -> bool {
    matches!(
        &node.content,
        BlockContent::Paragraph { text, .. } if text.plain.is_empty()
    )
}

fn is_node_collapsed(node: &BlockNode) -> bool {
    matches!(
        node.content,
        BlockContent::Paragraph {
            collapsed: true,
            ..
        } | BlockContent::List {
            collapsed: true,
            ..
        }
    )
}

impl BlockFlow {
    /// Incrementally splice one same-parent single-leaf reorder (`old_slot -> new_slot`) into
    /// `previous` without walking untouched blocks or re-laying out any block body.
    ///
    /// When `delta_y == 0.0`, the splice skips scanning `blocks[flow_hi + 1..]` to shift y
    /// coordinates, and `lookup.patch_after_rotate` updates the cached indexes in place.
    pub(super) fn relayout_reorder_splice(
        &mut self,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        parent_id: &str,
        old_slot: usize,
        new_slot: usize,
        text_preedit: Option<&TextPreedit>,
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        if old_slot == new_slot
            || !previous.lookup.exact_int_y()
            || !is_exact_f32_int(previous.height)
            || self.has_embedded_doc
            || previous.lookup.has_callout()
            || text_preedit.is_some()
            || input.equation_draft.is_some()
            || input.direction != previous.direction
            || input.width != previous.width
            || self.has_surface_ref_affected_by_note(parent_id)
        {
            return Err((previous, 0));
        }

        let Some(root) = input.snapshot.root.as_ref() else {
            return Err((previous, 0));
        };
        // Require a single Page-visible note so multi-note boundaries fail closed.
        let mut visible_sections = root.children.iter().filter(|child| {
            !child.is_edgeless_only()
                && !matches!(child.content, BlockContent::Note { hidden: true, .. })
        });
        let Some(note) = visible_sections.next().filter(|child| {
            child.id == parent_id
                && matches!(child.content, BlockContent::Note { hidden: false, .. })
        }) else {
            return Err((previous, 0));
        };
        if visible_sections.next().is_some() {
            return Err((previous, 0));
        }

        let lo = old_slot.min(new_slot);
        let hi = old_slot.max(new_slot);
        if hi >= note.children.len()
            || self.under_collapsed_heading(&note.children[..lo])
            || self.under_collapsed_heading(&note.children[..=hi])
        {
            return Err((previous, 0));
        }

        let prev_visible = note.children[..lo]
            .iter()
            .rev()
            .find(|n| !n.is_edgeless_only());
        let next_visible = note.children[hi + 1..]
            .iter()
            .find(|n| !n.is_edgeless_only());
        if prev_visible.is_some_and(is_numbered_list)
            || next_visible.is_some_and(is_numbered_list)
            || note.children[lo..=hi].iter().any(is_numbered_list)
        {
            return Err((previous, 0));
        }

        let span = hi - lo + 1;
        let moved_down = old_slot < new_slot;
        let old_first_node = if moved_down {
            &note.children[hi]
        } else {
            &note.children[lo + 1]
        };
        let Some(flow_lo) = previous.position(&old_first_node.id) else {
            return Err((previous, 0));
        };
        let Some(flow_hi) = flow_lo.checked_add(span - 1) else {
            return Err((previous, 0));
        };
        if flow_hi >= previous.blocks.len() {
            return Err((previous, 0));
        }

        let is_top_level_block = |blk: &FlowBlock, id: &str| {
            blk.block_id == id
                && !blk.is_title_block
                && blk.x == 0.0
                && blk.args.list_depth == 0
                && blk.args.width == input.width
        };

        for offset in 0..span {
            let node = &note.children[lo + offset];
            if node.is_edgeless_only()
                || !node.children.is_empty()
                || is_node_collapsed(node)
                || matches!(
                    node.content,
                    BlockContent::Callout { .. } | BlockContent::Transcription(_)
                )
                || self.local_collapsed.contains(&node.id)
                || self.local_expanded.contains(&node.id)
                || previous.lookup.is_folded(&node.id)
            {
                return Err((previous, 0));
            }
            let old_flow_idx = if moved_down {
                if offset + 1 == span {
                    flow_lo
                } else {
                    flow_lo + offset + 1
                }
            } else if offset == 0 {
                flow_hi
            } else {
                flow_lo + offset - 1
            };
            let old_blk = &previous.blocks[old_flow_idx];
            let body_matches = self
                .bodies
                .get(node.id.as_str())
                .is_some_and(|(_, body)| Rc::ptr_eq(body, &old_blk.body));
            if !is_top_level_block(old_blk, &node.id) || !body_matches {
                return Err((previous, 0));
            }
        }

        let first_non_title =
            usize::from(previous.blocks.first().is_some_and(|b| b.is_title_block));
        match prev_visible {
            Some(prev_node) => {
                if !prev_node.children.is_empty() || flow_lo == 0 {
                    return Err((previous, 0));
                }
                if !is_top_level_block(&previous.blocks[flow_lo - 1], &prev_node.id) {
                    return Err((previous, 0));
                }
            }
            None => {
                if flow_lo != first_non_title {
                    return Err((previous, 0));
                }
                if is_empty_paragraph(old_first_node) || is_empty_paragraph(&note.children[lo]) {
                    return Err((previous, 0));
                }
            }
        }

        match next_visible {
            Some(next_node) => {
                if !previous
                    .blocks
                    .get(flow_hi + 1)
                    .is_some_and(|b| is_top_level_block(b, &next_node.id))
                {
                    return Err((previous, 0));
                }
            }
            None => {
                if flow_hi + 1 != previous.blocks.len() {
                    return Err((previous, 0));
                }
            }
        }

        // Pre-validate every rotated y, delta_y, and final height before Rc::try_unwrap
        // so out-of-range or non-integer coordinates never mutate `previous` in place.
        let section_start_y = previous.blocks[flow_lo].y - previous.blocks[flow_lo].body.margin_top;
        let old_last_end = previous.blocks[flow_hi].y
            + previous.blocks[flow_hi].body.height
            + previous.blocks[flow_hi].body.margin_bottom;
        let rotated_old_idx = |offset: usize| {
            if moved_down {
                if offset + 1 == span {
                    flow_lo
                } else {
                    flow_lo + offset + 1
                }
            } else if offset == 0 {
                flow_hi
            } else {
                flow_lo + offset - 1
            }
        };
        let first_body = &previous.blocks[rotated_old_idx(0)].body;
        let mut cur_y = if prev_visible.is_some() {
            let prev_blk = &previous.blocks[flow_lo - 1];
            prev_blk.y
                + prev_blk.body.height
                + prev_blk.body.margin_bottom.max(first_body.margin_top)
        } else {
            section_start_y + first_body.margin_top
        };
        if !is_exact_f32_int(cur_y) {
            return Err((previous, 0));
        }
        let mut prev_body = first_body;
        for offset in 1..span {
            let body = &previous.blocks[rotated_old_idx(offset)].body;
            cur_y = (cur_y + prev_body.height) + prev_body.margin_bottom.max(body.margin_top);
            if !is_exact_f32_int(cur_y) {
                return Err((previous, 0));
            }
            prev_body = body;
        }
        let delta_y = if let Some(next_blk) = previous.blocks.get(flow_hi + 1) {
            let new_next_y =
                (cur_y + prev_body.height) + prev_body.margin_bottom.max(next_blk.body.margin_top);
            new_next_y - next_blk.y
        } else {
            let new_last_end = (cur_y + prev_body.height) + prev_body.margin_bottom;
            new_last_end - old_last_end
        };
        let new_height = previous.height + delta_y;
        if !is_exact_f32_int(delta_y.abs()) || !is_exact_f32_int(new_height) {
            return Err((previous, 0));
        }

        let mut layout = match Rc::try_unwrap(previous) {
            Ok(layout) => layout,
            Err(previous) => return Err((previous, 0)),
        };

        if moved_down {
            layout.blocks[flow_lo..=flow_hi].rotate_left(1);
        } else {
            layout.blocks[flow_lo..=flow_hi].rotate_right(1);
        }

        let new_first_y = if prev_visible.is_some() {
            let prev_blk = &layout.blocks[flow_lo - 1];
            prev_blk.y
                + prev_blk.body.height
                + prev_blk
                    .body
                    .margin_bottom
                    .max(layout.blocks[flow_lo].body.margin_top)
        } else {
            section_start_y + layout.blocks[flow_lo].body.margin_top
        };
        layout.blocks[flow_lo].y = new_first_y;

        for idx in (flow_lo + 1)..=flow_hi {
            let prev_bottom = layout.blocks[idx - 1].y + layout.blocks[idx - 1].body.height;
            let gap = layout.blocks[idx - 1]
                .body
                .margin_bottom
                .max(layout.blocks[idx].body.margin_top);
            layout.blocks[idx].y = prev_bottom + gap;
        }

        if let Some(prev_node) = prev_visible {
            let prev_blk = &mut layout.blocks[flow_lo - 1];
            prev_blk.has_gutter_chevron =
                node_has_gutter_chevron(prev_blk.body.kind, prev_node, Some(&note.children[lo]));
        }
        for offset in 0..span {
            let next_sib = if offset + 1 < span {
                Some(&note.children[lo + offset + 1])
            } else {
                next_visible
            };
            let blk = &mut layout.blocks[flow_lo + offset];
            blk.has_gutter_chevron =
                node_has_gutter_chevron(blk.body.kind, &note.children[lo + offset], next_sib);
        }

        if delta_y != 0.0 {
            #[cfg(test)]
            REORDER_TAIL_SCANS.with(|scans| scans.set(scans.get() + 1));
            for block in &mut layout.blocks[flow_hi + 1..] {
                block.y += delta_y;
            }
            layout.height = new_height;
        }
        layout
            .lookup
            .patch_after_rotate(&layout.blocks, flow_lo, flow_hi, moved_down, delta_y);

        layout.stats = FlowStats {
            laid_out: 0,
            reused: layout.blocks.len(),
        };
        #[cfg(test)]
        REORDER_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
        Ok(Rc::new(layout))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::{
        read::{BlockContent, NoteDisplayMode, PageSnapshot},
        schema::{ListType, ParagraphType},
    };
    use ui::{AppContext as _, Application, Direction, EmptyView, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::block_flow::FlowStructuralSplice;
    use crate::block_flow::layout::{
        splice::tests::{assert_layouts_exact, expect_err, input, page_of},
        tests::{node, paragraph, rich},
    };
    use crate::theme::register_bundled_fonts;

    fn with_window(run: impl FnOnce(&ui::Window)) {
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)))
            .unwrap();
        app.update(|cx| win.update(cx, |_, window, _| run(window)).unwrap());
    }

    fn note_children(page: &mut PageSnapshot) -> &mut Vec<BlockNode> {
        &mut page.root.as_mut().unwrap().children[0].children
    }

    fn move_slot(page: &mut PageSnapshot, old_slot: usize, new_slot: usize) {
        let children = note_children(page);
        let item = children.remove(old_slot);
        children.insert(new_slot, item);
    }

    #[test]
    fn reorder_splice_matches_cold_layout_for_zero_delta_margins_and_chevrons() {
        let titles = BTreeMap::new();
        let images = HashMap::new();
        with_window(|window| {
            // 1. Mid-document up/down with delta_y == 0.0 hits O(1) path without scanning tail.
            let base = page_of(120);
            for (name, old_slot, new_slot) in [
                ("mid_up_1", 60usize, 59usize),
                ("mid_down_1", 60, 61),
                ("mid_up_5", 60, 55),
                ("mid_down_5", 60, 65),
            ] {
                let mut flow = BlockFlow::new();
                let prev = Rc::new(flow.layout_with_title_slot(
                    &input(&base, &titles, &images, Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                assert!(prev.lookup.exact_int_y());
                assert!(prev.position("p60").is_some());
                assert!(prev.cull_index().is_some());
                assert!(prev.audio_block_indices().is_empty());
                let builds_before = crate::block_flow::FlowLookup::build_counts();
                let old_ptr = prev.blocks.as_ptr();
                let mut edited = base.clone();
                move_slot(&mut edited, old_slot, new_slot);
                let hits_before = REORDER_SPLICE_HITS.with(|h| h.get());
                let scans_before = REORDER_TAIL_SCANS.with(|s| s.get());
                let spliced = flow
                    .relayout_structural_splice(
                        prev,
                        &input(&edited, &titles, &images, Direction::Ltr),
                        window,
                        FlowStructuralSplice::Reorder {
                            parent_id: "note",
                            old_slot,
                            new_slot,
                        },
                        true,
                        None,
                    )
                    .unwrap_or_else(|_| panic!("{name}: expected reorder splice hit"));
                assert_eq!(REORDER_SPLICE_HITS.with(|h| h.get()), hits_before + 1);
                assert_eq!(
                    REORDER_TAIL_SCANS.with(|s| s.get()),
                    scans_before,
                    "{name}: delta_y == 0 must not scan suffix"
                );
                assert_eq!(spliced.blocks.as_ptr(), old_ptr);
                assert_eq!(spliced.stats.laid_out, 0);
                assert!(spliced.lookup.exact_int_y());
                spliced.assert_lookup_matches_cold();
                assert!(spliced.position("p60").is_some());
                assert!(spliced.cull_index().is_some());
                assert!(spliced.audio_block_indices().is_empty());
                assert_eq!(
                    crate::block_flow::FlowLookup::build_counts(),
                    builds_before,
                    "{name}: reorder must not rebuild ids/cull/audio"
                );
                let cold = BlockFlow::new().layout_with_title_slot(
                    &input(&edited, &titles, &images, Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                );
                assert_layouts_exact(&spliced, &cold, &["p55", "p60", "p65"], name);
            }

            // 2. lo == 0 unequal margin_top swap: Code (18px) <-> Paragraph (10px).
            let mut head_page = page_of(8);
            note_children(&mut head_page)[1] = node(
                "code1",
                "affine:code",
                BlockContent::Code {
                    language: "rust".into(),
                    wrap: false,
                    text: "fn main() {}".into(),
                    caption: String::new(),
                },
                Vec::new(),
            );
            let mut flow = BlockFlow::new();
            let prev = Rc::new(flow.layout_with_title_slot(
                &input(&head_page, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            ));
            let mut edited = head_page.clone();
            move_slot(&mut edited, 1, 0);
            let spliced = flow
                .relayout_structural_splice(
                    prev,
                    &input(&edited, &titles, &images, Direction::Ltr),
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 1,
                        new_slot: 0,
                    },
                    true,
                    None,
                )
                .unwrap_or_else(|_| panic!("lo==0 Code<->Paragraph must splice"));
            let cold = BlockFlow::new().layout_with_title_slot(
                &input(&edited, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            );
            assert_layouts_exact(&spliced, &cold, &["p0", "p2"], "lo0_code_para");
            assert_eq!(spliced.lookup.exact_int_y(), cold.lookup.exact_int_y());

            // 3. hi == last unequal margin_bottom swap: Divider (0px) <-> Paragraph (10px).
            let mut tail_page = page_of(8);
            note_children(&mut tail_page)[7] =
                node("div7", "affine:divider", BlockContent::Divider, Vec::new());
            let mut flow = BlockFlow::new();
            let prev = Rc::new(flow.layout_with_title_slot(
                &input(&tail_page, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            ));
            let mut edited = tail_page.clone();
            move_slot(&mut edited, 7, 6);
            let spliced = flow
                .relayout_structural_splice(
                    prev,
                    &input(&edited, &titles, &images, Direction::Ltr),
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 7,
                        new_slot: 6,
                    },
                    true,
                    None,
                )
                .unwrap_or_else(|_| panic!("hi==last Divider<->Paragraph must splice"));
            let cold = BlockFlow::new().layout_with_title_slot(
                &input(&edited, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            );
            assert_layouts_exact(&spliced, &cold, &["p5", "p6"], "hi_last_div_para");
            assert_eq!(spliced.height, cold.height);

            // 4. Empty heading gutter chevron updates when sibling moves into/out of section.
            let mut heading_page = page_of(6);
            note_children(&mut heading_page)[1].content = BlockContent::Paragraph {
                kind: ParagraphType::H1,
                text: rich("Section A"),
                text_align: None,
                collapsed: false,
            };
            note_children(&mut heading_page)[2].content = BlockContent::Paragraph {
                kind: ParagraphType::H1,
                text: rich("Section B"),
                text_align: None,
                collapsed: false,
            };
            let mut flow = BlockFlow::new();
            let prev = Rc::new(flow.layout_with_title_slot(
                &input(&heading_page, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            ));
            assert!(!prev.block("p1").unwrap().has_gutter_chevron);
            let mut edited = heading_page.clone();
            move_slot(&mut edited, 3, 2);
            let spliced = flow
                .relayout_structural_splice(
                    prev,
                    &input(&edited, &titles, &images, Direction::Ltr),
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 3,
                        new_slot: 2,
                    },
                    true,
                    None,
                )
                .unwrap_or_else(|_| panic!("heading chevron reorder must splice"));
            let cold = BlockFlow::new().layout_with_title_slot(
                &input(&edited, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            );
            assert!(spliced.block("p1").unwrap().has_gutter_chevron);
            assert_layouts_exact(&spliced, &cold, &["p1", "p2", "p3"], "heading_chevron");
        });
    }

    #[test]
    fn reorder_splice_fails_closed_on_numbered_multi_note_callout_and_empty_first() {
        let titles = BTreeMap::new();
        let images = HashMap::new();
        with_window(|window| {
            // 1. Numbered list seam rejects.
            let mut num_page = page_of(6);
            note_children(&mut num_page)[3].content = BlockContent::List {
                kind: ListType::Numbered,
                checked: false,
                text: rich("one"),
                order: Some(1),
                numbered_index: Some(1),
                text_align: None,
                collapsed: false,
            };
            let mut flow = BlockFlow::new();
            let prev = Rc::new(flow.layout_with_title_slot(
                &input(&num_page, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            ));
            let mut edited = num_page.clone();
            move_slot(&mut edited, 1, 2);
            let _ = expect_err(
                flow.relayout_structural_splice(
                    prev,
                    &input(&edited, &titles, &images, Direction::Ltr),
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 1,
                        new_slot: 2,
                    },
                    true,
                    None,
                ),
                "numbered_seam",
            );

            // 2. Multi-note boundary rejects.
            let mut multi = page_of(4);
            multi.root.as_mut().unwrap().children.push(node(
                "note2",
                "affine:note",
                BlockContent::Note {
                    xywh: String::new(),
                    display_mode: NoteDisplayMode::Both,
                    hidden: false,
                    background: serde_json::Value::Null,
                },
                vec![node(
                    "q0",
                    "affine:paragraph",
                    paragraph("second note"),
                    Vec::new(),
                )],
            ));
            let mut flow = BlockFlow::new();
            let prev = Rc::new(flow.layout_with_title_slot(
                &input(&multi, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            ));
            let mut edited = multi.clone();
            move_slot(&mut edited, 1, 2);
            let _ = expect_err(
                flow.relayout_structural_splice(
                    prev,
                    &input(&edited, &titles, &images, Direction::Ltr),
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 1,
                        new_slot: 2,
                    },
                    true,
                    None,
                ),
                "multi_note",
            );

            // 3. Empty first paragraph placeholder change rejects.
            let mut empty_first = page_of(4);
            note_children(&mut empty_first)[1].content = paragraph("");
            let mut flow = BlockFlow::new();
            let prev = Rc::new(flow.layout_with_title_slot(
                &input(&empty_first, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            ));
            let mut edited = empty_first.clone();
            move_slot(&mut edited, 1, 0);
            let _ = expect_err(
                flow.relayout_structural_splice(
                    prev,
                    &input(&edited, &titles, &images, Direction::Ltr),
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 1,
                        new_slot: 0,
                    },
                    true,
                    None,
                ),
                "empty_first_placeholder",
            );

            // 4. Callout on page rejects.
            let mut callout_page = page_of(5);
            note_children(&mut callout_page)[4] = node(
                "c0",
                "affine:callout",
                BlockContent::Callout {
                    icon: "Info".into(),
                    text: rich(""),
                    background_color: None,
                },
                vec![node(
                    "ct",
                    "affine:paragraph",
                    paragraph("inside"),
                    Vec::new(),
                )],
            );
            let mut flow = BlockFlow::new();
            let prev = Rc::new(flow.layout_with_title_slot(
                &input(&callout_page, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            ));
            let mut edited = callout_page.clone();
            move_slot(&mut edited, 1, 2);
            let _ = expect_err(
                flow.relayout_structural_splice(
                    prev,
                    &input(&edited, &titles, &images, Direction::Ltr),
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 1,
                        new_slot: 2,
                    },
                    true,
                    None,
                ),
                "has_callout",
            );

            // 5. Collapsed heading shadow before `lo` rejects when open heading moves to `hi`.
            for (name, setup_kind, old_slot, new_slot, hidden_id) in [
                (
                    "collapsed_h1_move_p_up",
                    ParagraphType::H1,
                    2usize,
                    1usize,
                    "p2",
                ),
                ("collapsed_h2_move_h1_down", ParagraphType::H2, 1, 2, "p2"),
            ] {
                let mut page = page_of(4);
                let children = note_children(&mut page);
                children[0].content = BlockContent::Paragraph {
                    kind: setup_kind,
                    text: rich("Collapsed A"),
                    text_align: None,
                    collapsed: true,
                };
                children[1].content = BlockContent::Paragraph {
                    kind: ParagraphType::H1,
                    text: rich("Open B"),
                    text_align: None,
                    collapsed: false,
                };
                let mut flow = BlockFlow::new();
                let prev = Rc::new(flow.layout_with_title_slot(
                    &input(&page, &titles, &images, Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                let mut edited = page.clone();
                move_slot(&mut edited, old_slot, new_slot);
                let edited_input = input(&edited, &titles, &images, Direction::Ltr);
                let _ = expect_err(
                    flow.relayout_structural_splice(
                        prev,
                        &edited_input,
                        window,
                        FlowStructuralSplice::Reorder {
                            parent_id: "note",
                            old_slot,
                            new_slot,
                        },
                        true,
                        None,
                    ),
                    name,
                );
                let recovered =
                    flow.layout_with_title_slot(&edited_input, window, None, None, true, None);
                let cold = BlockFlow::new().layout_with_title_slot(
                    &edited_input,
                    window,
                    None,
                    None,
                    true,
                    None,
                );
                assert!(recovered.position(hidden_id).is_none(), "{name}: hidden");
                assert_layouts_exact(&recovered, &cold, &["p0", "p1", "p3"], name);
            }

            // 6. Non-exact fractional layout (`exact_int_y == false`) fails closed and matches cold to_bits().
            let frac_page = page_of(10);
            let mut flow = BlockFlow::new();
            let mut frac_in = input(&frac_page, &titles, &images, Direction::Ltr);
            frac_in.typography =
                Some(crate::block_flow::EditorTypography::default().with_size(16.6));
            let prev = flow.layout_with_title_slot(&frac_in, window, None, None, true, None);
            assert!(!prev.lookup.exact_int_y(), "16.6 px gives fractional y");
            let mut edited = frac_page.clone();
            move_slot(&mut edited, 4, 3);
            let mut edited_in = input(&edited, &titles, &images, Direction::Ltr);
            edited_in.typography = frac_in.typography.clone();
            let _ = expect_err(
                flow.relayout_structural_splice(
                    Rc::new(prev),
                    &edited_in,
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 4,
                        new_slot: 3,
                    },
                    true,
                    None,
                ),
                "non_exact_int_y",
            );
            let recovered = flow.layout_with_title_slot(&edited_in, window, None, None, true, None);
            let cold =
                BlockFlow::new().layout_with_title_slot(&edited_in, window, None, None, true, None);
            assert_eq!(recovered.height.to_bits(), cold.height.to_bits());
            for (g, w) in recovered.blocks.iter().zip(&cold.blocks) {
                assert_eq!(g.y.to_bits(), w.y.to_bits(), "to_bits {}", g.block_id);
            }
        });
    }

    #[test]
    fn reorder_splice_nonzero_delta_y_preserves_lookup_indexes() {
        with_window(|window| {
            let titles = BTreeMap::new();
            let images = HashMap::new();
            let mut page = page_of(70);
            let code = || BlockContent::Code {
                language: "rust".into(),
                wrap: false,
                text: "let x = 1;".into(),
                caption: String::new(),
            };
            note_children(&mut page)[1] = node("code1", "affine:code", code(), Vec::new());
            note_children(&mut page)[2] = node("code2", "affine:code", code(), Vec::new());
            note_children(&mut page)[3] =
                node("div3", "affine:divider", BlockContent::Divider, Vec::new());
            let mut flow = BlockFlow::new();
            let prev = Rc::new(flow.layout_with_title_slot(
                &input(&page, &titles, &images, Direction::Ltr),
                window,
                None,
                None,
                true,
                None,
            ));
            let _ = prev.position("p0");
            let _ = prev.cull_index();
            let _ = prev.audio_block_indices();
            let counts_before = crate::block_flow::FlowLookup::build_counts();
            let prev_height = prev.height;

            // Move Divider between the two Code blocks so collapsed margins grow (delta_y != 0.0).
            let mut edited = page.clone();
            move_slot(&mut edited, 3, 2);
            let edited_input = input(&edited, &titles, &images, Direction::Ltr);
            let spliced = flow
                .relayout_structural_splice(
                    prev,
                    &edited_input,
                    window,
                    FlowStructuralSplice::Reorder {
                        parent_id: "note",
                        old_slot: 3,
                        new_slot: 2,
                    },
                    true,
                    None,
                )
                .ok()
                .expect("reorder splice with delta_y != 0.0 must succeed");
            assert!(
                (spliced.height - prev_height).abs() > 0.5,
                "expected nonzero delta_y"
            );
            spliced.assert_lookup_matches_cold();
            let _ = spliced.position("div3");
            let _ = spliced.cull_index();
            let _ = spliced.audio_block_indices();
            assert_eq!(crate::block_flow::FlowLookup::build_counts(), counts_before);
        });
    }
}

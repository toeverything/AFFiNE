//! Incremental [`FlowLayout`] splice for a batch of plain leaf blocks inserted next to an anchor.

use super::{
    BTreeSet, BlockContent, BlockFlow, BlockNode, BodyArgs, FlowBlock, FlowEnvironment, FlowInput,
    FlowLayout, FlowStats, FormFactor, Rc, TextPreedit, Window, is_exact_f32_int, is_folded,
    node_has_gutter_chevron,
    reuse::{is_splice_eligible_kind, is_splice_eligible_node, top_level_node_align},
};

#[cfg(test)]
thread_local! {
    static INSERT_BATCH_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn is_numbered_list(node: &BlockNode) -> bool {
    matches!(
        node.content,
        BlockContent::List {
            kind: blocksuite_playground_doc::schema::ListType::Numbered,
            ..
        }
    )
}

impl BlockFlow {
    /// Report whether a folded heading among `siblings` hides the sibling that follows them.
    pub fn under_collapsed_heading(&self, siblings: &[BlockNode]) -> bool {
        let mut min_level = u8::MAX;
        for node in siblings.iter().rev() {
            let Some(level) = node.heading_level().filter(|&level| level < min_level) else {
                continue;
            };
            if !node.is_edgeless_only()
                && is_folded(node, &self.local_collapsed, &self.local_expanded)
            {
                return true;
            }
            min_level = level;
        }
        false
    }

    /// Splice `inserted_ids` before or after `anchor_id` at the old `slot` in note `parent_id`.
    ///
    /// The guards before [`Rc::try_unwrap`] are read-only: a shared layout, a layout whose
    /// `y` values are not exact whole numbers, or any other failed guard returns
    /// `Err((previous, 0))` and touches no cache. The splice then lays out the anchor and
    /// the new blocks. When a new body changes the anchor top margin or has a value that is
    /// not an exact whole number, the splice puts the body cache and the mention set back as
    /// they were and returns the unchanged layout with the laid-out count. The caller then
    /// runs a full page pass.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn relayout_insert_batch_splice(
        &mut self,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        window: &Window,
        parent_id: &str,
        slot: usize,
        anchor_id: &str,
        inserted_ids: &[String],
        before: bool,
        calendar_can_add: bool,
        text_preedit: Option<&TextPreedit>,
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        let k = inserted_ids.len();
        if k == 0
            || self.has_embedded_doc
            || text_preedit.is_some()
            || input.equation_draft.is_some()
            || input.direction != previous.direction
            || input.width != previous.width
        {
            return Err((previous, 0));
        }
        let Some(root) = input.snapshot.root.as_ref() else {
            return Err((previous, 0));
        };
        let Some(note) = root.children.iter().find(|child| {
            child.id == parent_id
                && !child.is_edgeless_only()
                && matches!(child.content, BlockContent::Note { hidden: false, .. })
        }) else {
            return Err((previous, 0));
        };
        if self.has_surface_ref_affected_by_note(parent_id) {
            return Err((previous, 0));
        }
        let Some(after_slot) = slot.checked_add(1).and_then(|s| s.checked_add(k)) else {
            return Err((previous, 0));
        };
        if after_slot > note.children.len() {
            return Err((previous, 0));
        }
        let eligible =
            |n: &BlockNode| is_splice_eligible_node(n, &self.local_collapsed, &self.local_expanded);
        let (anchor_slot, new_nodes) = if before {
            (after_slot - 1, &note.children[slot..after_slot - 1])
        } else {
            (slot, &note.children[slot + 1..after_slot])
        };
        let anchor_node = &note.children[anchor_slot];
        if anchor_node.id != anchor_id || !eligible(anchor_node) {
            return Err((previous, 0));
        }
        let mut dirty = BTreeSet::new();
        dirty.insert(anchor_node.id.clone());
        for (node, id) in new_nodes.iter().zip(inserted_ids) {
            let divider = node.children.is_empty()
                && !node.is_edgeless_only()
                && matches!(node.content, BlockContent::Divider);
            if node.id != *id
                || !(eligible(node) || divider)
                || self.bodies.contains_key(id.as_str())
                || !dirty.insert(id.clone())
            {
                return Err((previous, 0));
            }
        }
        if self.under_collapsed_heading(&note.children[..slot]) {
            return Err((previous, 0));
        }
        let next_visible = note.children[after_slot..]
            .iter()
            .find(|n| !n.is_edgeless_only());
        let prev_visible = note.children[..slot]
            .iter()
            .rev()
            .find(|n| !n.is_edgeless_only());
        if next_visible.is_some_and(is_numbered_list)
            || before && prev_visible.is_some_and(is_numbered_list)
        {
            return Err((previous, 0));
        }

        let Some(flow_idx) = previous.position(anchor_id) else {
            return Err((previous, 0));
        };
        let shown = |blk: &FlowBlock, id: &str| {
            blk.block_id == id
                && !blk.is_title_block
                && blk.x == 0.0
                && blk.args.list_depth == 0
                && blk.args.width == input.width
                && self
                    .bodies
                    .get(id)
                    .is_some_and(|(_, body)| Rc::ptr_eq(body, &blk.body))
        };
        let old_anchor = &previous.blocks[flow_idx];
        if previous.lookup.is_folded(anchor_id)
            || !shown(old_anchor, anchor_id)
            || !is_splice_eligible_kind(old_anchor.body.kind)
            || !previous.lookup.exact_int_y()
            || !is_exact_f32_int(previous.blocks[0].y)
            || !is_exact_f32_int(old_anchor.y)
            || !is_exact_f32_int(previous.height)
        {
            return Err((previous, 0));
        }
        let tail_matches = match next_visible {
            Some(next_node) => previous
                .blocks
                .get(flow_idx + 1)
                .is_some_and(|b| shown(b, &next_node.id)),
            None => flow_idx + 1 == previous.blocks.len(),
        };
        if !tail_matches {
            return Err((previous, 0));
        }

        let anchor_y = old_anchor.y;
        let old_anchor_top = old_anchor.body.margin_top;
        let (start_y, pending_margin) = if before {
            let prev_block = flow_idx.checked_sub(1).and_then(|i| previous.blocks.get(i));
            match (prev_visible, prev_block) {
                (Some(node), Some(block)) if node.children.is_empty() && shown(block, &node.id) => {
                    (block.y + block.body.height, Some(block.body.margin_bottom))
                }
                (None, block) if block.is_none_or(|b| b.is_title_block) => {
                    (anchor_y - old_anchor_top, None)
                }
                _ => return Err((previous, 0)),
            }
        } else {
            (anchor_y, None)
        };
        if !is_exact_f32_int(start_y) {
            return Err((previous, 0));
        }

        let mut layout = match Rc::try_unwrap(previous) {
            Ok(layout) => layout,
            Err(previous) => return Err((previous, 0)),
        };

        let default_align = self
            .container_text_style
            .default_align
            .unwrap_or_else(|| input.start_align());
        let args_for = |node: &BlockNode| BodyArgs {
            width: input.width,
            list_depth: 0,
            align: top_level_node_align(node, default_align),
        };
        let phone_calendar_can_add = calendar_can_add && input.form_factor == FormFactor::Phone;
        let old_anchor = &layout.blocks[flow_idx];
        let old_end = (anchor_y + old_anchor.body.height) + old_anchor.body.margin_bottom;
        let next_seam = layout
            .blocks
            .get(flow_idx + 1)
            .map(|b| (b.y, b.body.margin_top));
        let old_height = layout.height;
        let (placed, stats) = self.with_pass(
            input,
            window,
            Some(&dirty),
            (0, BTreeSet::new()),
            None,
            |pass, env_fp| {
                let env = FlowEnvironment::new(env_fp, phone_calendar_can_add);
                let anchor_cache = pass.previous.get(anchor_id).cloned();
                let anchor_mention = pass.mention_blocks.contains(anchor_id);
                let restore = |pass: &mut super::FlowPass<'_>| {
                    for id in inserted_ids {
                        pass.previous.remove(id.as_str());
                        pass.mention_blocks.remove(id);
                    }
                    match &anchor_cache {
                        Some(entry) => pass
                            .previous
                            .insert(ui::SharedString::from(anchor_id), entry.clone()),
                        None => pass.previous.remove(anchor_id),
                    };
                    if anchor_mention {
                        pass.mention_blocks.insert(anchor_id.to_owned());
                    } else {
                        pass.mention_blocks.remove(anchor_id);
                    }
                };
                let anchor = pass.body_for(anchor_node, args_for(anchor_node), env);
                let exact_body = |body: &super::BlockBody| {
                    [body.margin_top, body.height, body.margin_bottom]
                        .into_iter()
                        .all(is_exact_f32_int)
                };
                if (!before && anchor.margin_top != old_anchor_top) || !exact_body(&anchor) {
                    restore(pass);
                    return (None, pass.stats);
                }
                // Match the page pass: add the height first, then the collapsed margin.
                let (mut end_y, mut margin) = if before {
                    (start_y, pending_margin)
                } else {
                    (anchor_y + anchor.height, Some(anchor.margin_bottom))
                };
                let mut placed = Vec::with_capacity(k);
                for node in new_nodes {
                    let body = pass.body_for(node, args_for(node), env);
                    let y = end_y + margin.map_or(body.margin_top, |m| m.max(body.margin_top));
                    if !exact_body(&body) || !is_exact_f32_int(y) {
                        restore(pass);
                        return (None, pass.stats);
                    }
                    end_y = y + body.height;
                    margin = Some(body.margin_bottom);
                    placed.push((body, y));
                }
                let mut new_anchor_y = anchor_y;
                if before {
                    new_anchor_y =
                        end_y + margin.map_or(anchor.margin_top, |m| m.max(anchor.margin_top));
                    end_y = new_anchor_y + anchor.height;
                    margin = Some(anchor.margin_bottom);
                }
                let last_bottom = margin.unwrap_or(0.0);
                let new_end = end_y + last_bottom;
                let dy = match next_seam {
                    Some((next_y, next_top)) => (end_y + last_bottom.max(next_top)) - next_y,
                    None => new_end - old_end,
                };
                if ![new_anchor_y, new_end, dy.abs(), old_height + dy]
                    .into_iter()
                    .all(is_exact_f32_int)
                {
                    restore(pass);
                    return (None, pass.stats);
                }
                (Some((anchor, new_anchor_y, placed, dy)), pass.stats)
            },
        );
        let Some((new_anchor, new_anchor_y, placed, dy)) = placed else {
            return Err((Rc::new(layout), stats.laid_out));
        };
        let new_blocks: Vec<FlowBlock> = new_nodes
            .iter()
            .zip(placed)
            .enumerate()
            .map(|(i, (node, (body, y)))| FlowBlock {
                block_id: node.id.clone(),
                is_title_block: false,
                x: 0.0,
                y,
                has_gutter_chevron: node_has_gutter_chevron(
                    body.kind,
                    node,
                    new_nodes.get(i + 1).or(if before {
                        Some(anchor_node)
                    } else {
                        next_visible
                    }),
                ),
                args: args_for(node),
                body,
            })
            .collect();

        let anchor_next = if before {
            next_visible
        } else {
            new_nodes.first()
        };
        let anchor_chevron = node_has_gutter_chevron(new_anchor.kind, anchor_node, anchor_next);
        let blk0 = &mut layout.blocks[flow_idx];
        blk0.y = new_anchor_y;
        blk0.body = new_anchor;
        blk0.args = args_for(anchor_node);
        blk0.has_gutter_chevron = anchor_chevron;

        let old_len = layout.blocks.len();
        let tail_start = flow_idx + 1 + k;
        let insert_at = flow_idx + usize::from(!before);
        layout.blocks.splice(insert_at..insert_at, new_blocks);
        if dy != 0.0 {
            for block in &mut layout.blocks[tail_start..] {
                block.y += dy;
            }
        }
        layout.height = old_height + dy;
        if flow_idx > 0
            && let Some(prev_node) = prev_visible
            && let Some(prev_blk) = layout.blocks.get_mut(flow_idx - 1)
            && prev_blk.block_id == prev_node.id
        {
            let next = if before {
                new_nodes.first()
            } else {
                Some(anchor_node)
            };
            prev_blk.has_gutter_chevron =
                node_has_gutter_chevron(prev_blk.body.kind, prev_node, next);
        }

        layout.lookup.patch_after_splice(
            &layout.blocks,
            old_len,
            insert_at,
            0,
            k,
            flow_idx..(flow_idx + 1 + k),
            dy,
            true,
        );
        layout.stats = FlowStats {
            laid_out: stats.laid_out,
            reused: layout.blocks.len().saturating_sub(stats.laid_out),
        };
        #[cfg(test)]
        INSERT_BATCH_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
        Ok(Rc::new(layout))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::{
        read::{BlockContent, NoteDisplayMode, PageSnapshot, RichText, TextAlign},
        schema::{ListType, ParagraphType},
    };
    use ui::{AppContext as _, Application, EmptyView, HeadlessPlatform, WindowOptions};
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::block_flow::layout::splice::tests::{
        assert_layouts_exact, expect_err, input, page_of,
    };
    use crate::block_flow::layout::tests::{node, paragraph, rich};
    use crate::block_flow::{EquationDraft, FlowStructuralSplice, ImageSlot};
    use crate::directory::InMemoryDocDirectory;
    use crate::theme::register_bundled_fonts;

    fn note_content() -> BlockContent {
        BlockContent::Note {
            xywh: String::new(),
            display_mode: NoteDisplayMode::Both,
            hidden: false,
            background: serde_json::Value::Null,
        }
    }

    fn list(kind: ListType, text: &str) -> BlockContent {
        BlockContent::List {
            kind,
            checked: false,
            text: rich(text),
            order: None,
            numbered_index: None,
            text_align: None,
            collapsed: false,
        }
    }

    fn mention_text(prefix: &str, member_id: &str) -> RichText {
        let mut attrs = TextAttributes::new();
        attrs.insert(
            "mention".into(),
            Any::Object(Box::new(
                [
                    ("member".into(), Any::String(member_id.into())),
                    ("type".into(), Any::String("User".into())),
                ]
                .into_iter()
                .collect(),
            )),
        );
        RichText {
            plain: format!("{prefix} "),
            delta: vec![
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(prefix.into()),
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(attrs),
                },
            ],
        }
    }

    /// A pasted leaf: plain text, quote, bulleted, to-do, centered text, or a mention.
    fn pasted(id: &str, i: usize) -> BlockNode {
        let text = format!("pasted line {i} with enough words to wrap in a narrow column");
        let (flavour, content) = match i % 6 {
            0 => ("affine:paragraph", paragraph(&text)),
            1 => (
                "affine:paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::Quote,
                    text: rich(&text),
                    text_align: None,
                    collapsed: false,
                },
            ),
            2 => ("affine:list", list(ListType::Bulleted, &text)),
            3 => ("affine:list", list(ListType::Todo, &text)),
            4 => (
                "affine:paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: rich(&text),
                    text_align: Some(TextAlign::Center),
                    collapsed: false,
                },
            ),
            _ => (
                "affine:paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: mention_text(&text, "u-pasted"),
                    text_align: None,
                    collapsed: false,
                },
            ),
        };
        node(id, flavour, content, Vec::new())
    }

    /// Insert `k` pasted leaves after the child at `slot` of note `note_idx` and change the
    /// anchor text. Returns the edited page, the note ID, the anchor ID and the new IDs.
    fn insert_after(
        page: &PageSnapshot,
        note_idx: usize,
        slot: usize,
        k: usize,
    ) -> (PageSnapshot, String, String, Vec<String>) {
        let mut edited = page.clone();
        let note = &mut edited.root.as_mut().unwrap().children[note_idx];
        let anchor_id = note.children[slot].id.clone();
        note.children[slot].content = paragraph("head of the pasted text");
        let ids: Vec<String> = (0..k).map(|i| format!("{anchor_id}-n{i}")).collect();
        for (i, id) in ids.iter().enumerate() {
            note.children.insert(slot + 1 + i, pasted(id, i));
        }
        let note_id = note.id.clone();
        (edited, note_id, anchor_id, ids)
    }

    fn splice<'a>(
        note_id: &'a str,
        slot: usize,
        anchor_id: &'a str,
        ids: &'a [String],
    ) -> FlowStructuralSplice<'a> {
        FlowStructuralSplice::InsertBatch {
            parent_id: note_id,
            slot,
            anchor_id,
            inserted_ids: ids,
            before: false,
        }
    }

    fn full(flow: &mut BlockFlow, input: &FlowInput<'_>, window: &Window) -> FlowLayout {
        flow.layout_with_title_slot(input, window, None, None, true, None)
    }

    /// Compare `got` with a cold layout of `input`: geometry, margins, arguments, chevrons,
    /// carets and hits through `assert_layouts_exact`, and the rebuilt ID lookup.
    fn assert_matches_cold(
        got: &FlowLayout,
        input: &FlowInput<'_>,
        window: &Window,
        check_ids: &[&str],
        label: &str,
    ) {
        let cold = full(&mut BlockFlow::new(), input, window);
        assert_layouts_exact(got, &cold, check_ids, label);
        for (i, (g, w)) in got.blocks.iter().zip(&cold.blocks).enumerate() {
            assert_eq!(
                g.body.margin_top, w.body.margin_top,
                "{label}: [{i}] margin_top"
            );
            assert_eq!(
                g.body.margin_bottom, w.body.margin_bottom,
                "{label}: [{i}] margin_bottom"
            );
            assert_eq!(g.args.align, w.args.align, "{label}: [{i}] align");
            assert_eq!(
                g.args.list_depth, w.args.list_depth,
                "{label}: [{i}] list_depth"
            );
        }
        for &id in check_ids {
            assert_eq!(
                got.position(id),
                cold.position(id),
                "{label}: position({id})"
            );
        }
    }

    fn with_window(run: impl FnOnce(&Window)) {
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                register_bundled_fonts(cx).unwrap();
            });
        let win = app
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)))
            .unwrap();
        app.update(|cx| win.update(cx, |_, window, _| run(window)).unwrap());
    }

    #[test]
    fn insert_batch_splice_10k_head_mid_tail_k1_k49_matches_cold_layout_and_indexes() {
        let titles = BTreeMap::new();
        let images: HashMap<String, ImageSlot> = HashMap::new();
        with_window(|window| {
            let base = page_of(10_000);
            for (slot, k) in [0usize, 5_000, 9_999]
                .into_iter()
                .flat_map(|s| [(s, 1usize), (s, 49)])
            {
                let label = format!("slot{slot}_k{k}");
                let mut flow = BlockFlow::new();
                let prev = Rc::new(full(
                    &mut flow,
                    &input(&base, &titles, &images, ui::Direction::Ltr),
                    window,
                ));
                let weak_prev = Rc::downgrade(&prev);
                assert!(prev.lookup.exact_int_y(), "{label}: exact page pass");
                // Build the indexes before the splice so that it patches them in place.
                assert_eq!(prev.position("p9999"), Some(10_000));
                assert!(prev.cull_index().is_some());
                assert!(prev.audio_block_indices().is_empty());
                let builds_before = crate::block_flow::FlowLookup::build_counts();
                let (edited, note_id, anchor_id, ids) = insert_after(&base, 0, slot, k);
                let edited_input = input(&edited, &titles, &images, ui::Direction::Ltr);
                let hits = INSERT_BATCH_SPLICE_HITS.with(|h| h.get());
                let spliced = flow
                    .relayout_structural_splice(
                        prev,
                        &edited_input,
                        window,
                        splice(&note_id, slot, &anchor_id, &ids),
                        true,
                        None,
                    )
                    .unwrap_or_else(|_| panic!("{label}: expected insert-batch splice hit"));
                assert_eq!(
                    INSERT_BATCH_SPLICE_HITS.with(|h| h.get()),
                    hits + 1,
                    "{label}: hit count"
                );
                assert!(weak_prev.upgrade().is_none(), "{label}: weak ABA guard");
                assert_eq!(spliced.stats.laid_out, k + 1, "{label}: laid out");
                spliced.assert_lookup_matches_cold();
                assert_eq!(spliced.position("p0"), Some(1), "{label}: query p0");
                assert!(spliced.cull_index().is_some(), "{label}: cull kept");
                assert!(
                    spliced.audio_block_indices().is_empty(),
                    "{label}: audio kept"
                );
                assert_eq!(
                    crate::block_flow::FlowLookup::build_counts(),
                    builds_before,
                    "{label}: splice must not rebuild ids/cull/audio"
                );
                for id in &ids {
                    assert!(
                        flow.bodies.contains_key(id.as_str()),
                        "{label}: body cache {id}"
                    );
                }
                let mut check: Vec<&str> = vec![&anchor_id, &ids[0], &ids[k - 1]];
                let prev_id = slot.checked_sub(1).map(|s| format!("p{s}"));
                let next_id = (slot + 1 < 10_000).then(|| format!("p{}", slot + 1));
                check.extend(prev_id.as_deref());
                check.extend(next_id.as_deref());
                assert_matches_cold(&spliced, &edited_input, window, &check, &label);
                assert!(spliced.lookup.exact_int_y(), "{label}: exact after splice");
                let cold = full(&mut BlockFlow::new(), &edited_input, window);
                for id in ["p0", "p4999", "p5001", "p9999"] {
                    assert_eq!(spliced.position(id), cold.position(id), "{label}: {id}");
                }
                assert_eq!(
                    spliced.cull_index().map(|c| c.prefix_bottom.clone()),
                    cold.cull_index().map(|c| c.prefix_bottom.clone()),
                    "{label}: cull index"
                );
                assert_eq!(spliced.audio_block_indices(), cold.audio_block_indices());
                drop(spliced);
                let again = full(&mut flow, &edited_input, window);
                assert_matches_cold(
                    &again,
                    &edited_input,
                    window,
                    &check,
                    &format!("{label}_relayout"),
                );
            }
        });
    }

    #[test]
    fn insert_batch_splice_rtl_narrow_align_quote_list_mention_matches_cold_layout() {
        let titles = BTreeMap::new();
        let images: HashMap<String, ImageSlot> = HashMap::new();
        let dir = InMemoryDocDirectory::default();
        with_window(|window| {
            let base = page_of(40);
            for (direction, width) in [(ui::Direction::Rtl, 320.0), (ui::Direction::Ltr, 320.0)] {
                for (slot, k) in [(0usize, 7usize), (20, 1), (20, 12), (39, 6)] {
                    let label = format!("{direction:?}_slot{slot}_k{k}");
                    let mut base_input = input(&base, &titles, &images, direction);
                    base_input.width = width;
                    base_input.doc_directory = Some(&dir);
                    let mut flow = BlockFlow::new();
                    let prev = Rc::new(full(&mut flow, &base_input, window));
                    let (edited, note_id, anchor_id, ids) = insert_after(&base, 0, slot, k);
                    let mut edited_input = input(&edited, &titles, &images, direction);
                    edited_input.width = width;
                    edited_input.doc_directory = Some(&dir);
                    let spliced = flow
                        .relayout_structural_splice(
                            prev,
                            &edited_input,
                            window,
                            splice(&note_id, slot, &anchor_id, &ids),
                            true,
                            None,
                        )
                        .unwrap_or_else(|_| panic!("{label}: expected insert-batch splice hit"));
                    for (i, id) in ids.iter().enumerate() {
                        assert_eq!(
                            flow.mention_blocks.contains(id),
                            i % 6 == 5,
                            "{label}: mention {id}"
                        );
                    }
                    let check: Vec<&str> = std::iter::once(anchor_id.as_str())
                        .chain(ids.iter().map(String::as_str))
                        .collect();
                    assert_matches_cold(&spliced, &edited_input, window, &check, &label);
                }
            }
        });
    }

    /// Each refused splice leaves the layout as it was and keeps the body cache equal to a cold
    /// layout of the edited page.
    #[test]
    fn insert_batch_splice_fail_closed_guards_keep_layout_and_caches() {
        let titles = BTreeMap::new();
        let images: HashMap<String, ImageSlot> = HashMap::new();
        with_window(|window| {
            let mut embed_page = page_of(6);
            embed_page.root.as_mut().unwrap().children[0]
                .children
                .push(node(
                    "embed0",
                    "affine:embed-linked-doc",
                    BlockContent::EmbedLinkedDoc {
                        page_id: "doc".into(),
                        style: "vertical".into(),
                        caption: String::new(),
                    },
                    Vec::new(),
                ));

            let mut sr_page = page_of(6);
            if let BlockContent::Note { xywh, .. } =
                &mut sr_page.root.as_mut().unwrap().children[0].content
            {
                *xywh = "[10,10,400,400]".into();
            }
            let sr_root = sr_page.root.as_mut().unwrap();
            sr_root.children.push(node(
                "surface0",
                "affine:surface",
                BlockContent::Surface {
                    element_count: 0,
                    elements: Vec::new(),
                },
                vec![node(
                    "frame0",
                    "affine:frame",
                    BlockContent::Frame {
                        title: rich("Frame"),
                        xywh: "[0,0,600,600]".into(),
                    },
                    Vec::new(),
                )],
            ));
            sr_root.children.push(node(
                "note2",
                "affine:note",
                note_content(),
                vec![node(
                    "sr0",
                    "affine:surface-ref",
                    BlockContent::SurfaceRef {
                        reference: "frame0".into(),
                        ref_flavour: "affine:frame".into(),
                        caption: String::new(),
                    },
                    Vec::new(),
                )],
            ));

            let mut heading_page = page_of(8);
            heading_page.root.as_mut().unwrap().children[0].children[1].content =
                BlockContent::Paragraph {
                    kind: ParagraphType::H1,
                    text: rich("Folded"),
                    text_align: None,
                    collapsed: true,
                };

            let mut numbered_page = page_of(6);
            numbered_page.root.as_mut().unwrap().children[0].children[3].content =
                list(ListType::Numbered, "Numbered");

            let mut two_notes = page_of(4);
            let mut second = page_of(3).root.unwrap().children.remove(0);
            second.id = "note-b".into();
            for child in &mut second.children {
                child.id = format!("b-{}", child.id);
            }
            two_notes.root.as_mut().unwrap().children.push(second);

            let plain = page_of(8);
            let plain_edit = insert_after(&plain, 0, 2, 3);

            let with_kind = |content: BlockContent, flavour: &str| {
                let (mut edited, note_id, anchor_id, ids) = plain_edit.clone();
                let child = &mut edited.root.as_mut().unwrap().children[0].children[4];
                child.content = content;
                child.flavour = flavour.into();
                (edited, note_id, anchor_id, ids)
            };
            let numbered_inserted = with_kind(list(ListType::Numbered, "n"), "affine:list");
            let heading_inserted = with_kind(
                BlockContent::Paragraph {
                    kind: ParagraphType::H2,
                    text: rich("h"),
                    text_align: None,
                    collapsed: false,
                },
                "affine:paragraph",
            );
            let empty_batch = {
                let (edited, note_id, anchor_id, _) = plain_edit.clone();
                (edited, note_id, anchor_id, Vec::new())
            };
            let id_mismatch = {
                let (edited, note_id, anchor_id, mut ids) = plain_edit.clone();
                ids.swap(0, 1);
                (edited, note_id, anchor_id, ids)
            };
            let moved = {
                let mut edited = plain.clone();
                let note = &mut edited.root.as_mut().unwrap().children[0];
                let block = note.children.remove(6);
                note.children.insert(3, block);
                (
                    edited,
                    "note".to_owned(),
                    "p2".to_owned(),
                    vec!["p6".to_owned()],
                )
            };

            // (label, page before, edit, refused laid-out count, preedit, equation draft, shared)
            #[allow(clippy::type_complexity)]
            let cases: Vec<(
                &str,
                &PageSnapshot,
                (PageSnapshot, String, String, Vec<String>),
                usize,
                bool,
                bool,
                bool,
            )> = vec![
                ("empty_batch", &plain, empty_batch, 0, false, false, false),
                (
                    "embedded_doc",
                    &embed_page,
                    insert_after(&embed_page, 0, 1, 2),
                    0,
                    false,
                    false,
                    false,
                ),
                (
                    "surface_ref",
                    &sr_page,
                    insert_after(&sr_page, 0, 1, 2),
                    0,
                    false,
                    false,
                    false,
                ),
                (
                    "collapsed_heading",
                    &heading_page,
                    insert_after(&heading_page, 0, 3, 2),
                    0,
                    false,
                    false,
                    false,
                ),
                (
                    "numbered_next",
                    &numbered_page,
                    insert_after(&numbered_page, 0, 2, 2),
                    0,
                    false,
                    false,
                    false,
                ),
                (
                    "numbered_inserted",
                    &plain,
                    numbered_inserted,
                    0,
                    false,
                    false,
                    false,
                ),
                (
                    "heading_inserted",
                    &plain,
                    heading_inserted,
                    0,
                    false,
                    false,
                    false,
                ),
                (
                    "multi_note_tail",
                    &two_notes,
                    insert_after(&two_notes, 0, 3, 2),
                    0,
                    false,
                    false,
                    false,
                ),
                ("id_mismatch", &plain, id_mismatch, 0, false, false, false),
                ("moved_block", &plain, moved, 0, false, false, false),
                (
                    "shared_rc",
                    &plain,
                    plain_edit.clone(),
                    0,
                    false,
                    false,
                    true,
                ),
                (
                    "text_preedit",
                    &plain,
                    plain_edit.clone(),
                    0,
                    true,
                    false,
                    false,
                ),
                (
                    "equation_draft",
                    &plain,
                    plain_edit.clone(),
                    0,
                    false,
                    true,
                    false,
                ),
            ];
            for (
                label,
                before,
                (edited, note_id, anchor_id, ids),
                laid,
                with_preedit,
                with_draft,
                shared,
            ) in cases
            {
                let mut flow = BlockFlow::new();
                let prev = Rc::new(full(
                    &mut flow,
                    &input(before, &titles, &images, ui::Direction::Ltr),
                    window,
                ));
                let keep = shared.then(|| prev.clone());
                let (len, height) = (prev.blocks.len(), prev.height);
                let slot = edited
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| n.id == note_id)
                    .map_or(0, |note| {
                        note.children
                            .iter()
                            .position(|n| n.id == anchor_id)
                            .unwrap_or(0)
                    });
                let preedit = with_preedit.then(|| TextPreedit {
                    block_id: anchor_id.clone(),
                    text: rich("ime"),
                    hidden_blocks: Vec::new(),
                });
                let draft = EquationDraft::Block {
                    block_id: anchor_id.clone(),
                    latex: "x^2".into(),
                };
                let mut edited_input = input(&edited, &titles, &images, ui::Direction::Ltr);
                if with_draft {
                    edited_input.equation_draft = Some(&draft);
                }
                let hits = INSERT_BATCH_SPLICE_HITS.with(|h| h.get());
                let (returned, laid_out) = expect_err(
                    flow.relayout_structural_splice(
                        prev,
                        &edited_input,
                        window,
                        splice(&note_id, slot, &anchor_id, &ids),
                        true,
                        preedit.as_ref(),
                    ),
                    label,
                );
                assert_eq!(laid_out, laid, "{label}: laid out before the refusal");
                assert_eq!(
                    INSERT_BATCH_SPLICE_HITS.with(|h| h.get()),
                    hits,
                    "{label}: no hit"
                );
                assert_eq!(
                    (returned.blocks.len(), returned.height),
                    (len, height),
                    "{label}: layout kept"
                );
                drop((returned, keep));
                let plain_input = input(&edited, &titles, &images, ui::Direction::Ltr);
                let again = full(&mut flow, &plain_input, window);
                assert_matches_cold(&again, &plain_input, window, &[], label);
            }
        });
    }

    /// A 16.6 px font gives `y` values with fractions, where a shifted tail can round away
    /// from a new pass. A late refusal puts the body cache and the mention set back.
    #[test]
    fn insert_batch_splice_refuses_inexact_y_duplicates_expanded_and_restores_caches() {
        let titles = BTreeMap::new();
        let images: HashMap<String, ImageSlot> = HashMap::new();
        let dir = InMemoryDocDirectory::default();
        let odd = crate::block_flow::EditorTypography::new(Default::default(), 16.6);
        with_window(|window| {
            // 1. A page pass with fractional `y` values refuses the splice before any work.
            let base = page_of(10_000);
            let mut edited = base.clone();
            let ids: Vec<String> = (0..49).map(|i| format!("short{i}")).collect();
            let note = &mut edited.root.as_mut().unwrap().children[0];
            for (i, id) in ids.iter().enumerate() {
                let short = node(
                    id.as_str(),
                    "affine:paragraph",
                    paragraph("short"),
                    Vec::new(),
                );
                note.children.insert(1 + i, short);
            }
            let mut base_input = input(&base, &titles, &images, ui::Direction::Ltr);
            base_input.typography = Some(odd.clone());
            let mut edited_input = input(&edited, &titles, &images, ui::Direction::Ltr);
            edited_input.typography = Some(odd.clone());
            let mut flow = BlockFlow::new();
            let prev = Rc::new(full(&mut flow, &base_input, window));
            assert!(!prev.lookup.exact_int_y(), "16.6 px gives fractional y");
            let hits = INSERT_BATCH_SPLICE_HITS.with(|h| h.get());
            let (returned, laid) = expect_err(
                flow.relayout_structural_splice(
                    prev,
                    &edited_input,
                    window,
                    splice("note", 0, "p0", &ids),
                    true,
                    None,
                ),
                "inexact_y",
            );
            assert_eq!(laid, 0);
            assert_eq!(INSERT_BATCH_SPLICE_HITS.with(|h| h.get()), hits);
            assert!(ids.iter().all(|id| !flow.bodies.contains_key(id.as_str())));
            drop(returned);
            let again = full(&mut flow, &edited_input, window);
            assert_matches_cold(
                &again,
                &edited_input,
                window,
                &["p0", "short48", "p9999"],
                "inexact_y",
            );

            // 2. A new anchor body with a fraction refuses late and restores the caches.
            let mut page = page_of(8);
            page.root.as_mut().unwrap().children[0].children[2].content = BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: mention_text("anchor", "u-anchor"),
                text_align: None,
                collapsed: false,
            };
            let mut page_input = input(&page, &titles, &images, ui::Direction::Ltr);
            page_input.doc_directory = Some(&dir);
            let mut flow = BlockFlow::new();
            let prev = Rc::new(full(&mut flow, &page_input, window));
            assert!(prev.lookup.exact_int_y());
            assert!(flow.mention_blocks.contains("p2"));
            let old_body = flow.bodies["p2"].1.clone();
            let mentions = flow.mention_blocks.clone();
            let (len, height) = (prev.blocks.len(), prev.height);
            let (edited, note_id, anchor_id, ids) = insert_after(&page, 0, 2, 3);
            let mut late_input = input(&edited, &titles, &images, ui::Direction::Ltr);
            late_input.doc_directory = Some(&dir);
            late_input.typography = Some(odd.clone());
            let hits = INSERT_BATCH_SPLICE_HITS.with(|h| h.get());
            let (returned, laid) = expect_err(
                flow.relayout_structural_splice(
                    prev,
                    &late_input,
                    window,
                    splice(&note_id, 2, &anchor_id, &ids),
                    true,
                    None,
                ),
                "late_refusal",
            );
            assert_eq!(laid, 1, "only the anchor was laid out");
            assert_eq!(INSERT_BATCH_SPLICE_HITS.with(|h| h.get()), hits);
            assert!(
                Rc::ptr_eq(&flow.bodies["p2"].1, &old_body),
                "anchor cache restored"
            );
            assert!(ids.iter().all(|id| !flow.bodies.contains_key(id.as_str())));
            assert_eq!(flow.mention_blocks, mentions, "mention set restored");
            assert_eq!((returned.blocks.len(), returned.height), (len, height));
            assert!(Rc::ptr_eq(&returned.blocks[3].body, &old_body));
            drop(returned);

            // 3. Duplicate new IDs and a locally expanded anchor refuse before any work.
            let plain = page_of(8);
            let (mut dup, note_id, anchor_id, _) = insert_after(&plain, 0, 2, 2);
            dup.root.as_mut().unwrap().children[0].children[4].id = "p2-n0".into();
            let dup_ids = vec!["p2-n0".to_owned(), "p2-n0".to_owned()];
            let (edited, _, _, ids) = insert_after(&plain, 0, 2, 2);
            for (label, page, ids, expanded) in [
                ("duplicate_ids", &dup, &dup_ids, false),
                ("local_expanded", &edited, &ids, true),
            ] {
                let mut flow = BlockFlow::new();
                let prev = Rc::new(full(
                    &mut flow,
                    &input(&plain, &titles, &images, ui::Direction::Ltr),
                    window,
                ));
                if expanded {
                    flow.local_expanded.insert(anchor_id.clone());
                }
                let page_input = input(page, &titles, &images, ui::Direction::Ltr);
                let (_, laid) = expect_err(
                    flow.relayout_structural_splice(
                        prev,
                        &page_input,
                        window,
                        splice(&note_id, 2, &anchor_id, ids),
                        true,
                        None,
                    ),
                    label,
                );
                assert_eq!(laid, 0, "{label}");
                assert!(
                    ids.iter().all(|id| !flow.bodies.contains_key(id.as_str())),
                    "{label}"
                );
            }
        });
    }

    #[test]
    fn divider_insert_batch_matches_cold_layout_at_both_seams() {
        let (titles, images) = (BTreeMap::new(), HashMap::new());
        with_window(|window| {
            for (before, slot, trailing, title_height) in [
                (true, 0, false, None),
                (true, 0, false, Some(64.0)),
                (true, 2, false, None),
                (false, 2, false, None),
                (false, 5, true, None),
            ] {
                let base = page_of(6);
                let mut edited = base.clone();
                let children = &mut edited.root.as_mut().unwrap().children[0].children;
                let anchor_id = children[slot].id.clone();
                children[slot].content = paragraph("");
                let insert_at = slot + usize::from(!before);
                children.insert(
                    insert_at,
                    node("divider", "affine:divider", BlockContent::Divider, vec![]),
                );
                let mut ids = vec!["divider".to_owned()];
                if trailing {
                    children.push(node("trailing", "affine:paragraph", paragraph(""), vec![]));
                    ids.push("trailing".to_owned());
                }
                let base_input = input(&base, &titles, &images, ui::Direction::Ltr);
                let edit_input = input(&edited, &titles, &images, ui::Direction::Ltr);
                let layout = |flow: &mut BlockFlow, input: &FlowInput<'_>| {
                    flow.layout_with_title_slot(input, window, None, title_height, true, None)
                };
                let mut flow = BlockFlow::new();
                let prev = Rc::new(layout(&mut flow, &base_input));
                let got = flow
                    .relayout_structural_splice(
                        prev,
                        &edit_input,
                        window,
                        FlowStructuralSplice::InsertBatch {
                            parent_id: "note",
                            slot,
                            anchor_id: &anchor_id,
                            inserted_ids: &ids,
                            before,
                        },
                        true,
                        None,
                    )
                    .unwrap_or_else(|_| {
                        panic!("divider splice refused at {slot}, before={before}")
                    });
                let cold = layout(&mut BlockFlow::new(), &edit_input);
                assert_eq!(got.stats.laid_out, 1 + ids.len());
                assert_layouts_exact(&got, &cold, &[&anchor_id], "divider");
                assert_eq!(got.height.to_bits(), cold.height.to_bits());
                for (g, c) in got.blocks.iter().zip(&cold.blocks) {
                    assert_eq!(g.y.to_bits(), c.y.to_bits(), "{}", g.block_id);
                }
                let anchor = got.block(&anchor_id).unwrap();
                assert!(anchor.body.plain.is_empty());
                assert!(anchor.body.text.is_some());
            }
        });
    }

    #[test]
    fn divider_before_refuses_folded_heading_numbered_neighbors_and_fractional_layout() {
        let (titles, images) = (BTreeMap::new(), HashMap::new());
        with_window(|window| {
            for case in ["folded", "numbered before", "numbered after", "fractional"] {
                let mut base = page_of(6);
                let children = &mut base.root.as_mut().unwrap().children[0].children;
                match case {
                    "folded" => {
                        children[1].content = BlockContent::Paragraph {
                            kind: ParagraphType::H1,
                            text: rich("Heading"),
                            text_align: None,
                            collapsed: true,
                        };
                    }
                    "numbered before" => children[1].content = list(ListType::Numbered, "One"),
                    "numbered after" => children[3].content = list(ListType::Numbered, "One"),
                    _ => {}
                }
                let mut edited = base.clone();
                edited.root.as_mut().unwrap().children[0].children.insert(
                    2,
                    node("divider", "affine:divider", BlockContent::Divider, vec![]),
                );
                let typography = (case == "fractional")
                    .then(|| crate::block_flow::EditorTypography::new(Default::default(), 16.6));
                let mut base_input = input(&base, &titles, &images, ui::Direction::Ltr);
                base_input.typography = typography.clone();
                let mut edit_input = input(&edited, &titles, &images, ui::Direction::Ltr);
                edit_input.typography = typography;
                let mut flow = BlockFlow::new();
                let previous = Rc::new(full(&mut flow, &base_input, window));
                let ids = ["divider".to_owned()];
                let (_, laid_out) = expect_err(
                    flow.relayout_structural_splice(
                        previous,
                        &edit_input,
                        window,
                        FlowStructuralSplice::InsertBatch {
                            parent_id: "note",
                            slot: 2,
                            anchor_id: "p2",
                            inserted_ids: &ids,
                            before: true,
                        },
                        true,
                        None,
                    ),
                    case,
                );
                assert_eq!(laid_out, 0, "{case}");
                assert!(!flow.bodies.contains_key("divider"), "{case}");
                let got = full(&mut flow, &edit_input, window);
                assert_matches_cold(&got, &edit_input, window, &[], case);
                let cold = full(&mut BlockFlow::new(), &edit_input, window);
                assert_eq!(got.height.to_bits(), cold.height.to_bits(), "{case}");
                for (g, c) in got.blocks.iter().zip(&cold.blocks) {
                    assert_eq!(g.y.to_bits(), c.y.to_bits(), "{case}: {}", g.block_id);
                }
            }
        });
    }

    fn lines(tag: &str, count: usize) -> BlockContent {
        let text: Vec<String> = (0..count).map(|i| format!("{tag} {i}")).collect();
        paragraph(&text.join("\n"))
    }

    /// At 17 px a line is 24.4375 px high, so 16 lines make a whole 391 px. A callout with 7
    /// lines of its own text adds a fraction to `y` before it stores a whole wrapped height,
    /// and near `y = 2^20` that fraction rounds away. The pass must see the raw height.
    #[test]
    fn insert_batch_splice_refuses_raw_callout_fraction_and_rolls_back_every_new_block() {
        const TITLE: f32 = 1_046_660.0;
        let titles = BTreeMap::new();
        let images: HashMap<String, ImageSlot> = HashMap::new();
        let dir = InMemoryDocDirectory::default();
        let px17 = crate::block_flow::EditorTypography::new(Default::default(), 17.0);
        let titled = |flow: &mut BlockFlow, input: &FlowInput<'_>, window: &Window| {
            flow.layout_with_title_slot(input, window, None, Some(TITLE), true, None)
        };
        let page_with = |children: Vec<BlockNode>| {
            let mut page = page_of(0);
            page.root.as_mut().unwrap().children[0].children = children;
            page
        };
        with_window(|window| {
            // 1. The callout case: the page pass is not exact, so the splice refuses at once.
            let callout = node(
                "callout",
                "affine:callout",
                BlockContent::Callout {
                    icon: "Info".into(),
                    text: rich(
                        &(0..7)
                            .map(|i| format!("own {i}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    ),
                    background_color: None,
                },
                vec![node(
                    "callout-child",
                    "affine:paragraph",
                    lines("child", 16),
                    Vec::new(),
                )],
            );
            let page = page_with(vec![
                node(
                    "anchor",
                    "affine:paragraph",
                    lines("anchor", 64),
                    Vec::new(),
                ),
                node(
                    "spacer",
                    "affine:paragraph",
                    lines("spacer", 16),
                    Vec::new(),
                ),
                callout,
            ]);
            let mut edited = page.clone();
            let note = &mut edited.root.as_mut().unwrap().children[0];
            note.children[0].content = lines("head", 16);
            note.children.insert(
                1,
                node("new0", "affine:paragraph", lines("new", 16), Vec::new()),
            );
            let ids = vec!["new0".to_owned()];
            let mut page_input = input(&page, &titles, &images, ui::Direction::Ltr);
            page_input.typography = Some(px17.clone());
            let mut edited_input = input(&edited, &titles, &images, ui::Direction::Ltr);
            edited_input.typography = Some(px17.clone());
            let mut flow = BlockFlow::new();
            let prev = Rc::new(titled(&mut flow, &page_input, window));
            assert!(
                !prev.lookup.exact_int_y(),
                "raw callout height has a fraction"
            );
            let hits = INSERT_BATCH_SPLICE_HITS.with(|h| h.get());
            let (returned, laid) = expect_err(
                flow.relayout_structural_splice(
                    prev,
                    &edited_input,
                    window,
                    splice("note", 0, "anchor", &ids),
                    true,
                    None,
                ),
                "raw_callout",
            );
            assert_eq!(laid, 0);
            assert_eq!(INSERT_BATCH_SPLICE_HITS.with(|h| h.get()), hits);
            drop(returned);
            let again = titled(&mut flow, &edited_input, window);
            let cold = titled(&mut BlockFlow::new(), &edited_input, window);
            assert_layouts_exact(
                &again,
                &cold,
                &["anchor", "new0", "callout-child"],
                "raw_callout",
            );
            let (got, want) = (
                again.block("callout").unwrap(),
                cold.block("callout").unwrap(),
            );
            assert_eq!(got.body.height.to_bits(), want.body.height.to_bits());
            let (got, want) = (
                again.block("callout-child").unwrap(),
                cold.block("callout-child").unwrap(),
            );
            assert_eq!(got.y.to_bits(), want.y.to_bits());

            // 2. A second new block with a fraction rolls back the first one too.
            let page = page_with(
                (0..4)
                    .map(|i| {
                        node(
                            format!("b{i}"),
                            "affine:paragraph",
                            lines("base", 16),
                            Vec::new(),
                        )
                    })
                    .collect(),
            );
            let mut edited = page.clone();
            let note = &mut edited.root.as_mut().unwrap().children[0];
            note.children[1].content = lines("head", 16);
            let mention_lines = BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: mention_text(
                    &(0..16)
                        .map(|i| format!("m {i}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    "u-new",
                ),
                text_align: None,
                collapsed: false,
            };
            note.children.insert(
                2,
                node("whole", "affine:paragraph", mention_lines, Vec::new()),
            );
            note.children.insert(
                3,
                node(
                    "part",
                    "affine:paragraph",
                    paragraph("one line"),
                    Vec::new(),
                ),
            );
            let ids = vec!["whole".to_owned(), "part".to_owned()];
            let mut page_input = input(&page, &titles, &images, ui::Direction::Ltr);
            page_input.typography = Some(px17.clone());
            page_input.doc_directory = Some(&dir);
            let mut edited_input = input(&edited, &titles, &images, ui::Direction::Ltr);
            edited_input.typography = Some(px17.clone());
            edited_input.doc_directory = Some(&dir);
            let mut flow = BlockFlow::new();
            let prev = Rc::new(titled(&mut flow, &page_input, window));
            assert!(
                prev.lookup.exact_int_y(),
                "16-line blocks are whole at 17 px"
            );
            let old_body = flow.bodies["b1"].1.clone();
            let mentions = flow.mention_blocks.clone();
            let (returned, laid) = expect_err(
                flow.relayout_structural_splice(
                    prev,
                    &edited_input,
                    window,
                    splice("note", 1, "b1", &ids),
                    true,
                    None,
                ),
                "second_block_fraction",
            );
            assert_eq!(laid, 3, "the anchor and both new blocks were laid out");
            assert!(Rc::ptr_eq(&flow.bodies["b1"].1, &old_body));
            assert!(!flow.bodies.contains_key("whole") && !flow.bodies.contains_key("part"));
            assert_eq!(
                flow.mention_blocks, mentions,
                "the mention of the first block is gone"
            );
            assert_eq!(
                returned.blocks.len(),
                4,
                "a title slot replaces the title block"
            );
        });
    }
}

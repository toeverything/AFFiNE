use super::{
    BTreeSet, BlockContent, BlockFlow, BodyArgs, FlowBlock, FlowEnvironment, FlowInput, FlowLayout,
    FlowStats, FlowStructuralSplice, FormFactor, Rc, TextPreedit, Window, is_splice_eligible_kind,
    is_splice_eligible_node, node_has_gutter_chevron, top_level_node_align,
};

impl BlockFlow {
    /// Incrementally splice one top-level page note split or merge into `previous` without
    /// walking untouched blocks.
    ///
    /// Uses [`Rc::try_unwrap`] so shared layouts (for example held by PageFind) fall back
    /// cleanly and weak caches never observe an in-place ABA mutation. Any failed guard leaves
    /// `previous` untouched and returns `Err((previous, laid_out))` for a full page pass.
    pub fn relayout_structural_splice(
        &mut self,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        window: &Window,
        splice: FlowStructuralSplice<'_>,
        calendar_can_add: bool,
        text_preedit: Option<&TextPreedit>,
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        if let FlowStructuralSplice::DeleteRange {
            parent_id,
            slot,
            edited_id,
            removed_ids,
            edited_after,
        } = splice
        {
            return self.relayout_delete_range_splice(
                previous,
                input,
                window,
                parent_id,
                slot,
                edited_id,
                removed_ids,
                edited_after,
                calendar_can_add,
                text_preedit,
            );
        }
        if let FlowStructuralSplice::Reparent {
            note_id,
            inner_id,
            block_id,
            inner_slot,
            indented,
        } = splice
        {
            return self.relayout_reparent_splice(
                previous,
                input,
                window,
                note_id,
                inner_id,
                block_id,
                inner_slot,
                indented,
                calendar_can_add,
                text_preedit,
            );
        }
        if let FlowStructuralSplice::InsertBatch {
            parent_id,
            slot,
            anchor_id,
            inserted_ids,
            before,
        } = splice
        {
            return self.relayout_insert_batch_splice(
                previous,
                input,
                window,
                parent_id,
                slot,
                anchor_id,
                inserted_ids,
                before,
                calendar_can_add,
                text_preedit,
            );
        }
        if let FlowStructuralSplice::ParagraphKind {
            parent_id,
            slot,
            block_id,
        } = splice
        {
            return self.relayout_paragraph_kind_splice(
                previous,
                input,
                window,
                parent_id,
                slot,
                block_id,
                calendar_can_add,
                text_preedit,
            );
        }
        if let FlowStructuralSplice::Reorder {
            parent_id,
            old_slot,
            new_slot,
        } = splice
        {
            return self.relayout_reorder_splice(
                previous,
                input,
                parent_id,
                old_slot,
                new_slot,
                text_preedit,
            );
        }
        if text_preedit.is_some()
            || input.equation_draft.is_some()
            || input.direction != previous.direction
            || input.width != previous.width
        {
            return Err((previous, 0));
        }
        let Some(root) = input.snapshot.root.as_ref() else {
            return Err((previous, 0));
        };
        let (parent_id, slot, b0_id) = match splice {
            FlowStructuralSplice::Split {
                parent_id,
                slot,
                edited_id,
                ..
            } => (parent_id, slot, edited_id),
            FlowStructuralSplice::Merge {
                parent_id,
                slot,
                target_id,
                ..
            } => (parent_id, slot, target_id),
            FlowStructuralSplice::DeleteRange { .. }
            | FlowStructuralSplice::Reparent { .. }
            | FlowStructuralSplice::InsertBatch { .. }
            | FlowStructuralSplice::ParagraphKind { .. }
            | FlowStructuralSplice::Reorder { .. } => {
                return Err((previous, 0));
            }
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
        let Some(b0_node) = note.children.get(slot).filter(|n| {
            n.id == b0_id && is_splice_eligible_node(n, &self.local_collapsed, &self.local_expanded)
        }) else {
            return Err((previous, 0));
        };
        let split_b1_node = match splice {
            FlowStructuralSplice::Split { new_id, .. } => {
                let Some(b1_node) = note.children.get(slot + 1).filter(|n| {
                    n.id == new_id
                        && is_splice_eligible_node(n, &self.local_collapsed, &self.local_expanded)
                }) else {
                    return Err((previous, 0));
                };
                Some(b1_node)
            }
            FlowStructuralSplice::Merge { .. } => None,
            FlowStructuralSplice::DeleteRange { .. }
            | FlowStructuralSplice::Reparent { .. }
            | FlowStructuralSplice::InsertBatch { .. }
            | FlowStructuralSplice::ParagraphKind { .. }
            | FlowStructuralSplice::Reorder { .. } => {
                return Err((previous, 0));
            }
        };
        let Some(flow_idx) = previous.position(b0_id) else {
            return Err((previous, 0));
        };
        let Some(old_b0) = previous.blocks.get(flow_idx) else {
            return Err((previous, 0));
        };
        let old_b0_valid = !previous.lookup.is_folded(b0_id)
            && !old_b0.is_title_block
            && old_b0.x == 0.0
            && old_b0.args.list_depth == 0
            && old_b0.args.width == input.width
            && is_splice_eligible_kind(old_b0.body.kind)
            && self
                .bodies
                .get(b0_id)
                .is_some_and(|(_, body)| Rc::ptr_eq(body, &old_b0.body));
        if !old_b0_valid {
            return Err((previous, 0));
        }
        if let FlowStructuralSplice::Merge { removed_id, .. } = splice {
            let Some(old_b1) = previous.blocks.get(flow_idx + 1) else {
                return Err((previous, 0));
            };
            let old_b1_valid = old_b1.block_id == removed_id
                && !previous.lookup.is_folded(removed_id)
                && !old_b1.is_title_block
                && old_b1.x == 0.0
                && old_b1.args.list_depth == 0
                && old_b1.args.width == input.width
                && is_splice_eligible_kind(old_b1.body.kind)
                && self
                    .bodies
                    .get(removed_id)
                    .is_some_and(|(_, body)| Rc::ptr_eq(body, &old_b1.body));
            if !old_b1_valid {
                return Err((previous, 0));
            }
        }
        let (after_slot, after_flow_idx) = match splice {
            FlowStructuralSplice::Split { .. } => (slot + 2, flow_idx + 1),
            FlowStructuralSplice::Merge { .. } => (slot + 1, flow_idx + 2),
            FlowStructuralSplice::DeleteRange { .. }
            | FlowStructuralSplice::Reparent { .. }
            | FlowStructuralSplice::InsertBatch { .. }
            | FlowStructuralSplice::ParagraphKind { .. }
            | FlowStructuralSplice::Reorder { .. } => {
                return Err((previous, 0));
            }
        };
        let next_visible = note
            .children
            .get(after_slot..)
            .unwrap_or_default()
            .iter()
            .find(|n| !n.is_edgeless_only());
        match next_visible {
            Some(next_node) => {
                let matches_next = previous.blocks.get(after_flow_idx).is_some_and(|b| {
                    b.block_id == next_node.id
                        && !b.is_title_block
                        && b.x == 0.0
                        && b.args.list_depth == 0
                        && b.args.width == input.width
                });
                if !matches_next {
                    return Err((previous, 0));
                }
            }
            None => {
                if after_flow_idx != previous.blocks.len() {
                    return Err((previous, 0));
                }
            }
        }
        let mut layout = match Rc::try_unwrap(previous) {
            Ok(layout) => layout,
            Err(previous) => return Err((previous, 0)),
        };

        let default_align = self
            .container_text_style
            .default_align
            .unwrap_or_else(|| input.start_align());
        let args0 = BodyArgs {
            width: input.width,
            list_depth: 0,
            align: top_level_node_align(b0_node, default_align),
        };
        let args1 = split_b1_node.map(|b1| BodyArgs {
            width: input.width,
            list_depth: 0,
            align: top_level_node_align(b1, default_align),
        });
        let mut dirty = BTreeSet::new();
        dirty.insert(b0_node.id.clone());
        if let Some(b1) = split_b1_node {
            dirty.insert(b1.id.clone());
        }
        let phone_calendar_can_add = calendar_can_add && input.form_factor == FormFactor::Phone;
        let (new_b0_body, new_b1_body, stats) = self.with_pass(
            input,
            window,
            Some(&dirty),
            (0, BTreeSet::new()),
            None,
            |pass, env_fp| {
                let env = FlowEnvironment::new(env_fp, phone_calendar_can_add);
                let body0 = pass.body_for(b0_node, args0, env);
                let body1 = split_b1_node
                    .zip(args1)
                    .map(|(b1, a1)| pass.body_for(b1, a1, env));
                (body0, body1, pass.stats)
            },
        );
        if new_b0_body.margin_top != layout.blocks[flow_idx].body.margin_top {
            return Err((Rc::new(layout), stats.laid_out));
        }

        let b0_y = layout.blocks[flow_idx].y;
        let (b1_y, last_y, last_h, last_mb, old_end) = if let Some(ref b1) = new_b1_body {
            let b0 = &layout.blocks[flow_idx];
            let y1 = b0_y + new_b0_body.height + new_b0_body.margin_bottom.max(b1.margin_top);
            (
                Some(y1),
                y1,
                b1.height,
                b1.margin_bottom,
                b0.y + b0.body.height + b0.body.margin_bottom,
            )
        } else {
            let b1 = &layout.blocks[flow_idx + 1];
            (
                None,
                b0_y,
                new_b0_body.height,
                new_b0_body.margin_bottom,
                b1.y + b1.body.height + b1.body.margin_bottom,
            )
        };
        let dy = if let Some(next_blk) = layout.blocks.get(after_flow_idx) {
            last_y + last_h + last_mb.max(next_blk.body.margin_top) - next_blk.y
        } else {
            (last_y + last_h + last_mb) - old_end
        };

        let blk0 = &mut layout.blocks[flow_idx];
        blk0.has_gutter_chevron =
            node_has_gutter_chevron(new_b0_body.kind, b0_node, split_b1_node.or(next_visible));
        blk0.body = new_b0_body;
        blk0.args = args0;

        let old_len = layout.blocks.len();
        let inserted = match (split_b1_node, new_b1_body, args1, b1_y) {
            (Some(b1_node), Some(b1_body), Some(a1), Some(y1)) => {
                let chevron = node_has_gutter_chevron(b1_body.kind, b1_node, next_visible);
                layout.blocks.insert(
                    flow_idx + 1,
                    FlowBlock {
                        block_id: b1_node.id.clone(),
                        is_title_block: false,
                        x: 0.0,
                        y: y1,
                        has_gutter_chevron: chevron,
                        args: a1,
                        body: b1_body,
                    },
                );
                1usize
            }
            _ => {
                layout.blocks.remove(flow_idx + 1);
                if let FlowStructuralSplice::Merge { removed_id, .. } = splice {
                    self.bodies.remove(removed_id);
                    self.local_expanded.remove(removed_id);
                }
                0usize
            }
        };
        let tail_start = flow_idx + 1 + inserted;

        if dy != 0.0 {
            for block in &mut layout.blocks[tail_start..] {
                block.y += dy;
            }
            layout.height += dy;
        }
        if flow_idx > 0
            && let Some(prev_node) = note.children[..slot]
                .iter()
                .rev()
                .find(|n| !n.is_edgeless_only())
            && let Some(prev_blk) = layout.blocks.get_mut(flow_idx - 1)
            && prev_blk.block_id == prev_node.id
        {
            prev_blk.has_gutter_chevron =
                node_has_gutter_chevron(prev_blk.body.kind, prev_node, Some(b0_node));
        }

        layout.lookup.patch_after_splice(
            &layout.blocks,
            old_len,
            flow_idx + 1,
            1 - inserted,
            inserted,
            flow_idx..tail_start,
            dy,
            false,
        );
        layout.stats = FlowStats {
            laid_out: stats.laid_out,
            reused: layout.blocks.len().saturating_sub(stats.laid_out),
        };
        Ok(Rc::new(layout))
    }
}

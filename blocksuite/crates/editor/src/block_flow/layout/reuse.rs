use super::{
    BTreeSet, BlockAlign, BlockBody, BlockContent, BlockFlow, BlockNode, BodyArgs, FlowBlock,
    FlowEnvironment, FlowInput, FlowKind, FlowLayout, FlowLookup, FlowPass, FlowStats,
    FlowStructuralSplice, FormFactor, Rc, TextPreedit, Window, node_has_gutter_chevron,
};

fn is_splice_eligible_node(
    node: &BlockNode,
    local_collapsed: &BTreeSet<String>,
    local_expanded: &BTreeSet<String>,
) -> bool {
    if !node.children.is_empty()
        || node.is_edgeless_only()
        || node.heading_level().is_some()
        || local_collapsed.contains(&node.id)
        || local_expanded.contains(&node.id)
    {
        return false;
    }
    match &node.content {
        BlockContent::Paragraph {
            kind,
            collapsed: false,
            ..
        } => kind.heading_level().is_none(),
        BlockContent::List {
            kind,
            collapsed: false,
            ..
        } => *kind != blocksuite_playground_doc::schema::ListType::Numbered,
        _ => false,
    }
}

fn is_splice_eligible_kind(kind: FlowKind) -> bool {
    match kind {
        FlowKind::Paragraph(paragraph_type) => paragraph_type.heading_level().is_none(),
        FlowKind::List(list_type) => {
            list_type != blocksuite_playground_doc::schema::ListType::Numbered
        }
        _ => false,
    }
}

fn top_level_node_align(node: &BlockNode, default_align: BlockAlign) -> BlockAlign {
    match &node.content {
        BlockContent::Paragraph { text_align, .. } | BlockContent::List { text_align, .. } => {
            text_align.unwrap_or(default_align)
        }
        _ => default_align,
    }
}

/// Reverse index from projected local Notes, EdgelessText blocks and their children to referencing
/// `affine:surface-ref` block IDs, enabling O(|dirty|) single-keystroke invalidation.
#[derive(Default)]
pub(super) struct SurfaceRefReverseIndex {
    projected_notes: std::collections::HashMap<String, Vec<String>>,
    projected_blocks: std::collections::HashMap<String, Vec<String>>,
}

impl SurfaceRefReverseIndex {
    pub(super) fn rebuild(
        &mut self,
        bodies: &std::collections::HashMap<String, (u64, Rc<BlockBody>)>,
        input: &FlowInput<'_>,
    ) {
        self.projected_notes.clear();
        self.projected_blocks.clear();
        for (sr_id, (_, body)) in bodies {
            if body.kind != FlowKind::SurfaceRef {
                continue;
            }
            let Some(node) = input.snapshot.block(sr_id) else {
                continue;
            };
            let BlockContent::SurfaceRef { reference, .. } = &node.content else {
                continue;
            };
            super::for_each_surface_ref_preview_block(
                input.snapshot,
                input.doc_directory,
                reference,
                sr_id,
                |owner_snapshot, block| {
                    if owner_snapshot.doc_id != input.snapshot.doc_id {
                        return;
                    }
                    if matches!(block.content, BlockContent::Note { .. }) {
                        let entry = self.projected_notes.entry(block.id.clone()).or_default();
                        if !entry.contains(sr_id) {
                            entry.push(sr_id.clone());
                        }
                    }
                    for descendant in block.walk() {
                        let blk_entry = self
                            .projected_blocks
                            .entry(descendant.id.clone())
                            .or_default();
                        if !blk_entry.contains(sr_id) {
                            blk_entry.push(sr_id.clone());
                        }
                    }
                },
            );
        }
    }
}

impl BlockFlow {
    pub(super) fn expand_dirty_surface_refs(
        &self,
        dirty_set: &BTreeSet<String>,
    ) -> Option<BTreeSet<String>> {
        let extra = self.surface_refs_affected_by_blocks(dirty_set);
        if extra.is_empty() {
            None
        } else {
            let mut merged = dirty_set.clone();
            merged.extend(extra);
            Some(merged)
        }
    }

    pub(super) fn has_surface_ref_affected_by_note(&self, note_id: &str) -> bool {
        if self.surface_ref_index.projected_notes.is_empty() {
            return false;
        }
        self.surface_ref_index
            .projected_notes
            .get(note_id)
            .is_some_and(|srs| !srs.is_empty())
    }

    pub(super) fn surface_refs_affected_by_blocks(
        &self,
        dirty_block_ids: &BTreeSet<String>,
    ) -> Vec<String> {
        if self.surface_ref_index.projected_blocks.is_empty() || dirty_block_ids.is_empty() {
            return Vec::new();
        }
        let mut affected = Vec::new();
        for block_id in dirty_block_ids {
            if let Some(srs) = self.surface_ref_index.projected_blocks.get(block_id) {
                affected.extend(srs.iter().cloned());
            }
        }
        affected
    }

    /// Lay the one block that `dirty` names out again inside `layout`. `layout` is the result of
    /// the previous page pass ([`Self::layout_with_title_slot`]) over the same environment and
    /// block tree, as for a pass with `dirty`. The new body replaces the old one only when the
    /// kind, the size, the margins and the scroll area stay the same, so all other blocks keep
    /// their place.
    ///
    /// Returns an error and keeps `layout` when `dirty` names more than one block, when the block
    /// is not a body block of `layout`, when the cached body of the block is not the body that
    /// `layout` shows (a callout sized around its children, or a pass of another flow since),
    /// or when the new body changes the placement. Then the caller runs the page pass, which
    /// reuses the body laid out here. The error is the number of bodies laid out here, which
    /// the caller adds to the `laid_out` count of that pass.
    pub fn relayout_in_place(
        &mut self,
        layout: &mut FlowLayout,
        input: &FlowInput<'_>,
        window: &Window,
        dirty: &BTreeSet<String>,
        calendar_can_add: bool,
        text_preedit: Option<&TextPreedit>,
    ) -> Result<(), usize> {
        let mut ids = dirty.iter();
        let (Some(id), None) = (ids.next(), ids.next()) else {
            return Err(0);
        };
        if !self.surface_refs_affected_by_blocks(dirty).is_empty() {
            return Err(0);
        }
        let Some(idx) = layout
            .position(id)
            .filter(|&idx| layout.blocks.get(idx).is_some_and(|b| !b.is_title_block))
        else {
            return Err(0);
        };
        let old = &layout.blocks[idx];
        let shown = self
            .bodies
            .get(id)
            .is_some_and(|(_, body)| Rc::ptr_eq(body, &old.body));
        let Some(node) = input.snapshot.block(id).filter(|_| shown) else {
            return Err(0);
        };
        let args = old.args;
        let phone_calendar_can_add = calendar_can_add && input.form_factor == FormFactor::Phone;
        let (body, stats) = self.with_pass(
            input,
            window,
            Some(dirty),
            (0, BTreeSet::new()),
            text_preedit,
            |pass, env_fp| {
                let env = FlowEnvironment::new(env_fp, phone_calendar_can_add);
                (pass.body_for(node, args, env), pass.stats)
            },
        );
        let old = &layout.blocks[idx].body;
        let same_placement = body.kind == old.kind
            && body.width == old.width
            && body.height == old.height
            && body.margin_top == old.margin_top
            && body.margin_bottom == old.margin_bottom
            && body.code_scroll == old.code_scroll;
        if !same_placement {
            return Err(stats.laid_out);
        }
        layout.blocks[idx].body = body;
        layout.stats = FlowStats {
            laid_out: stats.laid_out,
            reused: layout.blocks.len() - stats.laid_out,
        };
        Ok(())
    }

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
        };
        let Some(flow_idx) = previous.position(b0_id) else {
            return Err((previous, 0));
        };
        let Some(old_b0) = previous.blocks.get(flow_idx) else {
            return Err((previous, 0));
        };
        let old_b0_valid = !old_b0.is_title_block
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
        let (b1_y, last_y, last_h, last_mb, old_last_y, old_last_h, old_last_mb) =
            if let Some(ref b1_body) = new_b1_body {
                let b1_y =
                    b0_y + new_b0_body.height + new_b0_body.margin_bottom.max(b1_body.margin_top);
                let old_b0 = &layout.blocks[flow_idx];
                (
                    Some(b1_y),
                    b1_y,
                    b1_body.height,
                    b1_body.margin_bottom,
                    old_b0.y,
                    old_b0.body.height,
                    old_b0.body.margin_bottom,
                )
            } else {
                let old_b1 = &layout.blocks[flow_idx + 1];
                (
                    None,
                    b0_y,
                    new_b0_body.height,
                    new_b0_body.margin_bottom,
                    old_b1.y,
                    old_b1.body.height,
                    old_b1.body.margin_bottom,
                )
            };
        let dy = if let Some(next_blk) = layout.blocks.get(after_flow_idx) {
            let new_next_y = last_y + last_h + last_mb.max(next_blk.body.margin_top);
            new_next_y - next_blk.y
        } else {
            let old_end = old_last_y + old_last_h + old_last_mb;
            let new_end = last_y + last_h + last_mb;
            new_end - old_end
        };

        let b0_next = split_b1_node.or(next_visible);
        let b0_chevron = node_has_gutter_chevron(new_b0_body.kind, b0_node, b0_next);
        let blk0 = &mut layout.blocks[flow_idx];
        blk0.body = new_b0_body;
        blk0.args = args0;
        blk0.has_gutter_chevron = b0_chevron;

        let tail_start = match (split_b1_node, new_b1_body, args1, b1_y) {
            (Some(b1_node), Some(b1_body), Some(a1), Some(y1)) => {
                let b1_chevron = node_has_gutter_chevron(b1_body.kind, b1_node, next_visible);
                layout.blocks.insert(
                    flow_idx + 1,
                    FlowBlock {
                        block_id: b1_node.id.clone(),
                        is_title_block: false,
                        x: 0.0,
                        y: y1,
                        has_gutter_chevron: b1_chevron,
                        args: a1,
                        body: b1_body,
                    },
                );
                flow_idx + 2
            }
            _ => {
                layout.blocks.remove(flow_idx + 1);
                if let FlowStructuralSplice::Merge { removed_id, .. } = splice {
                    self.bodies.remove(removed_id);
                    self.local_expanded.remove(removed_id);
                }
                flow_idx + 1
            }
        };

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

        layout.lookup = FlowLookup::default();
        layout.stats = FlowStats {
            laid_out: stats.laid_out,
            reused: layout.blocks.len().saturating_sub(stats.laid_out),
        };
        Ok(Rc::new(layout))
    }
}

impl FlowPass<'_> {
    pub(super) fn reuse_clean_body(&mut self, key: &str) -> Option<Rc<BlockBody>> {
        if !self.dirty.is_some_and(|ids| !ids.contains(key)) {
            return None;
        }
        let (_, body) = self.previous.get(key)?;
        self.stats.reused += 1;
        Some(body.clone())
    }

    /// The body of `node` at `args`: the cached body when its fingerprint is unchanged, else a
    /// new layout. Every pass that lays a block body out takes it from here.
    pub(in crate::block_flow) fn body_for(
        &mut self,
        node: &BlockNode,
        args: BodyArgs,
        env: FlowEnvironment,
    ) -> Rc<BlockBody> {
        let BodyArgs {
            width,
            list_depth,
            align,
        } = args;
        let env_fp = env.fingerprint_for(&node.content);
        let list_depth = usize::from(list_depth);
        let (fp, has_mentions) =
            self.node_fingerprint_hash_with_env(node, width, list_depth, align, env_fp);
        if has_mentions {
            self.mention_blocks.insert(node.id.clone());
        } else {
            self.mention_blocks.remove(&node.id);
        }
        self.body_with_previous(&node.id, fp, |pass, previous| {
            if let blocksuite_playground_doc::read::BlockContent::Paragraph { kind, text, .. } =
                &node.content
                && *kind == blocksuite_playground_doc::schema::ParagraphType::Text
                && pass.direction == ui::Direction::Ltr
                && pass.text_preedit.is_none()
                && pass.input.equation_draft.is_none()
            {
                return pass.paragraph_body_with_history(
                    *kind,
                    text,
                    pass.folded(node),
                    width,
                    align,
                    Some((env_fp, previous)),
                );
            }
            pass.block_body(node, width, list_depth, align, env.phone_calendar_can_add)
        })
    }

    pub(super) fn body_with_hash(
        &mut self,
        key: &str,
        fingerprint: u64,
        build: impl FnOnce(&mut Self) -> BlockBody,
    ) -> Rc<BlockBody> {
        self.body_with_previous(key, fingerprint, |pass, _| build(pass))
    }

    fn body_with_previous(
        &mut self,
        key: &str,
        fingerprint: u64,
        build: impl FnOnce(&mut Self, Option<&BlockBody>) -> BlockBody,
    ) -> Rc<BlockBody> {
        let incremental = self.dirty.is_some();
        let (owned_key, previous) = match self.previous.remove_entry(key) {
            Some((owned_key, (prev_fp, body))) if prev_fp == fingerprint => {
                self.stats.reused += 1;
                let target = if incremental {
                    &mut self.previous
                } else {
                    &mut self.next
                };
                target.insert(owned_key, (fingerprint, body.clone()));
                return body;
            }
            Some((owned_key, (_, body))) => (owned_key, Some(body)),
            None => {
                if !incremental
                    && let Some((prev_fp, body)) = self.next.get(key)
                    && *prev_fp == fingerprint
                {
                    self.stats.reused += 1;
                    return body.clone();
                }
                (key.to_string(), None)
            }
        };
        self.stats.laid_out += 1;
        let previous = incremental.then_some(previous.as_deref()).flatten();
        let body = Rc::new(build(self, previous));
        let target = if incremental {
            &mut self.previous
        } else {
            &mut self.next
        };
        target.insert(owned_key, (fingerprint, body.clone()));
        body
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::{
        read::{BlockContent, PageSnapshot, TextAlign},
        schema::ListType,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::block_flow::layout::tests::{large_page, node, paragraph, rich};
    use crate::block_flow::{FlowBlock, ImageSlot};
    use crate::rich_text::{CaretPosition, WrapAffinity};
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    fn input<'a>(
        page: &'a PageSnapshot,
        titles: &'a BTreeMap<String, String>,
        images: &'a HashMap<String, ImageSlot>,
        direction: ui::Direction,
    ) -> FlowInput<'a> {
        FlowInput {
            typography: None,
            snapshot: page,
            width: 450.0,
            theme: PlaygroundTheme::Light,
            page_titles: titles,
            images,
            pdf_previews: None,
            doc_directory: None,
            equation_draft: None,
            env_rev: 0,
            direction,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        }
    }

    fn list(text: &str) -> BlockContent {
        BlockContent::List {
            kind: ListType::Bulleted,
            checked: false,
            collapsed: false,
            text: rich(text),
            order: None,
            numbered_index: None,
            text_align: None,
        }
    }

    fn set_text(page: &mut PageSnapshot, id: &str, text: &str) {
        let root = page.root.as_mut().unwrap();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if node.id == id {
                match &mut node.content {
                    BlockContent::Paragraph { text: t, .. }
                    | BlockContent::List { text: t, .. }
                    | BlockContent::Callout { text: t, .. } => *t = rich(text),
                    _ => unreachable!("{id} holds no text"),
                }
                return;
            }
            stack.extend(node.children.iter_mut());
        }
        unreachable!("{id} is not in the page");
    }

    /// `large_page` with a nested list, a centered paragraph, a callout without children, and
    /// Chinese text.
    fn page() -> PageSnapshot {
        let mut page = large_page();
        let blocks = &mut page.root.as_mut().unwrap().children[0].children;
        blocks[10] = node(
            "list",
            "affine:list",
            list("a"),
            vec![node("list-child", "affine:list", list("a"), vec![])],
        );
        let mut centered = paragraph("a");
        if let BlockContent::Paragraph { text_align, .. } = &mut centered {
            *text_align = Some(TextAlign::Center);
        }
        blocks[11] = node("centered", "affine:paragraph", centered, vec![]);
        blocks[12] = node(
            "lone-callout",
            "affine:callout",
            BlockContent::Callout {
                icon: "Info".into(),
                text: rich("a"),
                background_color: None,
            },
            vec![],
        );
        blocks[13] = node("zh", "affine:paragraph", paragraph("中文"), vec![]);
        page
    }

    fn caret(utf16_offset: u64) -> CaretPosition {
        CaretPosition {
            utf16_offset,
            affinity: WrapAffinity::Downstream,
        }
    }

    /// Compare placement, body geometry, caret and hit geometry, ID lookups, and the cull index.
    fn assert_same_layout(name: &str, got: FlowLayout, want: FlowLayout, target: &str) {
        assert_eq!(got.height, want.height, "{name}");
        assert_eq!(got.width, want.width, "{name}");
        assert_eq!(got.blocks.len(), want.blocks.len(), "{name}");
        let summary = |b: &FlowBlock| {
            (
                b.block_id.clone(),
                b.is_title_block,
                b.rect(),
                b.args,
                b.has_gutter_chevron,
                b.body.kind,
                b.body.margin_top,
                b.body.margin_bottom,
                b.body.code_scroll,
                b.body.plain.clone(),
                b.body.prim_count(),
            )
        };
        for (g, w) in got.blocks.iter().zip(&want.blocks) {
            assert_eq!(summary(g), summary(w), "{name}");
            assert_eq!(
                got.position(&g.block_id),
                want.position(&w.block_id),
                "{name}"
            );
            let len = g.body.plain.encode_utf16().count() as u64;
            for offset in 0..=len {
                assert_eq!(
                    g.caret_rect(caret(offset)),
                    w.caret_rect(caret(offset)),
                    "{name}"
                );
            }
            let r = g.rect();
            for (x, y) in [(r.x + 4.0, r.y + 4.0), (r.right() - 1.0, r.bottom() - 1.0)] {
                assert_eq!(g.hit_text(x, y), w.hit_text(x, y), "{name}");
            }
        }
        let rect = want.block(target).unwrap().rect();
        for (x, y) in [
            (rect.x + 2.0, rect.y + 2.0),
            (rect.right(), rect.bottom() + 3.0),
        ] {
            assert_eq!(got.hit_document(x, y), want.hit_document(x, y), "{name}");
        }
        let (got, want) = (Rc::new(got), Rc::new(want));
        for (y_min, y_max) in [
            (0.0, 400.0),
            (rect.y - 20.0, rect.bottom() + 20.0),
            (want.height - 400.0, want.height),
        ] {
            let ids = |layout: &Rc<FlowLayout>| {
                FlowLayout::blocks_intersecting_y(layout, y_min, y_max)
                    .iter()
                    .map(|b| b.block_id.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(ids(&got), ids(&want), "{name}");
        }
    }

    #[test]
    fn relayout_in_place_matches_a_full_pass_keeps_its_indexes_and_falls_back_on_placement_changes()
    {
        struct Case {
            name: &'static str,
            dirty: &'static [&'static str],
            edit: fn(&mut PageSnapshot),
            preedit: Option<(&'static str, &'static str)>,
            direction: ui::Direction,
            title_height: Option<f32>,
            in_place: bool,
        }
        fn case(
            name: &'static str,
            dirty: &'static [&'static str],
            edit: fn(&mut PageSnapshot),
            in_place: bool,
        ) -> Case {
            Case {
                name,
                dirty,
                edit,
                preedit: None,
                direction: ui::Direction::Ltr,
                title_height: None,
                in_place,
            }
        }
        let cases = [
            case("paragraph", &["p20"], |p| set_text(p, "p20", "ab"), true),
            Case {
                preedit: Some(("zh", "中文输入法")),
                ..case("chinese preedit", &["zh"], |_| {}, true)
            },
            case(
                "nested list",
                &["list-child"],
                |p| set_text(p, "list-child", "ab"),
                true,
            ),
            case(
                "callout child",
                &["callout-text"],
                |p| set_text(p, "callout-text", "ab"),
                true,
            ),
            case(
                "callout without children",
                &["lone-callout"],
                |p| set_text(p, "lone-callout", "ab"),
                true,
            ),
            case(
                "centered",
                &["centered"],
                |p| set_text(p, "centered", "ab"),
                true,
            ),
            Case {
                direction: ui::Direction::Rtl,
                ..case("rtl", &["p20"], |p| set_text(p, "p20", "ab"), true)
            },
            Case {
                title_height: Some(40.0),
                ..case("title slot", &["p20"], |p| set_text(p, "p20", "ab"), true)
            },
            case(
                "callout sized around its children",
                &["callout"],
                |p| set_text(p, "callout", "x"),
                false,
            ),
            case(
                "markdown list shortcut",
                &["p21"],
                |p| p.root.as_mut().unwrap().children[0].children[21].content = list("a"),
                false,
            ),
            case(
                "wrap adds a line",
                &["p20"],
                |p| set_text(p, "p20", &"word ".repeat(40)),
                false,
            ),
            case(
                "two dirty blocks",
                &["p20", "p22"],
                |p| {
                    set_text(p, "p20", "ab");
                    set_text(p, "p22", "ab");
                },
                false,
            ),
            case("page title", &["\0title"], |_| {}, false),
        ];

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let (titles, images) = (BTreeMap::new(), HashMap::new());
                    for case in &cases {
                        let name = case.name;
                        let base = page();
                        let mut edited = base.clone();
                        (case.edit)(&mut edited);
                        let preedit = case.preedit.map(|(block_id, text)| TextPreedit {
                            block_id: block_id.into(),
                            text: rich(text),
                        });
                        let dirty: BTreeSet<String> =
                            case.dirty.iter().map(|id| (*id).to_string()).collect();
                        let lay =
                            |flow: &mut BlockFlow,
                             page: &PageSnapshot,
                             dirty: Option<&BTreeSet<String>>,
                             preedit: Option<&TextPreedit>| {
                                flow.layout_with_title_slot(
                                    &input(page, &titles, &images, case.direction),
                                    window,
                                    dirty,
                                    case.title_height,
                                    true,
                                    preedit,
                                )
                            };

                        let mut flow = BlockFlow::new();
                        let mut layout = lay(&mut flow, &base, None, None);
                        let before: Vec<_> = layout.blocks.iter().map(|b| b.body.clone()).collect();
                        // Build the indexes before the replacement.
                        assert!(layout.position(case.dirty[0]).is_some() || !case.in_place);
                        let cull = layout.cull_index().map(|index| index as *const _);
                        assert!(cull.is_some(), "{name}");
                        let result = flow.relayout_in_place(
                            &mut layout,
                            &input(&edited, &titles, &images, case.direction),
                            window,
                            &dirty,
                            true,
                            preedit.as_ref(),
                        );
                        let done = result.is_ok();
                        assert_eq!(done, case.in_place, "{name}");
                        let reference = lay(&mut BlockFlow::new(), &edited, None, preedit.as_ref());
                        let target = case.dirty[0].trim_start_matches('\0');
                        let target = if reference.block(target).is_some() {
                            target
                        } else {
                            "p20"
                        };
                        if done {
                            assert_eq!(
                                layout.cull_index().map(|index| index as *const _),
                                cull,
                                "{name}: the replacement keeps the cull index"
                            );
                            assert_eq!(layout.stats.laid_out, 1, "{name}");
                            assert_eq!(layout.stats.reused, layout.blocks.len() - 1, "{name}");
                            assert_same_layout(name, layout, reference, target);
                            continue;
                        }
                        assert!(
                            layout
                                .blocks
                                .iter()
                                .zip(&before)
                                .all(|(b, old)| Rc::ptr_eq(&b.body, old)),
                            "{name}: a refused replacement keeps the layout"
                        );
                        let pass = lay(&mut flow, &edited, Some(&dirty), preedit.as_ref());
                        // A body laid out by a refused replacement is not laid out again.
                        if result == Err(1) {
                            assert_eq!(pass.stats.laid_out, 0, "{name}");
                        }
                        assert_same_layout(name, pass, reference, target);
                    }
                })
                .unwrap();
        });
    }

    #[test]
    fn relayout_structural_splice_matches_full_pass_guards_and_bounds_body_cache() {
        use blocksuite_playground_doc::read::NoteDisplayMode;
        use blocksuite_playground_doc::schema::ParagraphType;

        fn make_doc(extra_note: bool) -> PageSnapshot {
            let mut page = large_page();
            let root = page.root.as_mut().unwrap();
            let blocks = &mut root.children[0].children;
            blocks[14] = node(
                "h1-before",
                "affine:paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::H1,
                    text: rich("Heading"),
                    collapsed: false,
                    text_align: None,
                },
                vec![],
            );
            blocks[10] = node(
                "num-1",
                "affine:list",
                BlockContent::List {
                    kind: ListType::Numbered,
                    checked: false,
                    collapsed: false,
                    text: rich("one"),
                    order: Some(1),
                    numbered_index: Some(1),
                    text_align: None,
                },
                vec![],
            );
            blocks[11] = node(
                "nested",
                "affine:list",
                list("parent"),
                vec![node("nested-child", "affine:list", list("child"), vec![])],
            );
            blocks[12] = node("bullet-1", "affine:list", list("bullet item"), vec![]);
            if extra_note {
                root.children.push(node(
                    "note-2",
                    "affine:note",
                    BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: String::new(),
                        background: Default::default(),
                        hidden: false,
                    },
                    vec![node(
                        "n2-p0",
                        "affine:paragraph",
                        paragraph("second note"),
                        vec![],
                    )],
                ));
            }
            page
        }

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let (titles, images) = (BTreeMap::new(), HashMap::new());
                    let lay = |flow: &mut BlockFlow,
                               page: &PageSnapshot,
                               direction: ui::Direction,
                               title_height: Option<f32>| {
                        flow.layout_with_title_slot(
                            &input(page, &titles, &images, direction),
                            window,
                            None,
                            title_height,
                            true,
                            None,
                        )
                    };

                    // 1. Split & Merge parity across start, middle, end, heading-prev, bullet, RTL, title slot, and simulated page slots.
                    struct SpliceCase {
                        name: &'static str,
                        slot: usize,
                        is_split: bool,
                        direction: ui::Direction,
                        title_height: Option<f32>,
                        slot_offset: (f32, f32),
                    }
                    let last_slot = make_doc(false).root.as_ref().unwrap().children[0]
                        .children
                        .len()
                        - 1;
                    let cases = [
                        SpliceCase {
                            name: "split start",
                            slot: 0,
                            is_split: true,
                            direction: ui::Direction::Ltr,
                            title_height: None,
                            slot_offset: (0.0, 0.0),
                        },
                        SpliceCase {
                            name: "split after heading",
                            slot: 15,
                            is_split: true,
                            direction: ui::Direction::Ltr,
                            title_height: None,
                            slot_offset: (0.0, 0.0),
                        },
                        SpliceCase {
                            name: "split middle",
                            slot: 20,
                            is_split: true,
                            direction: ui::Direction::Ltr,
                            title_height: None,
                            slot_offset: (0.0, 0.0),
                        },
                        SpliceCase {
                            name: "split bullet",
                            slot: 12,
                            is_split: true,
                            direction: ui::Direction::Ltr,
                            title_height: None,
                            slot_offset: (0.0, 0.0),
                        },
                        SpliceCase {
                            name: "split end",
                            slot: last_slot,
                            is_split: true,
                            direction: ui::Direction::Ltr,
                            title_height: None,
                            slot_offset: (0.0, 0.0),
                        },
                        SpliceCase {
                            name: "split rtl",
                            slot: 20,
                            is_split: true,
                            direction: ui::Direction::Rtl,
                            title_height: None,
                            slot_offset: (0.0, 0.0),
                        },
                        SpliceCase {
                            name: "split title slot + page slots",
                            slot: last_slot,
                            is_split: true,
                            direction: ui::Direction::Ltr,
                            title_height: Some(40.0),
                            slot_offset: (64.0, 48.0),
                        },
                        SpliceCase {
                            name: "merge start",
                            slot: 0,
                            is_split: false,
                            direction: ui::Direction::Ltr,
                            title_height: None,
                            slot_offset: (0.0, 0.0),
                        },
                        SpliceCase {
                            name: "merge middle",
                            slot: 20,
                            is_split: false,
                            direction: ui::Direction::Ltr,
                            title_height: None,
                            slot_offset: (0.0, 0.0),
                        },
                        SpliceCase {
                            name: "merge end",
                            slot: last_slot - 1,
                            is_split: false,
                            direction: ui::Direction::Ltr,
                            title_height: None,
                            slot_offset: (64.0, 48.0),
                        },
                    ];

                    for case in &cases {
                        let base = make_doc(false);
                        let mut edited = base.clone();
                        let note_id = edited.root.as_ref().unwrap().children[0].id.clone();
                        let (b0_id, second_id) = {
                            let children = &mut edited.root.as_mut().unwrap().children[0].children;
                            if case.is_split {
                                let edited_id = children[case.slot].id.clone();
                                set_text(&mut edited, &edited_id, "first half");
                                let new_id = format!("split-{}", case.slot);
                                let children =
                                    &mut edited.root.as_mut().unwrap().children[0].children;
                                children.insert(
                                    case.slot + 1,
                                    node(
                                        &new_id,
                                        "affine:paragraph",
                                        paragraph(&"wrapped ".repeat(20)),
                                        vec![],
                                    ),
                                );
                                (edited_id, new_id)
                            } else {
                                let target_id = children[case.slot].id.clone();
                                let removed_id = children[case.slot + 1].id.clone();
                                children.remove(case.slot + 1);
                                set_text(&mut edited, &target_id, &"merged ".repeat(16));
                                (target_id, removed_id)
                            }
                        };

                        let mut flow = BlockFlow::new();
                        let mut prev_layout =
                            lay(&mut flow, &base, case.direction, case.title_height);
                        let (top_off, bot_off) = case.slot_offset;
                        if top_off > 0.0 || bot_off > 0.0 {
                            for b in &mut prev_layout.blocks {
                                if !b.is_title_block {
                                    b.y += top_off;
                                }
                            }
                            prev_layout.height += top_off + bot_off;
                        }
                        let prev_rc = Rc::new(prev_layout);
                        // Warm lookup before splice and keep a Weak to verify zero ABA.
                        assert!(prev_rc.position(&b0_id).is_some(), "{}", case.name);
                        let weak_prev = Rc::downgrade(&prev_rc);

                        let splice = if case.is_split {
                            FlowStructuralSplice::Split {
                                parent_id: &note_id,
                                slot: case.slot,
                                edited_id: &b0_id,
                                new_id: &second_id,
                            }
                        } else {
                            FlowStructuralSplice::Merge {
                                parent_id: &note_id,
                                slot: case.slot,
                                target_id: &b0_id,
                                removed_id: &second_id,
                            }
                        };
                        let spliced = flow
                            .relayout_structural_splice(
                                prev_rc,
                                &input(&edited, &titles, &images, case.direction),
                                window,
                                splice,
                                true,
                                None,
                            )
                            .ok()
                            .expect(case.name);
                        assert!(
                            weak_prev.upgrade().is_none(),
                            "{}: old Weak must expire",
                            case.name
                        );
                        assert!(spliced.stats.laid_out <= 2, "{}", case.name);
                        assert_eq!(
                            spliced.stats.laid_out + spliced.stats.reused,
                            spliced.blocks.len(),
                            "{}",
                            case.name
                        );
                        if !case.is_split {
                            assert!(
                                !flow.bodies.contains_key(&second_id),
                                "{}: removed body evicted",
                                case.name
                            );
                        }

                        let mut reference = lay(
                            &mut BlockFlow::new(),
                            &edited,
                            case.direction,
                            case.title_height,
                        );
                        if top_off > 0.0 || bot_off > 0.0 {
                            for b in &mut reference.blocks {
                                if !b.is_title_block {
                                    b.y += top_off;
                                }
                            }
                            reference.height += top_off + bot_off;
                        }
                        let got = Rc::try_unwrap(spliced).ok().unwrap();
                        assert_same_layout(case.name, got, reference, &b0_id);
                    }

                    // 2. Repeated 50x Split + Merge does not leak `flow.bodies`.
                    let mut doc = make_doc(false);
                    let note_id = doc.root.as_ref().unwrap().children[0].id.clone();
                    let mut flow = BlockFlow::new();
                    let mut cur = Rc::new(lay(&mut flow, &doc, ui::Direction::Ltr, None));
                    let initial_bodies = flow.bodies.len();
                    for step in 0..50usize {
                        let new_id = format!("loop-new-{step}");
                        let edited_id = doc.root.as_ref().unwrap().children[0].children[20]
                            .id
                            .clone();
                        doc.root.as_mut().unwrap().children[0].children.insert(
                            21,
                            node(&new_id, "affine:paragraph", paragraph("split"), vec![]),
                        );
                        cur = flow
                            .relayout_structural_splice(
                                cur,
                                &input(&doc, &titles, &images, ui::Direction::Ltr),
                                window,
                                FlowStructuralSplice::Split {
                                    parent_id: &note_id,
                                    slot: 20,
                                    edited_id: &edited_id,
                                    new_id: &new_id,
                                },
                                true,
                                None,
                            )
                            .ok()
                            .expect("loop split");
                        doc.root.as_mut().unwrap().children[0].children.remove(21);
                        cur = flow
                            .relayout_structural_splice(
                                cur,
                                &input(&doc, &titles, &images, ui::Direction::Ltr),
                                window,
                                FlowStructuralSplice::Merge {
                                    parent_id: &note_id,
                                    slot: 20,
                                    target_id: &edited_id,
                                    removed_id: &new_id,
                                },
                                true,
                                None,
                            )
                            .ok()
                            .expect("loop merge");
                    }
                    assert_eq!(
                        flow.bodies.len(),
                        initial_bodies,
                        "50x split+merge must not leak bodies"
                    );

                    // 3. Shared Rc (PageFind), Heading, Numbered, Nested, Preedit, Cross-note all fail closed.
                    let base = make_doc(true);
                    let note_id = base.root.as_ref().unwrap().children[0].id.clone();
                    let mut flow = BlockFlow::new();
                    let prev_rc = Rc::new(lay(&mut flow, &base, ui::Direction::Ltr, None));
                    // 3a. Shared Rc
                    let mut split_doc = base.clone();
                    let p20 = split_doc.root.as_ref().unwrap().children[0].children[20]
                        .id
                        .clone();
                    split_doc.root.as_mut().unwrap().children[0]
                        .children
                        .insert(
                            21,
                            node("shared-new", "affine:paragraph", paragraph("x"), vec![]),
                        );
                    let _extra_holder = prev_rc.clone();
                    assert!(
                        flow.relayout_structural_splice(
                            prev_rc.clone(),
                            &input(&split_doc, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::Split {
                                parent_id: &note_id,
                                slot: 20,
                                edited_id: &p20,
                                new_id: "shared-new",
                            },
                            true,
                            None,
                        )
                        .is_err(),
                        "shared Rc must fail closed"
                    );
                    drop(_extra_holder);

                    // 3b. Active preedit
                    let pre = TextPreedit {
                        block_id: p20.clone(),
                        text: rich("ime"),
                    };
                    let (prev_rc, _) = flow
                        .relayout_structural_splice(
                            prev_rc,
                            &input(&split_doc, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::Split {
                                parent_id: &note_id,
                                slot: 20,
                                edited_id: &p20,
                                new_id: "shared-new",
                            },
                            true,
                            Some(&pre),
                        )
                        .err()
                        .expect("active preedit must fail closed");

                    // 3c. Heading, Numbered, Cross-note boundary
                    let mut h_doc = base.clone();
                    h_doc.root.as_mut().unwrap().children[0].children.insert(
                        15,
                        node("after-h1", "affine:paragraph", paragraph("x"), vec![]),
                    );
                    let (prev_rc, _) = flow
                        .relayout_structural_splice(
                            prev_rc,
                            &input(&h_doc, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::Split {
                                parent_id: &note_id,
                                slot: 14,
                                edited_id: "h1-before",
                                new_id: "after-h1",
                            },
                            true,
                            None,
                        )
                        .err()
                        .expect("heading split must fail closed");

                    let mut num_doc = base.clone();
                    num_doc.root.as_mut().unwrap().children[0].children.insert(
                        11,
                        node("after-num", "affine:paragraph", paragraph("x"), vec![]),
                    );
                    let (prev_rc, _) = flow
                        .relayout_structural_splice(
                            prev_rc,
                            &input(&num_doc, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::Split {
                                parent_id: &note_id,
                                slot: 10,
                                edited_id: "num-1",
                                new_id: "after-num",
                            },
                            true,
                            None,
                        )
                        .err()
                        .expect("numbered list split must fail closed");

                    let end_slot = base.root.as_ref().unwrap().children[0].children.len() - 1;
                    let end_id = base.root.as_ref().unwrap().children[0].children[end_slot]
                        .id
                        .clone();
                    let mut cross_doc = base.clone();
                    cross_doc.root.as_mut().unwrap().children[0]
                        .children
                        .insert(
                            end_slot + 1,
                            node("cross-new", "affine:paragraph", paragraph("x"), vec![]),
                        );
                    let (_prev_rc, _) = flow
                        .relayout_structural_splice(
                            prev_rc,
                            &input(&cross_doc, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::Split {
                                parent_id: &note_id,
                                slot: end_slot,
                                edited_id: &end_id,
                                new_id: "cross-new",
                            },
                            true,
                            None,
                        )
                        .err()
                        .expect("cross-note boundary must fail closed");

                    // 3d. Merge lifting an indented child (`Note -> [A, B(C)]` -> `[A+B, C]`)
                    // must fail closed because `C` had `x > 0.0` in `previous`.
                    let mut lift_base = make_doc(false);
                    {
                        let children = &mut lift_base.root.as_mut().unwrap().children[0].children;
                        children[20] = node("lift-a", "affine:paragraph", paragraph("A"), vec![]);
                        children[21] = node(
                            "lift-b",
                            "affine:paragraph",
                            paragraph("B"),
                            vec![node(
                                "lift-c",
                                "affine:paragraph",
                                paragraph(&"lifted child ".repeat(12)),
                                vec![],
                            )],
                        );
                    }
                    let mut lift_edited = lift_base.clone();
                    {
                        let children = &mut lift_edited.root.as_mut().unwrap().children[0].children;
                        let lifted_c = children[21].children.remove(0);
                        children.remove(21);
                        children[20] = node("lift-a", "affine:paragraph", paragraph("AB"), vec![]);
                        children.insert(21, lifted_c);
                    }
                    let mut lift_flow = BlockFlow::new();
                    let lift_prev =
                        Rc::new(lay(&mut lift_flow, &lift_base, ui::Direction::Ltr, None));
                    assert!(lift_prev.block("lift-c").unwrap().x > 0.0);
                    let (_lift_prev, _) = lift_flow
                        .relayout_structural_splice(
                            lift_prev,
                            &input(&lift_edited, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::Merge {
                                parent_id: &note_id,
                                slot: 20,
                                target_id: "lift-a",
                                removed_id: "lift-b",
                            },
                            true,
                            None,
                        )
                        .err()
                        .expect("merge lifting an indented child must fail closed");
                })
                .unwrap();
        });
    }

    #[test]
    fn has_surface_ref_affected_by_note_checks_index_without_allocation() {
        let mut flow = BlockFlow::new();
        assert!(!flow.has_surface_ref_affected_by_note("note-1"));

        flow.surface_ref_index
            .projected_notes
            .insert("note-empty".into(), Vec::new());
        flow.surface_ref_index
            .projected_notes
            .insert("note-ref".into(), vec!["sref-1".into()]);

        for (note_id, expected) in [
            ("note-missing", false),
            ("note-empty", false),
            ("note-ref", true),
        ] {
            assert_eq!(
                flow.has_surface_ref_affected_by_note(note_id),
                expected,
                "note_id={note_id}"
            );
        }
    }
}

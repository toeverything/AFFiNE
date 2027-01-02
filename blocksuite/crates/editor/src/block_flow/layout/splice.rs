//! Incremental [`FlowLayout`] splice for contiguous same-parent range deletions.

use super::{
    BTreeSet, BlockContent, BlockFlow, BlockNode, BodyArgs, FlowBlock, FlowEnvironment, FlowInput,
    FlowKind, FlowLayout, FlowStats, FormFactor, Rc, TextPreedit, Window,
    insert_splice::is_numbered_list,
    is_exact_f32_int, node_has_gutter_chevron,
    reuse::{is_splice_eligible_kind, is_splice_eligible_node, top_level_node_align},
};

#[cfg(test)]
thread_local! {
    static DELETE_RANGE_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn is_empty_paragraph(node: &BlockNode) -> bool {
    matches!(
        &node.content,
        BlockContent::Paragraph { text, .. } if text.plain.is_empty()
    )
}

impl BlockFlow {
    /// Incrementally splice one contiguous same-parent range deletion into `previous` without
    /// walking untouched blocks.
    ///
    /// When `edited_id` is `Some(id)` and `edited_after` is `false`, `id` stays at `slot` and
    /// `removed_ids` followed it.
    /// When `edited_id` is `Some(id)` and `edited_after` is `true`, `removed_ids` started at
    /// `slot` and `id` immediately followed `removed_ids`, shifting to `slot` after removal.
    /// When `edited_id` is `None`, `removed_ids` started at `slot` and were removed without an
    /// edited anchor block.
    ///
    /// Uses [`Rc::try_unwrap`] so shared layouts fall back cleanly and weak caches never observe
    /// an in-place ABA mutation. Any failed guard leaves `previous` untouched and returns
    /// `Err((previous, laid_out))` for a full page pass.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn relayout_delete_range_splice(
        &mut self,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        window: &Window,
        parent_id: &str,
        slot: usize,
        edited_id: Option<&str>,
        removed_ids: &[String],
        edited_after: bool,
        calendar_can_add: bool,
        text_preedit: Option<&TextPreedit>,
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        if removed_ids.is_empty()
            || (edited_after && edited_id.is_none())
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
        let Some(edited_id) = edited_id else {
            return self.relayout_anchorless_delete_range_splice(
                previous,
                input,
                note,
                slot,
                removed_ids,
            );
        };
        let Some(b0_node) = note.children.get(slot).filter(|n| {
            n.id == edited_id
                && is_splice_eligible_node(n, &self.local_collapsed, &self.local_expanded)
        }) else {
            return Err((previous, 0));
        };

        let (first_removed_flow_idx, edited_flow_idx, after_flow_idx) = if edited_after {
            let Some(first_removed) = previous.position(&removed_ids[0]) else {
                return Err((previous, 0));
            };
            let Some(edited_idx) = first_removed.checked_add(removed_ids.len()) else {
                return Err((previous, 0));
            };
            let Some(after_idx) = edited_idx.checked_add(1) else {
                return Err((previous, 0));
            };
            (first_removed, edited_idx, after_idx)
        } else {
            let Some(edited_idx) = previous.position(edited_id) else {
                return Err((previous, 0));
            };
            let Some(first_removed) = edited_idx.checked_add(1) else {
                return Err((previous, 0));
            };
            let Some(after_idx) = first_removed.checked_add(removed_ids.len()) else {
                return Err((previous, 0));
            };
            (first_removed, edited_idx, after_idx)
        };
        if after_flow_idx > previous.blocks.len() {
            return Err((previous, 0));
        }

        let old_b0 = &previous.blocks[edited_flow_idx];
        let old_b0_valid = old_b0.block_id == edited_id
            && !previous.lookup.is_folded(edited_id)
            && !old_b0.is_title_block
            && old_b0.x == 0.0
            && old_b0.args.list_depth == 0
            && old_b0.args.width == input.width
            && is_splice_eligible_kind(old_b0.body.kind)
            && self
                .bodies
                .get(edited_id)
                .is_some_and(|(_, body)| Rc::ptr_eq(body, &old_b0.body));
        if !old_b0_valid {
            return Err((previous, 0));
        }

        let removed_end_flow_idx = first_removed_flow_idx + removed_ids.len();
        for (removed_id, old_removed) in removed_ids
            .iter()
            .zip(&previous.blocks[first_removed_flow_idx..removed_end_flow_idx])
        {
            let valid = old_removed.block_id == *removed_id
                && !previous.lookup.is_folded(removed_id)
                && !old_removed.is_title_block
                && old_removed.x == 0.0
                && old_removed.args.list_depth == 0
                && old_removed.args.width == input.width
                && (is_splice_eligible_kind(old_removed.body.kind)
                    || old_removed.body.kind == FlowKind::Divider)
                && !self.local_collapsed.contains(removed_id)
                && !self.local_expanded.contains(removed_id)
                && self
                    .bodies
                    .get(removed_id.as_str())
                    .is_some_and(|(_, body)| Rc::ptr_eq(body, &old_removed.body));
            if !valid {
                return Err((previous, 0));
            }
        }

        let prev_visible = note.children[..slot]
            .iter()
            .rev()
            .find(|n| !n.is_edgeless_only());
        let next_visible = note
            .children
            .get(slot + 1..)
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

        if next_visible.is_some_and(is_numbered_list) {
            return Err((previous, 0));
        }

        let top_anchor = if edited_after {
            if self.under_collapsed_heading(&note.children[..slot])
                || prev_visible.is_some_and(is_numbered_list)
            {
                return Err((previous, 0));
            }
            let prev_blk = first_removed_flow_idx
                .checked_sub(1)
                .and_then(|i| previous.blocks.get(i));
            match (prev_visible, prev_blk) {
                (Some(prev_node), Some(blk))
                    if prev_node.children.is_empty()
                        && blk.block_id == prev_node.id
                        && !blk.is_title_block
                        && blk.x == 0.0
                        && blk.args.list_depth == 0
                        && blk.args.width == input.width
                        && is_exact_f32_int(blk.y) =>
                {
                    Some((blk.y + blk.body.height, Some(blk.body.margin_bottom)))
                }
                (None, blk)
                    if blk.is_none_or(|b| b.is_title_block)
                        && !is_empty_paragraph(b0_node)
                        && is_exact_f32_int(previous.blocks[first_removed_flow_idx].y) =>
                {
                    let old_first = &previous.blocks[first_removed_flow_idx];
                    Some((old_first.y - old_first.body.margin_top, None))
                }
                _ => return Err((previous, 0)),
            }
        } else {
            None
        };

        if !previous.lookup.exact_int_y()
            || !is_exact_f32_int(old_b0.y)
            || !is_exact_f32_int(previous.height)
            || top_anchor.is_some_and(|(start_y, _)| !is_exact_f32_int(start_y))
        {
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
        let args0 = BodyArgs {
            width: input.width,
            list_depth: 0,
            align: top_level_node_align(b0_node, default_align),
        };
        let mut dirty = BTreeSet::new();
        dirty.insert(b0_node.id.clone());
        let phone_calendar_can_add = calendar_can_add && input.form_factor == FormFactor::Phone;
        let old_b0 = &layout.blocks[edited_flow_idx];
        let old_last = &layout.blocks[after_flow_idx - 1];
        let next_block = layout.blocks.get(after_flow_idx);
        let (placed, stats) = self.with_pass(
            input,
            window,
            Some(&dirty),
            (0, BTreeSet::new()),
            None,
            |pass, env_fp| {
                let env = FlowEnvironment::new(env_fp, phone_calendar_can_add);
                let old_body = pass.previous.get(edited_id).cloned();
                let old_mention = pass.mention_blocks.contains(edited_id);
                let body = pass.body_for(b0_node, args0, env);
                let bottom = body.margin_bottom;
                let new_b0_y = match top_anchor {
                    Some((start_y, Some(prev_bottom))) => {
                        start_y + prev_bottom.max(body.margin_top)
                    }
                    Some((section_start_y, None)) => section_start_y + body.margin_top,
                    None => old_b0.y,
                };
                let end_y = new_b0_y + body.height;
                let (seam, old_seam) = match next_block {
                    Some(next) => (end_y + bottom.max(next.body.margin_top), next.y),
                    None => (
                        end_y + bottom,
                        old_last.y + old_last.body.height + old_last.body.margin_bottom,
                    ),
                };
                let dy = seam - old_seam;
                let height = layout.height + dy;
                if (!edited_after && body.margin_top != old_b0.body.margin_top)
                    || ![
                        body.margin_top,
                        body.height,
                        bottom,
                        new_b0_y,
                        seam,
                        dy.abs(),
                        height,
                    ]
                    .into_iter()
                    .all(is_exact_f32_int)
                {
                    match old_body {
                        Some(entry) => pass
                            .previous
                            .insert(ui::SharedString::from(edited_id), entry),
                        None => pass.previous.remove(edited_id),
                    };
                    if old_mention {
                        pass.mention_blocks.insert(edited_id.to_owned());
                    } else {
                        pass.mention_blocks.remove(edited_id);
                    }
                    return (None, pass.stats);
                }
                (Some((body, new_b0_y, dy, height)), pass.stats)
            },
        );
        let Some((new_b0_body, new_b0_y, dy, height)) = placed else {
            return Err((Rc::new(layout), stats.laid_out));
        };
        let b0_chevron = node_has_gutter_chevron(new_b0_body.kind, b0_node, next_visible);
        let blk0 = &mut layout.blocks[edited_flow_idx];
        blk0.y = new_b0_y;
        blk0.body = new_b0_body;
        blk0.args = args0;
        blk0.has_gutter_chevron = b0_chevron;

        let old_len = layout.blocks.len();
        layout
            .blocks
            .drain(first_removed_flow_idx..removed_end_flow_idx);
        for removed_id in removed_ids {
            self.bodies.remove(removed_id.as_str());
            self.mention_blocks.remove(removed_id);
            self.local_expanded.remove(removed_id);
        }

        let final_b0_idx = if edited_after {
            first_removed_flow_idx
        } else {
            edited_flow_idx
        };
        let tail_start = final_b0_idx + 1;
        if dy != 0.0 {
            for block in &mut layout.blocks[tail_start..] {
                block.y += dy;
            }
        }
        layout.height = height;
        if final_b0_idx > 0
            && let Some(prev_node) = prev_visible
            && let Some(prev_blk) = layout.blocks.get_mut(final_b0_idx - 1)
            && prev_blk.block_id == prev_node.id
        {
            prev_blk.has_gutter_chevron =
                node_has_gutter_chevron(prev_blk.body.kind, prev_node, Some(b0_node));
        }

        layout.lookup.patch_after_splice(
            &layout.blocks,
            old_len,
            first_removed_flow_idx,
            removed_ids.len(),
            0,
            final_b0_idx..(final_b0_idx + 1),
            dy,
            true,
        );
        layout.stats = FlowStats {
            laid_out: stats.laid_out,
            reused: layout.blocks.len().saturating_sub(stats.laid_out),
        };
        #[cfg(test)]
        DELETE_RANGE_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
        Ok(Rc::new(layout))
    }

    fn relayout_anchorless_delete_range_splice(
        &mut self,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        note: &BlockNode,
        slot: usize,
        removed_ids: &[String],
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        if !previous.lookup.exact_int_y()
            || !is_exact_f32_int(previous.height)
            || slot > note.children.len()
            || self.under_collapsed_heading(&note.children[..slot])
        {
            return Err((previous, 0));
        }
        let Some(first_removed_flow_idx) = previous.position(&removed_ids[0]) else {
            return Err((previous, 0));
        };
        let Some(after_flow_idx) = first_removed_flow_idx.checked_add(removed_ids.len()) else {
            return Err((previous, 0));
        };
        if after_flow_idx > previous.blocks.len() {
            return Err((previous, 0));
        }

        let is_top_level_block = |blk: &FlowBlock, id: &str| {
            blk.block_id == id
                && !blk.is_title_block
                && blk.x == 0.0
                && blk.args.list_depth == 0
                && blk.args.width == input.width
        };

        for (removed_id, old_removed) in removed_ids
            .iter()
            .zip(&previous.blocks[first_removed_flow_idx..after_flow_idx])
        {
            let valid = is_top_level_block(old_removed, removed_id)
                && !previous.lookup.is_folded(removed_id)
                && (is_splice_eligible_kind(old_removed.body.kind)
                    || old_removed.body.kind == FlowKind::Divider)
                && !self.local_collapsed.contains(removed_id)
                && !self.local_expanded.contains(removed_id)
                && self
                    .bodies
                    .get(removed_id.as_str())
                    .is_some_and(|(_, body)| Rc::ptr_eq(body, &old_removed.body));
            if !valid {
                return Err((previous, 0));
            }
        }

        let prev_visible = note.children[..slot]
            .iter()
            .rev()
            .find(|n| !n.is_edgeless_only());
        let next_visible = note
            .children
            .get(slot..)
            .unwrap_or_default()
            .iter()
            .find(|n| !n.is_edgeless_only());
        if prev_visible.is_some_and(is_numbered_list) || next_visible.is_some_and(is_numbered_list)
        {
            return Err((previous, 0));
        }

        let dy = match prev_visible {
            Some(prev_node) => {
                if !prev_node.children.is_empty() || first_removed_flow_idx == 0 {
                    return Err((previous, 0));
                }
                let prev_blk = &previous.blocks[first_removed_flow_idx - 1];
                if !is_top_level_block(prev_blk, &prev_node.id) {
                    return Err((previous, 0));
                }
                match next_visible {
                    Some(next_node) => {
                        let Some(next_blk) = previous
                            .blocks
                            .get(after_flow_idx)
                            .filter(|b| is_top_level_block(b, &next_node.id))
                        else {
                            return Err((previous, 0));
                        };
                        let new_next_y = prev_blk.y
                            + prev_blk.body.height
                            + prev_blk.body.margin_bottom.max(next_blk.body.margin_top);
                        new_next_y - next_blk.y
                    }
                    None => {
                        if after_flow_idx != previous.blocks.len() {
                            return Err((previous, 0));
                        }
                        let old_last = &previous.blocks[after_flow_idx - 1];
                        let old_end =
                            old_last.y + old_last.body.height + old_last.body.margin_bottom;
                        let new_end =
                            prev_blk.y + prev_blk.body.height + prev_blk.body.margin_bottom;
                        new_end - old_end
                    }
                }
            }
            None => {
                // Deleting all visible children of a note fails closed.
                let Some(next_node) = next_visible else {
                    return Err((previous, 0));
                };
                let Some(next_blk) = previous
                    .blocks
                    .get(after_flow_idx)
                    .filter(|b| is_top_level_block(b, &next_node.id))
                else {
                    return Err((previous, 0));
                };
                let first_non_title =
                    usize::from(previous.blocks.first().is_some_and(|b| b.is_title_block));
                if first_removed_flow_idx == first_non_title && is_empty_paragraph(next_node) {
                    return Err((previous, 0));
                }
                let old_first = &previous.blocks[first_removed_flow_idx];
                let section_start_y = old_first.y - old_first.body.margin_top;
                let new_next_y = section_start_y + next_blk.body.margin_top;
                new_next_y - next_blk.y
            }
        };

        let new_height = previous.height + dy;
        if !is_exact_f32_int(dy.abs()) || !is_exact_f32_int(new_height) {
            return Err((previous, 0));
        }

        let mut layout = match Rc::try_unwrap(previous) {
            Ok(layout) => layout,
            Err(previous) => return Err((previous, 0)),
        };

        let old_len = layout.blocks.len();
        layout.blocks.drain(first_removed_flow_idx..after_flow_idx);
        for removed_id in removed_ids {
            self.bodies.remove(removed_id.as_str());
            self.mention_blocks.remove(removed_id);
            self.local_expanded.remove(removed_id);
        }

        if dy != 0.0 {
            for block in &mut layout.blocks[first_removed_flow_idx..] {
                block.y += dy;
            }
            layout.height = new_height;
        }
        if let Some(prev_node) = prev_visible {
            let prev_blk = &mut layout.blocks[first_removed_flow_idx - 1];
            prev_blk.has_gutter_chevron =
                node_has_gutter_chevron(prev_blk.body.kind, prev_node, next_visible);
        }

        layout.lookup.patch_after_splice(
            &layout.blocks,
            old_len,
            first_removed_flow_idx,
            removed_ids.len(),
            0,
            first_removed_flow_idx..first_removed_flow_idx,
            dy,
            true,
        );
        layout.stats = FlowStats {
            laid_out: 0,
            reused: layout.blocks.len(),
        };
        #[cfg(test)]
        DELETE_RANGE_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
        Ok(Rc::new(layout))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::{
        read::{BlockContent, NoteDisplayMode, PageSnapshot, RichText},
        schema::{ListType, ParagraphType},
    };
    use ui::{AppContext as _, Application, EmptyView, HeadlessPlatform, WindowOptions};
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::block_flow::layout::tests::{node, paragraph, rich};
    use crate::block_flow::{EquationDraft, FlowStructuralSplice, ImageSlot};
    use crate::directory::InMemoryDocDirectory;
    use crate::rich_text::{CaretPosition, WrapAffinity};
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    pub(in crate::block_flow::layout) fn page_of(count: usize) -> PageSnapshot {
        let children = (0..count)
            .map(|i| {
                node(
                    format!("p{i}"),
                    "affine:paragraph",
                    paragraph(&format!("paragraph {i} body text")),
                    Vec::new(),
                )
            })
            .collect();
        let note = node(
            "note",
            "affine:note",
            BlockContent::Note {
                xywh: String::new(),
                display_mode: NoteDisplayMode::Both,
                hidden: false,
                background: serde_json::Value::Null,
            },
            children,
        );
        PageSnapshot {
            doc_id: "doc".into(),
            root: Some(node(
                "root",
                "affine:page",
                BlockContent::Page {
                    title: rich("Delete Splice"),
                },
                vec![note],
            )),
            detached: Vec::new(),
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        }
    }

    pub(in crate::block_flow::layout) fn expect_err(
        res: Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)>,
        label: &str,
    ) -> (Rc<FlowLayout>, usize) {
        match res {
            Ok(_) => panic!("{label}: expected splice rejection"),
            Err(err) => err,
        }
    }

    pub(in crate::block_flow::layout) fn input<'a>(
        page: &'a PageSnapshot,
        titles: &'a BTreeMap<String, String>,
        images: &'a HashMap<String, ImageSlot>,
        direction: ui::Direction,
    ) -> FlowInput<'a> {
        FlowInput {
            typography: None,
            snapshot: page,
            width: 680.0,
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

    fn mention_rich(prefix: &str, member_id: &str) -> RichText {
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

    pub(in crate::block_flow::layout) fn assert_layouts_exact(
        got: &FlowLayout,
        want: &FlowLayout,
        check_ids: &[&str],
        label: &str,
    ) {
        got.assert_lookup_matches_cold();
        assert_eq!(got.height, want.height, "{label}: total height mismatch");
        assert_eq!(got.width, want.width, "{label}: width mismatch");
        assert_eq!(
            got.blocks.len(),
            want.blocks.len(),
            "{label}: block count mismatch"
        );
        for (i, (g, w)) in got.blocks.iter().zip(&want.blocks).enumerate() {
            assert_eq!(g.block_id, w.block_id, "{label}: block[{i}] id");
            assert_eq!(g.x, w.x, "{label}: block[{i}] x");
            assert_eq!(g.y, w.y, "{label}: block[{i}] y");
            assert_eq!(g.body.width, w.body.width, "{label}: block[{i}] width");
            assert_eq!(g.body.height, w.body.height, "{label}: block[{i}] height");
            assert_eq!(
                g.has_gutter_chevron, w.has_gutter_chevron,
                "{label}: block[{i}] chevron"
            );
        }
        for &id in check_ids {
            let g = got
                .block(id)
                .unwrap_or_else(|| panic!("{label}: missing {id} in got"));
            let w = want
                .block(id)
                .unwrap_or_else(|| panic!("{label}: missing {id} in want"));
            let len = g.body.plain.encode_utf16().count() as u64;
            for off in [0, len / 2, len] {
                let caret = CaretPosition {
                    utf16_offset: off,
                    affinity: WrapAffinity::Downstream,
                };
                assert_eq!(
                    g.caret_rect(caret),
                    w.caret_rect(caret),
                    "{label}: caret_rect({id}, {off})"
                );
            }
            let r = g.rect();
            assert_eq!(
                got.hit_document(r.x + 8.0, r.y + 8.0),
                want.hit_document(r.x + 8.0, r.y + 8.0),
                "{label}: hit_document({id})"
            );
        }
    }

    #[test]
    fn delete_range_splice_10k_head_mid_tail_matches_cold_layout_and_cleans_caches() {
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                register_bundled_fonts(cx).unwrap();
            });
        let win = app
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)))
            .unwrap();
        let titles = BTreeMap::new();
        let images = HashMap::new();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let cases = [
                    ("head_k1", 0usize, 1usize),
                    ("mid_k49", 5_000usize, 49usize),
                    ("tail_k500", 9_499usize, 500usize),
                ];
                let base_10k = page_of(10_000);
                for (name, slot, k) in cases {
                    let mut flow = BlockFlow::new();
                    let prev_rc = Rc::new(flow.layout_with_title_slot(
                        &input(&base_10k, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        None,
                        true,
                        None,
                    ));
                    let old_blocks_ptr = prev_rc.blocks.as_ptr();
                    let weak_prev = Rc::downgrade(&prev_rc);
                    assert!(prev_rc.position("p9999").is_some());
                    assert!(prev_rc.cull_index().is_some());
                    assert!(prev_rc.audio_block_indices().is_empty());
                    let builds_before = crate::block_flow::FlowLookup::build_counts();

                    let mut edited = base_10k.clone();
                    let (note_id, edited_id, removed_ids, prev_id, next_id) = {
                        let note = &mut edited.root.as_mut().unwrap().children[0];
                        let note_id = note.id.clone();
                        let edited_id = note.children[slot].id.clone();
                        let removed_ids: Vec<String> = note.children[slot + 1..slot + 1 + k]
                            .iter()
                            .map(|n| n.id.clone())
                            .collect();
                        note.children[slot].content = paragraph(&format!("joined {name} text"));
                        note.children.drain(slot + 1..slot + 1 + k);
                        let prev_id = (slot > 0).then(|| note.children[slot - 1].id.clone());
                        let next_id = note.children.get(slot + 1).map(|n| n.id.clone());
                        (note_id, edited_id, removed_ids, prev_id, next_id)
                    };

                    // Seed mention_blocks on removed items to verify cleanup.
                    for rid in &removed_ids {
                        flow.mention_blocks.insert(rid.clone());
                    }

                    let hits_before = DELETE_RANGE_SPLICE_HITS.with(|h| h.get());
                    let spliced = flow
                        .relayout_structural_splice(
                            prev_rc,
                            &input(&edited, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::DeleteRange {
                                parent_id: &note_id,
                                slot,
                                edited_id: Some(&edited_id),
                                removed_ids: &removed_ids,
                                edited_after: false,
                            },
                            true,
                            None,
                        )
                        .unwrap_or_else(|_| panic!("{name}: expected delete-range splice hit"));
                    let hits_after = DELETE_RANGE_SPLICE_HITS.with(|h| h.get());
                    assert_eq!(hits_after, hits_before + 1, "{name}: splice hit count");
                    assert!(weak_prev.upgrade().is_none(), "{name}: weak ABA guard");
                    assert_eq!(
                        spliced.blocks.as_ptr(),
                        old_blocks_ptr,
                        "{name}: Vec<FlowBlock> backing buffer reused in place"
                    );
                    assert!(
                        spliced.stats.laid_out <= 1,
                        "{name}: expected <= 1 laid out, got {}",
                        spliced.stats.laid_out
                    );
                    spliced.assert_lookup_matches_cold();
                    assert!(spliced.position(&edited_id).is_some());
                    assert!(spliced.cull_index().is_some());
                    assert!(spliced.audio_block_indices().is_empty());
                    assert_eq!(
                        crate::block_flow::FlowLookup::build_counts(),
                        builds_before,
                        "{name}: delete-range splice must not rebuild ids/cull/audio"
                    );

                    for rid in &removed_ids {
                        assert!(
                            !flow.bodies.contains_key(rid.as_str()),
                            "{name}: body residue {rid}"
                        );
                        assert!(
                            !flow.mention_blocks.contains(rid),
                            "{name}: mention residue {rid}"
                        );
                        assert!(
                            !flow.local_expanded.contains(rid),
                            "{name}: local_expanded residue {rid}"
                        );
                    }

                    let mut fresh = BlockFlow::new();
                    let cold = fresh.layout_with_title_slot(
                        &input(&edited, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        None,
                        true,
                        None,
                    );
                    let mut check_ids = vec![edited_id.as_str()];
                    if let Some(ref pid) = prev_id {
                        check_ids.push(pid.as_str());
                    }
                    if let Some(ref nid) = next_id {
                        check_ids.push(nid.as_str());
                    }
                    assert_layouts_exact(&spliced, &cold, &check_ids, name);
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn delete_range_splice_shared_rc_mentions_and_fail_closed_guards() {
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                register_bundled_fonts(cx).unwrap();
            });
        let win = app
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)))
            .unwrap();
        let titles = BTreeMap::new();
        let images = HashMap::new();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                // 1. Mention gain + loss on edited block and purge of removed mention blocks.
                let mut page = page_of(10);
                let note = &mut page.root.as_mut().unwrap().children[0];
                let note_id = note.id.clone();
                let p1 = note.children[1].id.clone();
                let p2 = note.children[2].id.clone();
                let p3 = note.children[3].id.clone();
                note.children[2].content = BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: mention_rich("hi", "u-removed"),
                    text_align: None,
                    collapsed: false,
                };
                let dir = InMemoryDocDirectory::default();
                let mut input_with_dir = input(&page, &titles, &images, ui::Direction::Ltr);
                input_with_dir.doc_directory = Some(&dir);
                let mut flow = BlockFlow::new();
                let prev = Rc::new(flow.layout_with_title_slot(
                    &input_with_dir,
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                assert!(flow.mention_blocks.contains(&p2));
                assert!(!flow.mention_blocks.contains(&p1));

                let mut edited = page.clone();
                let enote = &mut edited.root.as_mut().unwrap().children[0];
                enote.children[1].content = BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: mention_rich("kept", "u-kept"),
                    text_align: None,
                    collapsed: false,
                };
                enote.children.drain(2..4);
                let removed = vec![p2.clone(), p3.clone()];
                let mut edited_input = input(&edited, &titles, &images, ui::Direction::Ltr);
                edited_input.doc_directory = Some(&dir);

                // Shared external Rc must fail closed without mutating old Rc.
                let shared = prev.clone();
                let before_len = shared.blocks.len();
                let before_h = shared.height;
                let hits_before = DELETE_RANGE_SPLICE_HITS.with(|h| h.get());
                let (returned, laid) = expect_err(
                    flow.relayout_structural_splice(
                        prev,
                        &edited_input,
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: &note_id,
                            slot: 1,
                            edited_id: Some(&p1),
                            removed_ids: &removed,
                            edited_after: false,
                        },
                        true,
                        None,
                    ),
                    "shared_rc",
                );
                assert_eq!(laid, 0);
                assert_eq!(DELETE_RANGE_SPLICE_HITS.with(|h| h.get()), hits_before);
                assert_eq!(shared.blocks.len(), before_len);
                assert_eq!(shared.height, before_h);
                drop(shared);

                // Now exclusive: succeeds and refreshes mention_blocks.
                let spliced = flow
                    .relayout_structural_splice(
                        returned,
                        &edited_input,
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: &note_id,
                            slot: 1,
                            edited_id: Some(&p1),
                            removed_ids: &removed,
                            edited_after: false,
                        },
                        true,
                        None,
                    )
                    .unwrap_or_else(|_| panic!("exclusive splice should succeed"));
                assert!(flow.mention_blocks.contains(&p1));
                assert!(!flow.mention_blocks.contains(&p2));
                assert!(!flow.bodies.contains_key(p2.as_str()));
                assert!(!flow.bodies.contains_key(p3.as_str()));
                drop(spliced);

                // 2. Guard matrix: heading, numbered list, preedit, equation draft, surface-ref.
                let mut guarded = page_of(8);
                let gnote = &mut guarded.root.as_mut().unwrap().children[0];
                let gnote_id = gnote.id.clone();
                gnote.children[2].content = BlockContent::Paragraph {
                    kind: ParagraphType::H1,
                    text: rich("Heading"),
                    text_align: None,
                    collapsed: true,
                };
                gnote.children[4].content = BlockContent::List {
                    kind: ListType::Numbered,
                    checked: false,
                    text: rich("Numbered"),
                    order: Some(1),
                    numbered_index: Some(1),
                    text_align: None,
                    collapsed: false,
                };
                let mut gflow = BlockFlow::new();
                let gprev = Rc::new(gflow.layout_with_title_slot(
                    &input(&guarded, &titles, &images, ui::Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                let mut g_after = guarded.clone();
                let ganote = &mut g_after.root.as_mut().unwrap().children[0];
                let h_id = ganote.children[2].id.clone();
                let p1_id = ganote.children[1].id.clone();
                ganote.children.remove(2);
                let (gprev, _) = expect_err(
                    gflow.relayout_structural_splice(
                        gprev,
                        &input(&g_after, &titles, &images, ui::Direction::Ltr),
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: &gnote_id,
                            slot: 1,
                            edited_id: Some(&p1_id),
                            removed_ids: &[h_id],
                            edited_after: false,
                        },
                        true,
                        None,
                    ),
                    "collapsed_heading",
                );

                // Numbered list removed on an isolated clean page (no collapsed heading) -> rejected.
                let mut num_page = page_of(6);
                let num_note = &mut num_page.root.as_mut().unwrap().children[0];
                let num_note_id = num_note.id.clone();
                num_note.children[4].content = BlockContent::List {
                    kind: ListType::Numbered,
                    checked: false,
                    text: rich("Numbered"),
                    order: Some(1),
                    numbered_index: Some(1),
                    text_align: None,
                    collapsed: false,
                };
                let mut num_flow = BlockFlow::new();
                let num_prev = Rc::new(num_flow.layout_with_title_slot(
                    &input(&num_page, &titles, &images, ui::Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                let mut g_num = num_page.clone();
                let gnnote = &mut g_num.root.as_mut().unwrap().children[0];
                let p3_id = gnnote.children[3].id.clone();
                let num_id = gnnote.children[4].id.clone();
                assert!(num_prev.position(&p3_id).is_some());
                assert!(num_prev.position(&num_id).is_some());
                gnnote.children.remove(4);
                let _ = expect_err(
                    num_flow.relayout_structural_splice(
                        num_prev,
                        &input(&g_num, &titles, &images, ui::Direction::Ltr),
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: &num_note_id,
                            slot: 3,
                            edited_id: Some(&p3_id),
                            removed_ids: &[num_id],
                            edited_after: false,
                        },
                        true,
                        None,
                    ),
                    "numbered_list",
                );

                // Preedit / equation draft -> rejected.
                let mut plain_after = guarded.clone();
                let pnote = &mut plain_after.root.as_mut().unwrap().children[0];
                let p5_id = pnote.children[5].id.clone();
                let p6_id = pnote.children[6].id.clone();
                pnote.children.remove(6);
                let preedit = TextPreedit {
                    block_id: p5_id.clone(),
                    text: rich("ime"),
                    hidden_blocks: Vec::new(),
                };
                let (gprev, _) = expect_err(
                    gflow.relayout_structural_splice(
                        gprev,
                        &input(&plain_after, &titles, &images, ui::Direction::Ltr),
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: &gnote_id,
                            slot: 5,
                            edited_id: Some(&p5_id),
                            removed_ids: std::slice::from_ref(&p6_id),
                            edited_after: false,
                        },
                        true,
                        Some(&preedit),
                    ),
                    "text_preedit",
                );

                let mut eq_input = input(&plain_after, &titles, &images, ui::Direction::Ltr);
                let draft = EquationDraft::Block {
                    block_id: p5_id.clone(),
                    latex: "x^2".into(),
                };
                eq_input.equation_draft = Some(&draft);
                let _ = expect_err(
                    gflow.relayout_structural_splice(
                        gprev,
                        &eq_input,
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: &gnote_id,
                            slot: 5,
                            edited_id: Some(&p5_id),
                            removed_ids: std::slice::from_ref(&p6_id),
                            edited_after: false,
                        },
                        true,
                        None,
                    ),
                    "equation_draft",
                );

                // SurfaceRef referencing a Frame overlapping parent note -> rejected.
                let mut sr_page = page_of(6);
                let sr_note_id = sr_page.root.as_ref().unwrap().children[0].id.clone();
                if let BlockContent::Note { xywh, .. } =
                    &mut sr_page.root.as_mut().unwrap().children[0].content
                {
                    *xywh = "[10,10,400,400]".into();
                }
                sr_page.root.as_mut().unwrap().children.push(node(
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
                sr_page.root.as_mut().unwrap().children.push(node(
                    "note2",
                    "affine:note",
                    BlockContent::Note {
                        xywh: String::new(),
                        display_mode: NoteDisplayMode::Both,
                        hidden: false,
                        background: serde_json::Value::Null,
                    },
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
                let mut sr_flow = BlockFlow::new();
                let sr_prev = Rc::new(sr_flow.layout_with_title_slot(
                    &input(&sr_page, &titles, &images, ui::Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                assert!(
                    sr_flow.has_surface_ref_affected_by_note(&sr_note_id),
                    "SurfaceRefReverseIndex must index the projected note"
                );
                let mut sr_after = sr_page.clone();
                let sr_note = &mut sr_after.root.as_mut().unwrap().children[0];
                let sr_p0 = sr_note.children[0].id.clone();
                let sr_p1 = sr_note.children[1].id.clone();
                sr_note.children.remove(1);
                assert!(
                    sr_flow
                        .relayout_structural_splice(
                            sr_prev,
                            &input(&sr_after, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::DeleteRange {
                                parent_id: &sr_note_id,
                                slot: 0,
                                edited_id: Some(&sr_p0),
                                removed_ids: &[sr_p1],
                                edited_after: false,
                            },
                            true,
                            None,
                        )
                        .is_err()
                );

                // EmbedLinkedDoc on the page sets has_embedded_doc and rejects DeleteRange splice.
                let mut em_page = page_of(4);
                let em_note_id = em_page.root.as_ref().unwrap().children[0].id.clone();
                em_page.root.as_mut().unwrap().children[0]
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
                let mut em_flow = BlockFlow::new();
                let em_prev = Rc::new(em_flow.layout_with_title_slot(
                    &input(&em_page, &titles, &images, ui::Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                assert!(em_flow.has_embedded_doc);
                let mut em_after = em_page.clone();
                let em_note = &mut em_after.root.as_mut().unwrap().children[0];
                let em_p0 = em_note.children[0].id.clone();
                let em_p1 = em_note.children[1].id.clone();
                em_note.children.remove(1);
                let hits_before_embed = DELETE_RANGE_SPLICE_HITS.with(|h| h.get());
                let _ = expect_err(
                    em_flow.relayout_structural_splice(
                        em_prev,
                        &input(&em_after, &titles, &images, ui::Direction::Ltr),
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: &em_note_id,
                            slot: 0,
                            edited_id: Some(&em_p0),
                            removed_ids: &[em_p1],
                            edited_after: false,
                        },
                        true,
                        None,
                    ),
                    "embed_linked_doc",
                );
                assert_eq!(
                    DELETE_RANGE_SPLICE_HITS.with(|h| h.get()),
                    hits_before_embed
                );
            })
            .unwrap();
        });
    }

    #[test]
    fn anchorless_delete_range_splice_head_mid_tail_and_guards() {
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                register_bundled_fonts(cx).unwrap();
            });
        let win = app
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)))
            .unwrap();
        let titles = BTreeMap::new();
        let images = HashMap::new();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                // 1. Mid, head (slot == 0, with/without title slot), and tail deletions match cold.
                let base = page_of(80);
                for (name, slot, k, title_height) in [
                    ("mid_50", 15usize, 50usize, None),
                    ("head_slot0", 0, 5, None),
                    ("head_slot0_title_slot", 0, 3, Some(64.0)),
                    ("tail_5", 75, 5, None),
                ] {
                    let mut flow = BlockFlow::new();
                    let prev = Rc::new(flow.layout_with_title_slot(
                        &input(&base, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        title_height,
                        true,
                        None,
                    ));
                    assert!(prev.lookup.exact_int_y(), "{name}: exact before");
                    let old_ptr = prev.blocks.as_ptr();
                    let mut edited = base.clone();
                    let note = &mut edited.root.as_mut().unwrap().children[0];
                    let removed: Vec<String> = note.children[slot..slot + k]
                        .iter()
                        .map(|n| n.id.clone())
                        .collect();
                    note.children.drain(slot..slot + k);
                    let hits_before = DELETE_RANGE_SPLICE_HITS.with(|h| h.get());
                    let spliced = flow
                        .relayout_structural_splice(
                            prev,
                            &input(&edited, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::DeleteRange {
                                parent_id: "note",
                                slot,
                                edited_id: None,
                                removed_ids: &removed,
                                edited_after: false,
                            },
                            true,
                            None,
                        )
                        .unwrap_or_else(|_| panic!("{name}: expected anchorless splice hit"));
                    assert_eq!(
                        DELETE_RANGE_SPLICE_HITS.with(|h| h.get()),
                        hits_before + 1,
                        "{name}"
                    );
                    assert_eq!(spliced.blocks.as_ptr(), old_ptr, "{name}: in-place vec");
                    assert_eq!(spliced.stats.laid_out, 0, "{name}: zero laid out");
                    assert!(
                        spliced.lookup.exact_int_y(),
                        "{name}: exact_int_y preserved"
                    );
                    for rid in &removed {
                        assert!(
                            !flow.bodies.contains_key(rid.as_str()),
                            "{name}: cleaned {rid}"
                        );
                    }
                    let cold = BlockFlow::new().layout_with_title_slot(
                        &input(&edited, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        title_height,
                        true,
                        None,
                    );
                    assert_layouts_exact(&spliced, &cold, &["p74"], name);
                }

                // 2. Deleting paragraph between two numbered lists must fail closed.
                let mut num_page = page_of(5);
                for idx in [1, 3] {
                    num_page.root.as_mut().unwrap().children[0].children[idx].content =
                        BlockContent::List {
                            kind: ListType::Numbered,
                            checked: false,
                            text: rich("item"),
                            order: Some(1),
                            numbered_index: Some(1),
                            text_align: None,
                            collapsed: false,
                        };
                }
                let mut flow = BlockFlow::new();
                let prev = Rc::new(flow.layout_with_title_slot(
                    &input(&num_page, &titles, &images, ui::Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                let mut edited = num_page.clone();
                let removed = vec![
                    edited.root.as_mut().unwrap().children[0]
                        .children
                        .remove(2)
                        .id,
                ];
                let _ = expect_err(
                    flow.relayout_structural_splice(
                        prev,
                        &input(&edited, &titles, &images, ui::Direction::Ltr),
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: "note",
                            slot: 2,
                            edited_id: None,
                            removed_ids: &removed,
                            edited_after: false,
                        },
                        true,
                        None,
                    ),
                    "between_numbered_lists",
                );

                // 3. Non-empty callout / nested list predecessor must fail closed.
                for (name, prev_node) in [
                    (
                        "callout_predecessor",
                        node(
                            "c0",
                            "affine:callout",
                            BlockContent::Callout {
                                icon: "Info".into(),
                                text: rich(""),
                                background_color: None,
                            },
                            vec![node(
                                "cc",
                                "affine:paragraph",
                                paragraph("child"),
                                Vec::new(),
                            )],
                        ),
                    ),
                    (
                        "nested_list_predecessor",
                        node(
                            "l0",
                            "affine:list",
                            BlockContent::List {
                                kind: ListType::Bulleted,
                                checked: false,
                                text: rich("parent"),
                                order: None,
                                numbered_index: None,
                                text_align: None,
                                collapsed: false,
                            },
                            vec![node(
                                "lc",
                                "affine:paragraph",
                                paragraph("child"),
                                Vec::new(),
                            )],
                        ),
                    ),
                ] {
                    let mut page = page_of(5);
                    page.root.as_mut().unwrap().children[0].children[1] = prev_node;
                    let mut flow = BlockFlow::new();
                    let prev = Rc::new(flow.layout_with_title_slot(
                        &input(&page, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        None,
                        true,
                        None,
                    ));
                    let mut edited = page.clone();
                    let removed = vec![
                        edited.root.as_mut().unwrap().children[0]
                            .children
                            .remove(2)
                            .id,
                    ];
                    let _ = expect_err(
                        flow.relayout_structural_splice(
                            prev,
                            &input(&edited, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::DeleteRange {
                                parent_id: "note",
                                slot: 2,
                                edited_id: None,
                                removed_ids: &removed,
                                edited_after: false,
                            },
                            true,
                            None,
                        ),
                        name,
                    );
                }

                // 4. slot == 0 exposing an empty paragraph at first_non_title must fail closed.
                let mut empty_next = page_of(4);
                empty_next.root.as_mut().unwrap().children[0].children[1].content = paragraph("");
                let mut flow = BlockFlow::new();
                let prev = Rc::new(flow.layout_with_title_slot(
                    &input(&empty_next, &titles, &images, ui::Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                let mut edited = empty_next.clone();
                let removed = vec![
                    edited.root.as_mut().unwrap().children[0]
                        .children
                        .remove(0)
                        .id,
                ];
                let _ = expect_err(
                    flow.relayout_structural_splice(
                        prev,
                        &input(&edited, &titles, &images, ui::Direction::Ltr),
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: "note",
                            slot: 0,
                            edited_id: None,
                            removed_ids: &removed,
                            edited_after: false,
                        },
                        true,
                        None,
                    ),
                    "first_non_title_empty_paragraph",
                );

                // 5. Non-exact fractional layout (`exact_int_y == false`) fails closed and matches cold to_bits().
                let frac_page = page_of(8);
                let mut frac_flow = BlockFlow::new();
                let mut frac_in = input(&frac_page, &titles, &images, ui::Direction::Ltr);
                frac_in.typography =
                    Some(crate::block_flow::EditorTypography::default().with_size(16.6));
                let prev =
                    frac_flow.layout_with_title_slot(&frac_in, window, None, None, true, None);
                assert!(!prev.lookup.exact_int_y(), "16.6 px gives fractional y");
                let mut edited = frac_page.clone();
                let removed = vec![
                    edited.root.as_mut().unwrap().children[0]
                        .children
                        .remove(3)
                        .id,
                ];
                let mut edited_in = input(&edited, &titles, &images, ui::Direction::Ltr);
                edited_in.typography = frac_in.typography.clone();
                let _ = expect_err(
                    frac_flow.relayout_structural_splice(
                        Rc::new(prev),
                        &edited_in,
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: "note",
                            slot: 3,
                            edited_id: None,
                            removed_ids: &removed,
                            edited_after: false,
                        },
                        true,
                        None,
                    ),
                    "non_exact_int_y",
                );
                let recovered =
                    frac_flow.layout_with_title_slot(&edited_in, window, None, None, true, None);
                let cold = BlockFlow::new()
                    .layout_with_title_slot(&edited_in, window, None, None, true, None);
                assert_eq!(recovered.height.to_bits(), cold.height.to_bits());
                for (g, w) in recovered.blocks.iter().zip(&cold.blocks) {
                    assert_eq!(g.y.to_bits(), w.y.to_bits(), "to_bits {}", g.block_id);
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn edited_after_delete_range_splice_positions_and_top_anchor_guards() {
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                register_bundled_fonts(cx).unwrap();
            });
        let win = app
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)))
            .unwrap();
        let titles = BTreeMap::new();
        let images = HashMap::new();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let numbered = || BlockContent::List {
                    kind: ListType::Numbered,
                    checked: false,
                    text: rich("item"),
                    order: Some(1),
                    numbered_index: Some(1),
                    text_align: None,
                    collapsed: false,
                };
                let heading = |collapsed| BlockContent::Paragraph {
                    kind: ParagraphType::H1,
                    text: rich("Heading"),
                    text_align: None,
                    collapsed,
                };
                let quote = |s: &str| BlockContent::Paragraph {
                    kind: ParagraphType::Quote,
                    text: rich(s),
                    text_align: None,
                    collapsed: false,
                };
                let bullet = |s: &str| BlockContent::List {
                    kind: ListType::Bulleted,
                    checked: false,
                    text: rich(s),
                    order: None,
                    numbered_index: None,
                    text_align: None,
                    collapsed: false,
                };

                // 1. Positive cases: slot 0, mid, last, after uncollapsed heading (gutter chevron
                //    recomputation), and distinct top-margin anchor blocks (quote and bullet list).
                for name in [
                    "slot0",
                    "mid",
                    "last",
                    "after_heading",
                    "quote_anchor",
                    "list_anchor",
                ] {
                    let mut base = page_of(12);
                    let slot = match name {
                        "slot0" => 0,
                        "mid" | "quote_anchor" | "list_anchor" => 5,
                        "after_heading" => 4,
                        "last" => 11,
                        _ => unreachable!(),
                    };
                    let children = &mut base.root.as_mut().unwrap().children[0].children;
                    if name == "after_heading" {
                        children[slot - 1].content = heading(false);
                    } else if name == "quote_anchor" {
                        children[slot].content = quote("quoted");
                    } else if name == "list_anchor" {
                        children[slot].flavour = "affine:list".into();
                        children[slot].content = bullet("bulleted");
                    }
                    children.insert(
                        slot,
                        node("div0", "affine:divider", BlockContent::Divider, Vec::new()),
                    );
                    let mut flow = BlockFlow::new();
                    let prev_rc = Rc::new(flow.layout_with_title_slot(
                        &input(&base, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        None,
                        true,
                        None,
                    ));
                    let old_ptr = prev_rc.blocks.as_ptr();
                    let mut edited = base.clone();
                    let children = &mut edited.root.as_mut().unwrap().children[0].children;
                    let removed = vec![children.remove(slot).id];
                    let edited_id = children[slot].id.clone();
                    children[slot].content = match name {
                        "quote_anchor" => quote("--- quoted"),
                        "list_anchor" => bullet("--- bulleted"),
                        _ => paragraph("--- "),
                    };
                    let hits_before = DELETE_RANGE_SPLICE_HITS.with(std::cell::Cell::get);
                    let spliced = flow
                        .relayout_structural_splice(
                            prev_rc,
                            &input(&edited, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::DeleteRange {
                                parent_id: "note",
                                slot,
                                edited_id: Some(&edited_id),
                                removed_ids: &removed,
                                edited_after: true,
                            },
                            true,
                            None,
                        )
                        .unwrap_or_else(|_| panic!("edited_after {name}: expected splice hit"));
                    assert_eq!(
                        DELETE_RANGE_SPLICE_HITS.with(std::cell::Cell::get),
                        hits_before + 1,
                        "edited_after {name}"
                    );
                    assert_eq!(spliced.blocks.as_ptr(), old_ptr, "edited_after {name}");
                    assert!(spliced.stats.laid_out <= 1, "edited_after {name}");
                    let cold = BlockFlow::new().layout_with_title_slot(
                        &input(&edited, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        None,
                        true,
                        None,
                    );
                    assert_layouts_exact(&spliced, &cold, &[edited_id.as_str()], name);
                }

                // 2. Negative top_anchor and edited_after guards must fail closed.
                for guard in [
                    "under_collapsed_heading",
                    "prev_numbered_list",
                    "next_numbered_list",
                    "non_leaf_prev",
                    "second_note_slot0",
                    "slot0_empty_paragraph",
                    "anchorless_edited_after",
                ] {
                    let mut base = page_of(8);
                    let mut parent_id = "note";
                    let slot = match guard {
                        "slot0_empty_paragraph" | "second_note_slot0" => 0,
                        _ => 3,
                    };
                    if guard == "second_note_slot0" {
                        parent_id = "note2";
                        let mut note2 = base.root.as_ref().unwrap().children[0].clone();
                        note2.id = "note2".into();
                        note2.children = vec![
                            node("div0", "affine:divider", BlockContent::Divider, Vec::new()),
                            node("q0", "affine:paragraph", paragraph("after"), Vec::new()),
                            node("q1", "affine:paragraph", paragraph("tail"), Vec::new()),
                        ];
                        base.root.as_mut().unwrap().children.push(note2);
                    } else {
                        let children = &mut base.root.as_mut().unwrap().children[0].children;
                        match guard {
                            "under_collapsed_heading" => children[0].content = heading(true),
                            "prev_numbered_list" => children[2].content = numbered(),
                            "next_numbered_list" => children[4].content = numbered(),
                            "non_leaf_prev" => {
                                children[2].children.push(node(
                                    "c0",
                                    "affine:paragraph",
                                    paragraph("nested"),
                                    Vec::new(),
                                ));
                            }
                            _ => {}
                        }
                        children.insert(
                            slot,
                            node("div0", "affine:divider", BlockContent::Divider, Vec::new()),
                        );
                    }
                    let mut flow = BlockFlow::new();
                    let prev_rc = Rc::new(flow.layout_with_title_slot(
                        &input(&base, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        None,
                        true,
                        None,
                    ));
                    let mut edited = base.clone();
                    let note_idx = usize::from(guard == "second_note_slot0");
                    let children = &mut edited.root.as_mut().unwrap().children[note_idx].children;
                    let removed = vec![children.remove(slot).id];
                    let edited_id = children[slot].id.clone();
                    children[slot].content = if guard == "slot0_empty_paragraph" {
                        paragraph("")
                    } else {
                        paragraph("--- ")
                    };
                    let op_edited_id =
                        (guard != "anchorless_edited_after").then_some(edited_id.as_str());
                    let _ = expect_err(
                        flow.relayout_structural_splice(
                            prev_rc,
                            &input(&edited, &titles, &images, ui::Direction::Ltr),
                            window,
                            FlowStructuralSplice::DeleteRange {
                                parent_id,
                                slot,
                                edited_id: op_edited_id,
                                removed_ids: &removed,
                                edited_after: true,
                            },
                            true,
                            None,
                        ),
                        guard,
                    );
                }

                // 3. Fractional 16.6 px line height fails closed and recovers exact cold bits.
                let mut frac_base = page_of(8);
                frac_base.root.as_mut().unwrap().children[0]
                    .children
                    .insert(
                        3,
                        node("div0", "affine:divider", BlockContent::Divider, Vec::new()),
                    );
                let mut frac_flow = BlockFlow::new();
                let mut frac_in = input(&frac_base, &titles, &images, ui::Direction::Ltr);
                frac_in.typography =
                    Some(crate::block_flow::EditorTypography::default().with_size(16.6));
                let prev =
                    frac_flow.layout_with_title_slot(&frac_in, window, None, None, true, None);
                assert!(!prev.lookup.exact_int_y(), "16.6 px gives fractional y");
                let mut frac_edited = frac_base.clone();
                let children = &mut frac_edited.root.as_mut().unwrap().children[0].children;
                let removed = vec![children.remove(3).id];
                let edited_id = children[3].id.clone();
                children[3].content = paragraph("--- ");
                let mut edited_in = input(&frac_edited, &titles, &images, ui::Direction::Ltr);
                edited_in.typography = frac_in.typography.clone();
                let _ = expect_err(
                    frac_flow.relayout_structural_splice(
                        Rc::new(prev),
                        &edited_in,
                        window,
                        FlowStructuralSplice::DeleteRange {
                            parent_id: "note",
                            slot: 3,
                            edited_id: Some(&edited_id),
                            removed_ids: &removed,
                            edited_after: true,
                        },
                        true,
                        None,
                    ),
                    "edited_after_16_6px",
                );
                let recovered =
                    frac_flow.layout_with_title_slot(&edited_in, window, None, None, true, None);
                let cold = BlockFlow::new()
                    .layout_with_title_slot(&edited_in, window, None, None, true, None);
                assert_layouts_exact(&recovered, &cold, &[edited_id.as_str()], "16.6px_cold");
            })
            .unwrap();
        });
    }

    #[test]
    fn delete_range_splice_edited_before_refuses_following_numbered_list_renumber() {
        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let titles = BTreeMap::new();
                    let images = HashMap::new();
                    let numbered = |idx: u32| BlockContent::List {
                        kind: ListType::Numbered,
                        checked: false,
                        collapsed: false,
                        text: rich("item"),
                        order: None,
                        numbered_index: Some(idx),
                        text_align: None,
                    };

                    // Deleting a block between an edited anchor and a following numbered list
                    // must refuse the fast splice even when `edited_after` is false.
                    for (case_name, slot, removed_idx, next_idx) in [
                        ("slot0_before_numbered_next", 0usize, 1usize, 2usize),
                        ("mid_before_numbered_next", 1usize, 2usize, 3usize),
                    ] {
                        let mut base = page_of(5);
                        let next_node =
                            &mut base.root.as_mut().unwrap().children[0].children[next_idx];
                        next_node.flavour = "affine:list".into();
                        next_node.content = numbered(2);

                        let mut flow = BlockFlow::new();
                        let prev_rc = Rc::new(flow.layout_with_title_slot(
                            &input(&base, &titles, &images, ui::Direction::Ltr),
                            window,
                            None,
                            None,
                            true,
                            None,
                        ));

                        let mut edited = base.clone();
                        let edited_children =
                            &mut edited.root.as_mut().unwrap().children[0].children;
                        let edited_id = edited_children[slot].id.clone();
                        let removed_id = edited_children.remove(removed_idx).id;
                        edited_children[slot].content = paragraph("head merged");
                        edited_children[next_idx - 1].content = numbered(1);
                        let next_id = edited_children[next_idx - 1].id.clone();
                        let removed = vec![removed_id];

                        let edited_in = input(&edited, &titles, &images, ui::Direction::Ltr);
                        let _ = expect_err(
                            flow.relayout_structural_splice(
                                prev_rc,
                                &edited_in,
                                window,
                                FlowStructuralSplice::DeleteRange {
                                    parent_id: "note",
                                    slot,
                                    edited_id: Some(edited_id.as_str()),
                                    removed_ids: &removed,
                                    edited_after: false,
                                },
                                true,
                                None,
                            ),
                            case_name,
                        );
                        let recovered =
                            flow.layout_with_title_slot(&edited_in, window, None, None, true, None);
                        let cold = BlockFlow::new()
                            .layout_with_title_slot(&edited_in, window, None, None, true, None);
                        assert_layouts_exact(
                            &recovered,
                            &cold,
                            &[edited_id.as_str(), next_id.as_str()],
                            case_name,
                        );
                    }

                    // Control: when the following sibling is a plain paragraph, the fast splice
                    // succeeds and matches cold layout.
                    let ctrl_base = page_of(5);
                    let mut ctrl_flow = BlockFlow::new();
                    let ctrl_prev = Rc::new(ctrl_flow.layout_with_title_slot(
                        &input(&ctrl_base, &titles, &images, ui::Direction::Ltr),
                        window,
                        None,
                        None,
                        true,
                        None,
                    ));
                    let mut ctrl_edited = ctrl_base.clone();
                    let ctrl_children =
                        &mut ctrl_edited.root.as_mut().unwrap().children[0].children;
                    let removed_id = ctrl_children.remove(2).id;
                    ctrl_children[1].content = paragraph("head merged");
                    let ctrl_removed = vec![removed_id];
                    let ctrl_in = input(&ctrl_edited, &titles, &images, ui::Direction::Ltr);
                    let ctrl_spliced = ctrl_flow
                        .relayout_structural_splice(
                            ctrl_prev,
                            &ctrl_in,
                            window,
                            FlowStructuralSplice::DeleteRange {
                                parent_id: "note",
                                slot: 1,
                                edited_id: Some("p1"),
                                removed_ids: &ctrl_removed,
                                edited_after: false,
                            },
                            true,
                            None,
                        )
                        .ok()
                        .expect("control non-numbered delete splice must succeed");
                    let ctrl_cold = BlockFlow::new()
                        .layout_with_title_slot(&ctrl_in, window, None, None, true, None);
                    assert_layouts_exact(
                        &ctrl_spliced,
                        &ctrl_cold,
                        &["p1", "p3"],
                        "control_non_numbered_next",
                    );
                })
                .unwrap();
        });
    }
}

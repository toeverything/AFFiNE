//! Incremental [`FlowLayout`] splice for cross-block IME preedit entry.

use blocksuite_playground_doc::schema::ListType;

use super::{
    BTreeSet, BlockContent, BlockFlow, BlockNode, BodyArgs, FlowEnvironment, FlowInput, FlowKind,
    FlowLayout, FlowStats, FormFactor, Rc, TextPreedit, Window, insert_splice::is_numbered_list,
    is_exact_f32_int, node_has_gutter_chevron, reuse::top_level_node_align,
};

#[cfg(test)]
thread_local! {
    static PREEDIT_HIDE_RANGE_SPLICE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn is_preedit_range_start_node(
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
        } => *kind != ListType::Numbered,
        BlockContent::Code { .. } => true,
        _ => false,
    }
}

fn is_preedit_range_start_kind(kind: FlowKind) -> bool {
    match kind {
        FlowKind::Paragraph(paragraph_type) => paragraph_type.heading_level().is_none(),
        FlowKind::List(list_type) => list_type != ListType::Numbered,
        FlowKind::Code => true,
        _ => false,
    }
}

fn is_preedit_range_hidden_node(
    node: &BlockNode,
    local_collapsed: &BTreeSet<String>,
    local_expanded: &BTreeSet<String>,
    is_last: bool,
) -> bool {
    if is_preedit_range_start_node(node, local_collapsed, local_expanded) {
        return true;
    }
    if is_last
        || !node.children.is_empty()
        || node.is_edgeless_only()
        || node.heading_level().is_some()
        || local_collapsed.contains(&node.id)
        || local_expanded.contains(&node.id)
    {
        return false;
    }
    matches!(
        node.content,
        BlockContent::Divider
            | BlockContent::Image { .. }
            | BlockContent::Bookmark { .. }
            | BlockContent::Latex { .. }
    )
}

fn is_preedit_range_hidden_kind(kind: FlowKind, is_last: bool) -> bool {
    is_preedit_range_start_kind(kind)
        || (!is_last
            && matches!(
                kind,
                FlowKind::Divider | FlowKind::Image | FlowKind::Bookmark | FlowKind::Latex
            ))
}

impl BlockFlow {
    /// Splice the entry into a contiguous cross-block composition preview into `previous`.
    ///
    /// Lays out `text_preedit.block_id` with its composed text, removes `text_preedit.hidden_blocks`
    /// from the laid-out block list, and shifts following blocks in place. Cached bodies and local
    /// expansion state for hidden blocks stay intact so cancellation reuses them without relayout;
    /// hidden blocks leave `mention_blocks` while hidden so mention invalidation matches a cold pass.
    #[allow(clippy::too_many_arguments)]
    pub fn relayout_preedit_hide_range(
        &mut self,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        window: &Window,
        parent_id: &str,
        slot: usize,
        calendar_can_add: bool,
        text_preedit: &TextPreedit,
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        let hidden = &text_preedit.hidden_blocks;
        let start_id = text_preedit.block_id.as_str();
        if hidden.is_empty()
            || self.has_embedded_doc
            || input.equation_draft.is_some()
            || input.direction != previous.direction
            || input.width != previous.width
        {
            return Err((previous, 0));
        }
        let Some(root) = input.snapshot.root.as_ref() else {
            return Err((previous, 0));
        };
        let Some(note) = root
            .children
            .iter()
            .find(|child| child.id == parent_id && child.is_page_visible_note())
        else {
            return Err((previous, 0));
        };
        if self.has_surface_ref_affected_by_note(parent_id) {
            return Err((previous, 0));
        }
        if !self.surface_ref_index.projected_blocks.is_empty()
            && (self
                .surface_ref_index
                .projected_blocks
                .contains_key(start_id)
                || hidden
                    .iter()
                    .any(|id| self.surface_ref_index.projected_blocks.contains_key(id)))
        {
            return Err((previous, 0));
        }

        let Some(after_slot) = slot
            .checked_add(1)
            .and_then(|s| s.checked_add(hidden.len()))
        else {
            return Err((previous, 0));
        };
        if after_slot > note.children.len() {
            return Err((previous, 0));
        }
        let b0_node = &note.children[slot];
        if b0_node.id != start_id
            || !is_preedit_range_start_node(b0_node, &self.local_collapsed, &self.local_expanded)
            || self.under_collapsed_heading(&note.children[..slot])
        {
            return Err((previous, 0));
        }
        for (idx, (hid, child)) in hidden
            .iter()
            .zip(&note.children[slot + 1..after_slot])
            .enumerate()
        {
            let is_last = idx + 1 == hidden.len();
            if child.id != *hid
                || !is_preedit_range_hidden_node(
                    child,
                    &self.local_collapsed,
                    &self.local_expanded,
                    is_last,
                )
            {
                return Err((previous, 0));
            }
        }

        let Some(start_idx) = previous.position(start_id) else {
            return Err((previous, 0));
        };
        let Some(after_flow_idx) = start_idx
            .checked_add(1)
            .and_then(|i| i.checked_add(hidden.len()))
        else {
            return Err((previous, 0));
        };
        if after_flow_idx > previous.blocks.len() {
            return Err((previous, 0));
        }

        let old_b0 = &previous.blocks[start_idx];
        let old_b0_valid = old_b0.block_id == start_id
            && !previous.lookup.is_folded(start_id)
            && !old_b0.is_title_block
            && old_b0.x == 0.0
            && old_b0.args.list_depth == 0
            && old_b0.args.width == input.width
            && is_preedit_range_start_kind(old_b0.body.kind)
            && self
                .bodies
                .get(start_id)
                .is_some_and(|(_, body)| Rc::ptr_eq(body, &old_b0.body));
        let outside_callouts = !previous.lookup.has_callout()
            || (input.width > 1.0
                && old_b0.x == 0.0
                && old_b0.args.list_depth == 0
                && old_b0.args.width == input.width);
        if !old_b0_valid || !outside_callouts {
            return Err((previous, 0));
        }

        for (idx, (hid, old_h)) in hidden
            .iter()
            .zip(&previous.blocks[start_idx + 1..after_flow_idx])
            .enumerate()
        {
            let is_last = idx + 1 == hidden.len();
            let valid = old_h.block_id == *hid
                && !previous.lookup.is_folded(hid)
                && !old_h.is_title_block
                && old_h.x == 0.0
                && old_h.args.list_depth == 0
                && old_h.args.width == input.width
                && is_preedit_range_hidden_kind(old_h.body.kind, is_last)
                && !self.local_collapsed.contains(hid)
                && !self.local_expanded.contains(hid)
                && self
                    .bodies
                    .get(hid.as_str())
                    .is_some_and(|(_, body)| Rc::ptr_eq(body, &old_h.body));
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
            .get(after_slot..)
            .unwrap_or_default()
            .iter()
            .find(|n| !n.is_edgeless_only());
        if prev_visible.is_some_and(is_numbered_list) || next_visible.is_some_and(is_numbered_list)
        {
            return Err((previous, 0));
        }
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

        if !previous.lookup.exact_int_y()
            || !is_exact_f32_int(old_b0.y)
            || !is_exact_f32_int(previous.height)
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
        let old_b0 = &layout.blocks[start_idx];
        let old_last = &layout.blocks[after_flow_idx - 1];
        let next_block = layout.blocks.get(after_flow_idx);
        let (placed, stats) = self.with_pass(
            input,
            window,
            Some(&dirty),
            (0, BTreeSet::new()),
            Some(text_preedit),
            |pass, env_fp| {
                let env = FlowEnvironment::new(env_fp, phone_calendar_can_add);
                let old_body = pass.previous.get(start_id).cloned();
                let old_mention = pass.mention_blocks.contains(start_id);
                let body = pass.body_for(b0_node, args0, env);
                let bottom = body.margin_bottom;
                let end_y = old_b0.y + body.height;
                let (seam, old_seam) = match next_block {
                    Some(next) => (end_y + bottom.max(next.body.margin_top), next.y),
                    None => (
                        end_y + bottom,
                        old_last.y + old_last.body.height + old_last.body.margin_bottom,
                    ),
                };
                let dy = seam - old_seam;
                let height = layout.height + dy;
                if body.kind != old_b0.body.kind
                    || body.width != old_b0.body.width
                    || body.margin_top != old_b0.body.margin_top
                    || ![
                        body.margin_top,
                        body.height,
                        bottom,
                        old_b0.y,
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
                            .insert(ui::SharedString::from(start_id), entry),
                        None => pass.previous.remove(start_id),
                    };
                    if old_mention {
                        pass.mention_blocks.insert(start_id.to_owned());
                    } else {
                        pass.mention_blocks.remove(start_id);
                    }
                    return (None, pass.stats);
                }
                (Some((body, dy, height)), pass.stats)
            },
        );
        let Some((new_b0_body, dy, height)) = placed else {
            return Err((Rc::new(layout), 0));
        };

        let b0_chevron = node_has_gutter_chevron(new_b0_body.kind, b0_node, next_visible);
        let blk0 = &mut layout.blocks[start_idx];
        blk0.body = new_b0_body;
        blk0.args = args0;
        blk0.has_gutter_chevron = b0_chevron;

        let old_len = layout.blocks.len();
        layout.blocks.drain(start_idx + 1..after_flow_idx);
        for hid in hidden {
            self.mention_blocks.remove(hid);
        }

        if dy != 0.0 {
            for block in &mut layout.blocks[start_idx + 1..] {
                block.y += dy;
            }
        }
        layout.height = height;
        if start_idx > 0
            && let Some(prev_node) = prev_visible
            && let Some(prev_blk) = layout.blocks.get_mut(start_idx - 1)
            && prev_blk.block_id == prev_node.id
        {
            prev_blk.has_gutter_chevron =
                node_has_gutter_chevron(prev_blk.body.kind, prev_node, Some(b0_node));
        }

        layout.lookup.patch_after_splice(
            &layout.blocks,
            old_len,
            start_idx + 1,
            hidden.len(),
            0,
            start_idx..(start_idx + 1),
            dy,
            true,
        );
        layout.stats = FlowStats {
            laid_out: stats.laid_out,
            reused: layout.blocks.len().saturating_sub(stats.laid_out),
        };
        #[cfg(test)]
        PREEDIT_HIDE_RANGE_SPLICE_HITS.with(|hits| hits.set(hits.get() + 1));
        Ok(Rc::new(layout))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::{
        read::{BlockContent, NoteDisplayMode, PageSnapshot, RichText},
        schema::{ListType, ParagraphType},
    };
    use ui::{AppContext as _, Application, EmptyView, HeadlessPlatform, WindowOptions};
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::block_flow::layout::splice::tests::{assert_layouts_exact, expect_err, input};
    use crate::block_flow::layout::tests::{node, paragraph, rich};
    use crate::directory::InMemoryDocDirectory;
    use crate::theme::register_bundled_fonts;

    fn code_node(id: &str, text: &str) -> BlockNode {
        node(
            id,
            "affine:code",
            BlockContent::Code {
                language: "rust".into(),
                wrap: false,
                text: text.into(),
                caption: String::new(),
            },
            Vec::new(),
        )
    }

    fn heading_node(id: &str, text: &str, collapsed: bool) -> BlockNode {
        node(
            id,
            "affine:paragraph",
            BlockContent::Paragraph {
                kind: ParagraphType::H2,
                text: rich(text),
                collapsed,
                text_align: None,
            },
            Vec::new(),
        )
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

    fn sample_page() -> PageSnapshot {
        let children = vec![
            heading_node("h_open", "Section", false),
            code_node("code0", "let x = 1;"),
            node(
                "p1",
                "affine:paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: mention_rich("hello", "member-1"),
                    collapsed: false,
                    text_align: None,
                },
                Vec::new(),
            ),
            node("div1", "affine:divider", BlockContent::Divider, Vec::new()),
            node(
                "p2",
                "affine:paragraph",
                paragraph("tail paragraph"),
                Vec::new(),
            ),
            node(
                "p3",
                "affine:paragraph",
                paragraph("after range"),
                Vec::new(),
            ),
            heading_node("h_after", "Next section", false),
            node("p4", "affine:paragraph", paragraph("final"), Vec::new()),
        ];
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
                    title: rich("Preedit Splice"),
                },
                vec![note],
            )),
            detached: Vec::new(),
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        }
    }

    #[test]
    fn preedit_hide_range_from_code_matches_cold_pruned_and_flow_skip_and_restores_on_cancel() {
        let app =
            Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0)).run_embedded(|cx| {
                register_bundled_fonts(cx).unwrap();
            });
        let win = app
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)))
            .unwrap();
        let titles = BTreeMap::new();
        let images = HashMap::new();

        let dir = InMemoryDocDirectory::default();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let page = sample_page();
                let mut page_input = input(&page, &titles, &images, ui::Direction::Ltr);
                page_input.doc_directory = Some(&dir);
                let mut flow = BlockFlow::new();
                let base_layout = Rc::new(flow.layout_with_title_slot(
                    &page_input,
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                assert!(flow.mention_blocks.contains("p1"));
                let old_ptr = base_layout.blocks.as_ptr();

                let preedit = TextPreedit {
                    block_id: "code0".into(),
                    text: rich("let y = 2;\nlet z = 3;"),
                    hidden_blocks: vec!["p1".into(), "div1".into(), "p2".into()],
                };
                let hits_before = PREEDIT_HIDE_RANGE_SPLICE_HITS.with(|h| h.get());
                let spliced = flow
                    .relayout_preedit_hide_range(
                        base_layout,
                        &page_input,
                        window,
                        "note",
                        1,
                        true,
                        &preedit,
                    )
                    .unwrap_or_else(|_| panic!("code start hide-range splice"));
                assert_eq!(
                    PREEDIT_HIDE_RANGE_SPLICE_HITS.with(|h| h.get()),
                    hits_before + 1
                );
                assert_eq!(spliced.blocks.as_ptr(), old_ptr);
                assert_eq!(spliced.stats.laid_out, 1);
                // Hidden bodies stay cached for cancel; mention_blocks drops hidden IDs while hidden.
                assert!(flow.bodies.contains_key("p1"));
                assert!(flow.bodies.contains_key("div1"));
                assert!(flow.bodies.contains_key("p2"));
                assert!(!flow.mention_blocks.contains("p1"));

                // Cold layout from pruned snapshot.
                let mut pruned = page.clone();
                let note = &mut pruned.root.as_mut().unwrap().children[0];
                note.children[1].content = BlockContent::Code {
                    language: "rust".into(),
                    wrap: false,
                    text: "let y = 2;\nlet z = 3;".into(),
                    caption: String::new(),
                };
                note.children.drain(2..5);
                let mut pruned_input = input(&pruned, &titles, &images, ui::Direction::Ltr);
                pruned_input.doc_directory = Some(&dir);
                let cold_pruned = BlockFlow::new().layout_with_title_slot(
                    &pruned_input,
                    window,
                    None,
                    None,
                    true,
                    None,
                );
                assert_layouts_exact(
                    &spliced,
                    &cold_pruned,
                    &["h_open", "code0", "p3", "h_after", "p4"],
                    "spliced vs cold pruned",
                );

                // Full-pass FlowPass::flow skip fallback matches cold pruned too.
                let cold_skip = BlockFlow::new().layout_with_title_slot(
                    &page_input,
                    window,
                    None,
                    None,
                    true,
                    Some(&preedit),
                );
                assert_layouts_exact(
                    &cold_skip,
                    &cold_pruned,
                    &["h_open", "code0", "p3", "h_after", "p4"],
                    "flow skip vs cold pruned",
                );

                // Cancel restores p1..p2 from cached bodies (only code0 re-lays out) and restores mention_blocks.
                let restored =
                    flow.layout_with_title_slot(&page_input, window, None, None, true, None);
                assert_eq!(restored.stats.laid_out, 1);
                assert!(flow.mention_blocks.contains("p1"));
            })
            .unwrap();
        });
    }

    #[test]
    fn preedit_hide_range_rejects_guards_without_mutating_layout() {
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
                let mut page = sample_page();
                let children = &mut page.root.as_mut().unwrap().children[0].children;
                // Indices after sample_page (0..8):
                // 5=p3, 6=h_after, 7=p4, 8=p5, 9=num, 10=p6, 11=tbl, 12=p7, 13=callout_empty, 14=p8
                children.push(node(
                    "p5",
                    "affine:paragraph",
                    paragraph("before num"),
                    Vec::new(),
                ));
                children.push(node(
                    "num",
                    "affine:list",
                    BlockContent::List {
                        kind: ListType::Numbered,
                        checked: false,
                        collapsed: false,
                        order: Some(1),
                        text: rich("numbered"),
                        numbered_index: Some(1),
                        text_align: None,
                    },
                    Vec::new(),
                ));
                children.push(node(
                    "p6",
                    "affine:paragraph",
                    paragraph("before table"),
                    Vec::new(),
                ));
                children.push(node(
                    "tbl",
                    "affine:table",
                    BlockContent::Table(blocksuite_playground_doc::read::TableData::default()),
                    Vec::new(),
                ));
                children.push(node(
                    "p7",
                    "affine:paragraph",
                    paragraph("between"),
                    Vec::new(),
                ));
                children.push(node(
                    "callout_empty",
                    "affine:callout",
                    BlockContent::Callout {
                        icon: String::new(),
                        text: rich(""),
                        background_color: None,
                    },
                    Vec::new(),
                ));
                children.push(node(
                    "p8",
                    "affine:paragraph",
                    paragraph("after callout"),
                    Vec::new(),
                ));
                let mut flow = BlockFlow::new();
                let base = Rc::new(flow.layout_with_title_slot(
                    &input(&page, &titles, &images, ui::Direction::Ltr),
                    window,
                    None,
                    None,
                    true,
                    None,
                ));

                // Shared Rc rejected.
                let extra_ref = Rc::clone(&base);
                let preedit = TextPreedit {
                    block_id: "code0".into(),
                    text: rich("x"),
                    hidden_blocks: vec!["p1".into()],
                };
                let (base, laid) = expect_err(
                    flow.relayout_preedit_hide_range(
                        base,
                        &input(&page, &titles, &images, ui::Direction::Ltr),
                        window,
                        "note",
                        1,
                        true,
                        &preedit,
                    ),
                    "shared Rc",
                );
                assert_eq!(laid, 0);
                drop(extra_ref);

                let rejected_cases = [
                    ("heading start", 0, "h_open", vec!["code0"]),
                    ("next visible numbered list", 7, "p4", vec!["p5"]),
                    ("hidden heading", 5, "p3", vec!["h_after", "p4"]),
                    ("hidden numbered end", 8, "p5", vec!["num"]),
                    ("hidden numbered intermediate", 8, "p5", vec!["num", "p6"]),
                    ("hidden table intermediate", 10, "p6", vec!["tbl", "p7"]),
                    (
                        "hidden empty callout intermediate",
                        12,
                        "p7",
                        vec!["callout_empty", "p8"],
                    ),
                ];
                let mut base = base;
                for (label, slot, start_id, hidden_ids) in rejected_cases {
                    let pre = TextPreedit {
                        block_id: start_id.into(),
                        text: rich("x"),
                        hidden_blocks: hidden_ids.into_iter().map(str::to_owned).collect(),
                    };
                    let (returned, laid) = expect_err(
                        flow.relayout_preedit_hide_range(
                            base,
                            &input(&page, &titles, &images, ui::Direction::Ltr),
                            window,
                            "note",
                            slot,
                            true,
                            &pre,
                        ),
                        label,
                    );
                    assert_eq!(laid, 0, "{label}: laid_out");
                    base = returned;
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn preedit_hide_range_64_plus_preserves_lookup_indexes() {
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
                let mut page = sample_page();
                let children = &mut page.root.as_mut().unwrap().children[0].children;
                for i in 5..70 {
                    children.push(node(
                        &format!("p{i}"),
                        "affine:paragraph",
                        paragraph(&format!("para {i}")),
                        Vec::new(),
                    ));
                }
                let page_input = input(&page, &titles, &images, ui::Direction::Ltr);
                let mut flow = BlockFlow::new();
                let prev = Rc::new(flow.layout_with_title_slot(
                    &page_input,
                    window,
                    None,
                    None,
                    true,
                    None,
                ));
                assert!(prev.blocks.len() >= 64);
                let _ = prev.position("code0");
                let _ = prev.cull_index();
                let _ = prev.audio_block_indices();
                let counts_before = crate::block_flow::body::FlowLookup::build_counts();

                let preedit = TextPreedit {
                    block_id: "code0".into(),
                    text: rich("let x = 1;"),
                    hidden_blocks: vec!["p1".into(), "div1".into(), "p2".into()],
                };
                let spliced = flow
                    .relayout_preedit_hide_range(
                        prev,
                        &page_input,
                        window,
                        "note",
                        1,
                        true,
                        &preedit,
                    )
                    .ok()
                    .expect("preedit hide range on >= 64 blocks must succeed");
                spliced.assert_lookup_matches_cold();
                assert_eq!(spliced.position("p1"), None);
                assert!(spliced.position("p69").is_some());
                let _ = spliced.cull_index();
                let _ = spliced.audio_block_indices();
                assert_eq!(
                    crate::block_flow::body::FlowLookup::build_counts(),
                    counts_before
                );
            })
            .unwrap();
        });
    }
}

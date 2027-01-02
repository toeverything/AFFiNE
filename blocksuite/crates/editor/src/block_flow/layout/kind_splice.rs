use super::{
    BTreeSet, BlockContent, BlockFlow, BodyArgs, FlowEnvironment, FlowInput, FlowKind, FlowLayout,
    FlowStats, FormFactor, Rc, TextPreedit, Window, insert_splice::is_numbered_list,
    is_exact_f32_int, node_has_gutter_chevron, reuse::top_level_node_align,
};

impl BlockFlow {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn relayout_paragraph_kind_splice(
        &mut self,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        window: &Window,
        parent_id: &str,
        slot: usize,
        block_id: &str,
        calendar_can_add: bool,
        text_preedit: Option<&TextPreedit>,
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        if !previous.lookup.exact_int_y()
            || !is_exact_f32_int(previous.height)
            || self.has_embedded_doc
            || self.has_surface_ref_affected_by_note(parent_id)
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
                .find(|child| child.id == parent_id && child.is_page_visible_note())
        }) else {
            return Err((previous, 0));
        };
        let Some(node) = note.children.get(slot).filter(|node| node.id == block_id) else {
            return Err((previous, 0));
        };
        let BlockContent::Paragraph {
            kind,
            collapsed: false,
            ..
        } = node.content
        else {
            return Err((previous, 0));
        };
        if node.is_edgeless_only()
            || !node.children.is_empty()
            || previous.lookup.is_folded(block_id)
            || self.local_collapsed.contains(block_id)
            || self.local_expanded.contains(block_id)
            || self.under_collapsed_heading(&note.children[..slot])
        {
            return Err((previous, 0));
        }
        let Some(flow_idx) = previous.position(block_id) else {
            return Err((previous, 0));
        };
        let old = &previous.blocks[flow_idx];
        let Some(old_cache) = self
            .bodies
            .get(block_id)
            .filter(|(_, body)| Rc::ptr_eq(body, &old.body))
        else {
            return Err((previous, 0));
        };
        if old.is_title_block
            || old.x != 0.0
            || old.args.list_depth != 0
            || old.args.width != input.width
            || !matches!(old.body.kind, FlowKind::Paragraph(old_kind) if old_kind != kind)
            || !is_exact_f32_int(old.y)
            || !is_exact_f32_int(old.body.height)
        {
            return Err((previous, 0));
        }

        let prev_node = note.children[..slot]
            .iter()
            .rfind(|n| !n.is_edgeless_only());
        let next_node = note.children[slot + 1..]
            .iter()
            .find(|n| !n.is_edgeless_only());
        let prev_block = flow_idx.checked_sub(1).and_then(|i| previous.blocks.get(i));
        let next_block = previous.blocks.get(flow_idx + 1);
        let prev_block = match prev_node {
            Some(n) => match prev_block {
                Some(b) if b.block_id == n.id && n.children.is_empty() => Some(b),
                _ => return Err((previous, 0)),
            },
            None => None,
        };
        let next_block = match (next_node, next_block) {
            (Some(n), Some(b)) if b.block_id == n.id && !is_numbered_list(n) => Some(b),
            (None, None) => None,
            _ => return Err((previous, 0)),
        };

        let old_top = old.body.margin_top;
        let old_y = old.y;
        let old_end = (old.y + old.body.height) + old.body.margin_bottom;
        let prev_end = prev_block.map(|b| (b.y + b.body.height, b.body.margin_bottom));
        let next_start = next_block.map(|b| (b.y, b.body.margin_top));
        let mut layout = match Rc::try_unwrap(previous) {
            Ok(layout) => layout,
            Err(previous) => return Err((previous, 0)),
        };

        let default_align = self
            .container_text_style
            .default_align
            .unwrap_or_else(|| input.start_align());
        let args = BodyArgs {
            width: input.width,
            list_depth: 0,
            align: top_level_node_align(node, default_align),
        };
        let phone_calendar_can_add = calendar_can_add && input.form_factor == FormFactor::Phone;
        let old_cache = old_cache.clone();
        let dirty = BTreeSet::from([block_id.to_owned()]);
        let (placed, stats) = self.with_pass(
            input,
            window,
            Some(&dirty),
            (0, BTreeSet::new()),
            None,
            |pass, env_fp| {
                let was_mentioned = pass.mention_blocks.contains(block_id);
                let body = pass.body_for(
                    node,
                    args,
                    FlowEnvironment::new(env_fp, phone_calendar_can_add),
                );
                let y = match prev_end {
                    Some((end, margin)) => end + margin.max(body.margin_top),
                    None => old_y + (body.margin_top - old_top),
                };
                let end = y + body.height;
                let (seam, old_seam) = match next_start {
                    Some((next_y, margin)) => (end + body.margin_bottom.max(margin), next_y),
                    None => (end + body.margin_bottom, old_end),
                };
                let dy = seam - old_seam;
                let height = layout.height + dy;
                if matches!(body.kind, FlowKind::Paragraph(_))
                    && [
                        body.height,
                        body.margin_top,
                        body.margin_bottom,
                        y,
                        seam,
                        dy.abs(),
                        height,
                    ]
                    .into_iter()
                    .all(is_exact_f32_int)
                {
                    return (Some((body, y, dy, height)), pass.stats);
                }
                pass.previous
                    .insert(ui::SharedString::from(block_id), old_cache);
                if was_mentioned {
                    pass.mention_blocks.insert(block_id.to_owned());
                } else {
                    pass.mention_blocks.remove(block_id);
                }
                (None, pass.stats)
            },
        );
        let Some((body, y, dy, height)) = placed else {
            return Err((Rc::new(layout), stats.laid_out));
        };
        if let Some(prev_node) = prev_node {
            let prev = &mut layout.blocks[flow_idx - 1];
            prev.has_gutter_chevron =
                node_has_gutter_chevron(prev.body.kind, prev_node, Some(node));
        }
        let block = &mut layout.blocks[flow_idx];
        block.has_gutter_chevron = node_has_gutter_chevron(body.kind, node, next_node);
        block.body = body;
        block.args = args;
        block.y = y;
        if dy != 0.0 {
            for block in &mut layout.blocks[flow_idx + 1..] {
                block.y += dy;
            }
        }
        let old_len = layout.blocks.len();
        layout.height = height.max(0.0);
        layout.lookup.patch_after_splice(
            &layout.blocks,
            old_len,
            0,
            0,
            0,
            flow_idx..(flow_idx + 1),
            dy,
            true,
        );
        layout.stats = FlowStats {
            laid_out: stats.laid_out,
            reused: layout.blocks.len().saturating_sub(stats.laid_out),
        };
        Ok(Rc::new(layout))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::{
        read::{BlockNode, PageSnapshot, RichText},
        schema::{ListType, ParagraphType},
    };
    use ui::{AppContext, Application, Direction, EmptyView, HeadlessPlatform, WindowOptions};
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::block_flow::layout::{
        splice::tests::{assert_layouts_exact, expect_err, input, page_of},
        tests::{node, paragraph, rich},
    };
    use crate::block_flow::{EditorTypography, FlowStructuralSplice, inline::Prim};
    use crate::directory::InMemoryDocDirectory;
    use crate::theme::register_bundled_fonts;

    fn with_window(run: impl FnOnce(&Window)) {
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| EmptyView)))
            .unwrap();
        app.update(|cx| win.update(cx, |_, w, _| run(w)).unwrap());
    }

    fn children(page: &mut PageSnapshot) -> &mut Vec<BlockNode> {
        &mut page.root.as_mut().unwrap().children[0].children
    }

    fn set_kind(node: &mut BlockNode, kind: ParagraphType, folded: bool) {
        let BlockContent::Paragraph {
            kind: old,
            collapsed,
            ..
        } = &mut node.content
        else {
            panic!("expected a paragraph");
        };
        *old = kind;
        *collapsed = folded;
    }

    fn splice(
        flow: &mut BlockFlow,
        previous: Rc<FlowLayout>,
        input: &FlowInput<'_>,
        window: &Window,
        parent_id: &str,
        slot: usize,
        block_id: &str,
    ) -> Result<Rc<FlowLayout>, (Rc<FlowLayout>, usize)> {
        flow.relayout_structural_splice(
            previous,
            input,
            window,
            FlowStructuralSplice::ParagraphKind {
                parent_id,
                slot,
                block_id,
            },
            true,
            None,
        )
    }

    fn assert_geometry(got: &FlowLayout, want: &FlowLayout, label: &str) {
        assert_layouts_exact(got, want, &[], label);
        assert_eq!(got.height.to_bits(), want.height.to_bits(), "{label}");
        for (g, w) in got.blocks.iter().zip(&want.blocks) {
            assert_eq!(
                [g.x.to_bits(), g.y.to_bits(), g.body.height.to_bits()],
                [w.x.to_bits(), w.y.to_bits(), w.body.height.to_bits()],
                "{label}: {}",
                g.block_id
            );
        }
        assert_eq!(
            got.cull_index().map(|c| &c.prefix_bottom),
            want.cull_index().map(|c| &c.prefix_bottom),
            "{label}: cull bounds"
        );
    }

    #[test]
    fn paragraph_kind_splice_matches_cold_geometry_chevrons_slots_and_rtl() {
        let titles = BTreeMap::new();
        let images = HashMap::new();
        with_window(|window| {
            for (prior, chevrons) in [
                (ParagraphType::H1, [true, false, true]),
                (ParagraphType::H2, [false, false, true]),
            ] {
                let mut page = page_of(80);
                let neighbor = &mut children(&mut page)[39];
                neighbor.content = paragraph("");
                set_kind(neighbor, prior, false);
                let mut flow = BlockFlow::new();
                let mut old =
                    Rc::new(flow.layout(&input(&page, &titles, &images, Direction::Ltr), window));
                for (kind, chevron) in [ParagraphType::H2, ParagraphType::H1, ParagraphType::Text]
                    .into_iter()
                    .zip(chevrons)
                {
                    assert!(old.position("p40").is_some());
                    assert!(old.cull_index().is_some());
                    assert!(old.audio_block_indices().is_empty());
                    let builds_before = crate::block_flow::FlowLookup::build_counts();
                    let ptr = old.blocks.as_ptr();
                    set_kind(&mut children(&mut page)[40], kind, false);
                    let edited = input(&page, &titles, &images, Direction::Ltr);
                    old = splice(&mut flow, old, &edited, window, "note", 40, "p40")
                        .unwrap_or_else(|(_, laid)| {
                            panic!("heading sequence refused after {laid}")
                        });
                    assert_eq!(old.blocks.as_ptr(), ptr);
                    assert_eq!(old.stats.laid_out, 1);
                    assert_eq!(old.block("p39").unwrap().has_gutter_chevron, chevron);
                    old.assert_lookup_matches_cold();
                    assert!(old.cull_index().is_some());
                    assert!(old.audio_block_indices().is_empty());
                    assert_eq!(
                        crate::block_flow::FlowLookup::build_counts(),
                        builds_before,
                        "paragraph_kind splice must not rebuild ids/cull/audio"
                    );
                    assert_geometry(&old, &BlockFlow::new().layout(&edited, window), "heading");
                }
            }

            for (slot, title, direction, before_kind, after_kind) in [
                (
                    0,
                    None,
                    Direction::Ltr,
                    ParagraphType::Text,
                    ParagraphType::H2,
                ),
                (
                    0,
                    Some(76.0),
                    Direction::Ltr,
                    ParagraphType::H2,
                    ParagraphType::Text,
                ),
                (
                    79,
                    None,
                    Direction::Ltr,
                    ParagraphType::H2,
                    ParagraphType::Text,
                ),
                (
                    22,
                    None,
                    Direction::Rtl,
                    ParagraphType::Text,
                    ParagraphType::Quote,
                ),
                (
                    22,
                    None,
                    Direction::Rtl,
                    ParagraphType::Quote,
                    ParagraphType::Text,
                ),
            ] {
                let mut page = page_of(80);
                set_kind(&mut children(&mut page)[slot], before_kind, false);
                let id = format!("p{slot}");
                let full = |flow: &mut BlockFlow, page: &PageSnapshot| {
                    flow.layout_with_title_slot(
                        &input(page, &titles, &images, direction),
                        window,
                        None,
                        title,
                        true,
                        None,
                    )
                };
                let mut flow = BlockFlow::new();
                let old = Rc::new(full(&mut flow, &page));
                assert!(old.cull_index().is_some());
                set_kind(&mut children(&mut page)[slot], after_kind, false);
                let edited = input(&page, &titles, &images, direction);
                let got = splice(&mut flow, old, &edited, window, "note", slot, &id)
                    .unwrap_or_else(|(_, laid)| {
                        panic!("{before_kind:?} to {after_kind:?} refused after {laid}")
                    });
                let want = full(&mut BlockFlow::new(), &page);
                assert_geometry(&got, &want, &id);
                assert_layouts_exact(&got, &want, &[&id], "paragraph caret and padding");
            }
        });
    }

    #[test]
    fn paragraph_kind_splice_refuses_ambiguous_visibility_neighbors_and_geometry() {
        use ParagraphType::{H2, H3, Text};

        let titles = BTreeMap::new();
        let images = HashMap::new();
        with_window(|window| {
            for (case, old_kind, new_kind, target_folded) in [
                ("folded prefix", H2, Text, false),
                ("folded prefix", H2, H3, false),
                ("stored fold", Text, H2, true),
                ("stored fold", H2, Text, true),
                ("local expand", H2, Text, false),
                ("local collapse", Text, H2, false),
                ("previous subtree", Text, H2, false),
                ("numbered neighbor", Text, H2, false),
                ("transcription neighbor", Text, H2, false),
                ("embedded document", Text, H2, false),
                ("note projection", Text, H2, false),
                ("fractional page", Text, H2, false),
            ] {
                let mut page = page_of(8);
                let blocks = children(&mut page);
                set_kind(&mut blocks[2], old_kind, target_folded);
                match case {
                    "folded prefix" => set_kind(&mut blocks[1], H2, true),
                    "previous subtree" => {
                        blocks[1].children.push(node(
                            "nested",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: Text,
                                text: rich("nested"),
                                text_align: None,
                                collapsed: false,
                            },
                            Vec::new(),
                        ));
                    }
                    "numbered neighbor" => {
                        blocks[3] = node(
                            "p3",
                            "affine:list",
                            BlockContent::List {
                                kind: ListType::Numbered,
                                checked: false,
                                text: rich("one"),
                                order: None,
                                numbered_index: Some(1),
                                text_align: None,
                                collapsed: false,
                            },
                            Vec::new(),
                        );
                    }
                    "transcription neighbor" => {
                        blocks[3] = node(
                            "p3",
                            "affine:transcription",
                            BlockContent::Transcription(Default::default()),
                            Vec::new(),
                        );
                    }
                    "embedded document" => {
                        blocks.push(node(
                            "embed",
                            "affine:embed-linked-doc",
                            BlockContent::EmbedLinkedDoc {
                                page_id: "doc".into(),
                                style: "vertical".into(),
                                caption: String::new(),
                            },
                            Vec::new(),
                        ));
                    }
                    "note projection" => {
                        let root = page.root.as_mut().unwrap();
                        if let BlockContent::Note { xywh, .. } = &mut root.children[0].content {
                            *xywh = "[10,10,400,400]".into();
                        }
                        root.children.push(node(
                            "surface",
                            "affine:surface",
                            BlockContent::Surface {
                                element_count: 0,
                                elements: Vec::new(),
                            },
                            vec![node(
                                "frame",
                                "affine:frame",
                                BlockContent::Frame {
                                    title: rich("Frame"),
                                    xywh: "[0,0,600,600]".into(),
                                },
                                Vec::new(),
                            )],
                        ));
                        root.children.push(node(
                            "reference",
                            "affine:surface-ref",
                            BlockContent::SurfaceRef {
                                reference: "frame".into(),
                                ref_flavour: "affine:frame".into(),
                                caption: String::new(),
                            },
                            Vec::new(),
                        ));
                    }
                    _ => {}
                }
                let mut flow = BlockFlow::new();
                let mut cold = BlockFlow::new();
                match case {
                    "local collapse" => {
                        flow.local_collapsed.insert("p2".into());
                        cold.local_collapsed.insert("p2".into());
                    }
                    "previous subtree" => {
                        flow.local_collapsed.insert("p1".into());
                        cold.local_collapsed.insert("p1".into());
                    }
                    _ => {}
                }
                let typography = (case == "fractional page")
                    .then(|| EditorTypography::new(Default::default(), 16.6));
                let page_input = |snapshot| {
                    let mut i = input(snapshot, &titles, &images, Direction::Ltr);
                    i.typography = typography.clone();
                    i
                };
                let before = Rc::new(flow.layout(&page_input(&page), window));
                if case == "local expand" {
                    flow.local_expanded.insert("p2".into());
                    cold.local_expanded.insert("p2".into());
                }
                if case == "fractional page" {
                    assert!(!before.lookup.exact_int_y());
                }
                if case == "note projection" {
                    assert!(flow.has_surface_ref_affected_by_note("note"));
                }
                if case == "folded prefix" {
                    assert!(before.block("p2").is_some());
                }
                let ptr = Rc::as_ptr(&before);
                let mut edited = page.clone();
                set_kind(&mut children(&mut edited)[2], new_kind, target_folded);
                let edited_input = page_input(&edited);
                let (old, laid) = expect_err(
                    splice(&mut flow, before, &edited_input, window, "note", 2, "p2"),
                    case,
                );
                assert_eq!(Rc::as_ptr(&old), ptr, "{case}");
                assert_eq!(laid, 0, "{case}");
                let result = flow.layout(&edited_input, window);
                if case == "folded prefix" {
                    assert!(result.block("p2").is_none());
                }
                assert_geometry(&result, &cold.layout(&edited_input, window), case);
            }
        });
    }

    #[test]
    fn paragraph_kind_splice_respects_note_seams_and_callout_children() {
        let titles = BTreeMap::new();
        let images = HashMap::new();
        with_window(|window| {
            let mut page = page_of(4);
            let mut second = page.root.as_ref().unwrap().children[0].clone();
            second.id = "second".into();
            for n in &mut second.children {
                n.id = format!("second-{}", n.id);
            }
            page.root.as_mut().unwrap().children.push(second);
            for (note, id, slot, hit) in [
                ("note", "p3", 3, false),
                ("second", "second-p0", 0, true),
                ("second", "second-p3", 3, true),
            ] {
                let mut flow = BlockFlow::new();
                let previous =
                    Rc::new(flow.layout(&input(&page, &titles, &images, Direction::Ltr), window));
                let mut edit = page.clone();
                let parent = edit
                    .root
                    .as_mut()
                    .unwrap()
                    .children
                    .iter_mut()
                    .find(|n| n.id == note)
                    .unwrap();
                set_kind(&mut parent.children[slot], ParagraphType::H1, false);
                let edited = input(&edit, &titles, &images, Direction::Ltr);
                let result = splice(&mut flow, previous, &edited, window, note, slot, id);
                let got = if hit {
                    result.unwrap_or_else(|(_, laid)| panic!("{id}: refused after {laid}"))
                } else {
                    assert_eq!(expect_err(result, id).1, 0);
                    Rc::new(flow.layout(&edited, window))
                };
                assert_geometry(&got, &BlockFlow::new().layout(&edited, window), id);
            }

            let mut page = page_of(4);
            let child = children(&mut page).remove(1);
            children(&mut page).insert(
                1,
                node(
                    "callout",
                    "affine:callout",
                    BlockContent::Callout {
                        icon: "🙂".into(),
                        text: rich(""),
                        background_color: None,
                    },
                    vec![child],
                ),
            );
            for kind in [ParagraphType::H1, ParagraphType::Text] {
                let mut flow = BlockFlow::new();
                let previous =
                    Rc::new(flow.layout(&input(&page, &titles, &images, Direction::Ltr), window));
                set_kind(&mut children(&mut page)[1].children[0], kind, false);
                let edited = input(&page, &titles, &images, Direction::Ltr);
                let (old, laid) = expect_err(
                    splice(&mut flow, previous, &edited, window, "callout", 0, "p1"),
                    "callout child",
                );
                assert_eq!(laid, 0);
                assert_ne!(
                    old.block("p1").unwrap().body.kind,
                    FlowKind::Paragraph(kind)
                );
                let got = flow.layout(&edited, window);
                let want = BlockFlow::new().layout(&edited, window);
                assert_geometry(&got, &want, "callout child");
                let icon_y = |layout: &FlowLayout| {
                    layout
                        .block("callout")
                        .unwrap()
                        .body
                        .prims
                        .iter()
                        .find_map(|prim| match prim {
                            Prim::Text { y, .. } => Some(y.to_bits()),
                            Prim::Icon { rect, .. } => Some(rect.y.to_bits()),
                            _ => None,
                        })
                };
                let was_y = f32::from_bits(icon_y(&old).unwrap());
                let want_y = f32::from_bits(icon_y(&want).unwrap());
                assert_eq!(
                    want_y - was_y,
                    if kind == ParagraphType::H1 { 6.0 } else { -6.0 }
                );
                assert_eq!(icon_y(&got), icon_y(&want));
            }
        });
    }

    #[test]
    fn paragraph_kind_splice_late_refusal_restores_body_and_mentions() {
        let titles = BTreeMap::new();
        let images = HashMap::new();
        let directory = InMemoryDocDirectory::default();
        with_window(|window| {
            let mut page = page_of(8);
            let mut attrs = TextAttributes::new();
            attrs.insert(
                "mention".into(),
                Any::Object(Box::new(
                    [
                        ("member".into(), Any::String("member".into())),
                        ("type".into(), Any::String("User".into())),
                    ]
                    .into_iter()
                    .collect(),
                )),
            );
            children(&mut page)[2].content = BlockContent::Paragraph {
                kind: ParagraphType::H2,
                text: RichText {
                    plain: " ".into(),
                    delta: vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(attrs),
                    }],
                },
                text_align: None,
                collapsed: false,
            };
            let mut flow = BlockFlow::new();
            let mut before = input(&page, &titles, &images, Direction::Ltr);
            before.doc_directory = Some(&directory);
            let old = Rc::new(flow.layout(&before, window));
            assert!(old.lookup.exact_int_y());
            assert!(flow.mention_blocks.contains("p2"));
            let cache = flow.bodies["p2"].clone();
            let mentions = flow.mention_blocks.clone();
            let old_height = old.height.to_bits();
            children(&mut page)[2].content = paragraph("a plain paragraph");
            let mut edited = input(&page, &titles, &images, Direction::Ltr);
            edited.doc_directory = Some(&directory);
            edited.typography = Some(EditorTypography::new(Default::default(), 16.6));
            let (returned, count) = expect_err(
                splice(&mut flow, old, &edited, window, "note", 2, "p2"),
                "fractional new body",
            );
            assert_eq!(count, 1);
            assert_eq!(returned.height.to_bits(), old_height);
            assert!(Rc::ptr_eq(&returned.block("p2").unwrap().body, &cache.1));
            assert_eq!(flow.bodies["p2"].0, cache.0);
            assert!(Rc::ptr_eq(&flow.bodies["p2"].1, &cache.1));
            assert_eq!(flow.mention_blocks, mentions);
            let got = flow.layout(&edited, window);
            assert!(!flow.mention_blocks.contains("p2"));
            assert_geometry(
                &got,
                &BlockFlow::new().layout(&edited, window),
                "fractional new body",
            );
        });
    }
}

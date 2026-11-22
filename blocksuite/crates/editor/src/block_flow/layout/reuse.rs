use super::{
    BTreeSet, BlockBody, BlockFlow, BlockNode, BodyArgs, FlowEnvironment, FlowInput, FlowLayout,
    FlowPass, FlowStats, FormFactor, Rc, TextPreedit, Window,
};

impl BlockFlow {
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
        let fp = self.node_fingerprint_hash_with_env(node, width, list_depth, align, env_fp);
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
                b.body.prims.len(),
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
}

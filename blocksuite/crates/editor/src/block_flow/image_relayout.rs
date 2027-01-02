use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use ui::Window;

use super::{
    BlockBody, BlockFlow, FlowBlock, FlowInput, FlowKind, FlowLayout, FlowStats,
    layout::is_exact_f32_int, rich_blocks::FlowEnvironment,
};

fn collect_image_targets<'a>(
    nodes: &'a [BlockNode],
    dirty_ids: &BTreeSet<String>,
    out: &mut HashMap<&'a str, &'a BlockNode>,
) {
    for node in nodes {
        if node.is_edgeless_only() {
            continue;
        }
        if dirty_ids.contains(&node.id) {
            out.insert(node.id.as_str(), node);
        }
        collect_image_targets(&node.children, dirty_ids, out);
    }
}

impl BlockFlow {
    /// Incrementally re-lay out only the Page-visible `affine:image` blocks named in `dirty_ids`
    /// over `prev`, updating downstream block `y` offsets only when an image height changes.
    ///
    /// Returns an error if any target block cannot be patched linearly. Then the caller runs
    /// the page pass, which reuses the image bodies laid out here. The error is the number of
    /// bodies laid out here, which the caller adds to the `laid_out` count of that pass.
    pub fn relayout_image_blocks(
        &mut self,
        prev: &FlowLayout,
        input: &FlowInput<'_>,
        dirty_ids: &BTreeSet<String>,
        window: &Window,
    ) -> Result<FlowLayout, usize> {
        if dirty_ids.is_empty() {
            return Ok(FlowLayout {
                blocks: prev.blocks.clone(),
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats {
                    laid_out: 0,
                    reused: prev.blocks.len(),
                },
                lookup: prev.lookup.clone_page_facts(prev.lookup.exact_int_y()),
            });
        }
        if !self.surface_refs_affected_by_blocks(dirty_ids).is_empty() {
            return Err(0);
        }

        let root = input.snapshot.root.as_ref().ok_or(0usize)?;
        let mut targets: HashMap<&str, &BlockNode> = HashMap::with_capacity(dirty_ids.len());
        for child in &root.children {
            if child.is_edgeless_only() {
                continue;
            }
            match &child.content {
                BlockContent::Note { hidden: true, .. } => continue,
                BlockContent::Note { .. } => {
                    collect_image_targets(&child.children, dirty_ids, &mut targets);
                }
                _ => collect_image_targets(std::slice::from_ref(child), dirty_ids, &mut targets),
            }
        }

        let exact_layout = prev.lookup.exact_int_y()
            && prev.blocks.first().is_none_or(|b| is_exact_f32_int(b.y))
            && is_exact_f32_int(prev.height);
        let mut seen_visible = BTreeSet::new();
        let mut updates: Vec<(usize, Rc<BlockBody>, f32)> = Vec::new();
        let patched = self.with_pass(
            input,
            window,
            Some(dirty_ids),
            (0, BTreeSet::new()),
            None,
            |pass, env_fp| {
                // Only image bodies are laid out here, and they do not read the calendar flag.
                let env = FlowEnvironment::new(env_fp, false);
                for (idx, block) in prev.blocks.iter().enumerate() {
                    if !dirty_ids.contains(&block.block_id) {
                        continue;
                    }
                    let Some(node) = targets
                        .get(block.block_id.as_str())
                        .filter(|node| matches!(node.content, BlockContent::Image { .. }))
                        .filter(|_| block.body.kind == FlowKind::Image)
                    else {
                        return Err(pass.stats.laid_out);
                    };
                    seen_visible.insert(block.block_id.as_str());
                    // A callout sizes itself around its children. Allow height changes only
                    // outside a callout and when coordinates stay exact f32 integers.
                    let outside_callouts = !prev.lookup.has_callout()
                        || (input.width > 1.0
                            && block.x == 0.0
                            && block.args.list_depth == 0
                            && block.args.width == input.width);
                    let new_body = pass.body_for(node, block.args, env);
                    let delta_h = new_body.height - block.body.height;
                    if !new_body.height.is_finite() || !delta_h.is_finite() {
                        return Err(pass.stats.laid_out);
                    }
                    if delta_h != 0.0
                        && (!outside_callouts
                            || !exact_layout
                            || !is_exact_f32_int(block.y)
                            || !is_exact_f32_int(block.body.height)
                            || !is_exact_f32_int(new_body.height)
                            || !is_exact_f32_int(delta_h.abs()))
                    {
                        return Err(pass.stats.laid_out);
                    }
                    updates.push((idx, new_body, delta_h));
                }
                Ok(())
            },
        );
        patched?;

        // Hidden blocks (collapsed under a heading/toggle) are not in `prev.blocks`; drop any
        // cached body so expanding later lays them out with the updated image slot.
        for id in dirty_ids {
            if !seen_visible.contains(id.as_str()) {
                self.bodies.remove(id.as_str());
            }
        }

        let laid_out = updates.len();
        let reused = prev.blocks.len().saturating_sub(laid_out);
        let mut blocks: Vec<FlowBlock> = prev.blocks.clone();
        if updates.is_empty() {
            return Ok(FlowLayout {
                blocks,
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats {
                    laid_out: 0,
                    reused,
                },
                lookup: prev.lookup.clone_page_facts(prev.lookup.exact_int_y()),
            });
        }

        let any_height_changed = updates.iter().any(|(_, _, dh)| *dh != 0.0);
        if !any_height_changed {
            for (idx, new_body, _) in updates {
                blocks[idx].body = new_body;
            }
            return Ok(FlowLayout {
                blocks,
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats { laid_out, reused },
                lookup: prev.lookup.clone_page_facts(prev.lookup.exact_int_y()),
            });
        }

        let first_idx = updates[0].0;
        let mut acc_dy = 0.0_f32;
        let mut update_cursor = 0usize;
        for (idx, block) in blocks.iter_mut().enumerate().skip(first_idx) {
            let new_y = block.y + acc_dy;
            if !is_exact_f32_int(new_y) {
                return Err(laid_out);
            }
            block.y = new_y;
            if let Some((target_idx, new_body, delta_h)) = updates.get(update_cursor)
                && *target_idx == idx
            {
                block.body = Rc::clone(new_body);
                acc_dy += *delta_h;
                if !is_exact_f32_int(acc_dy.abs()) {
                    return Err(laid_out);
                }
                update_cursor += 1;
            }
        }
        let new_height = prev.height + acc_dy;
        if !is_exact_f32_int(new_height) {
            return Err(laid_out);
        }

        Ok(FlowLayout {
            blocks,
            width: prev.width,
            height: new_height,
            direction: prev.direction,
            stats: FlowStats { laid_out, reused },
            lookup: prev.lookup.clone_page_facts(false),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use blocksuite_playground_doc::read::PageSnapshot;
    use ui::{AppContext as _, Application, HeadlessPlatform, RenderImage, WindowOptions};

    use super::*;
    use crate::block_flow::layout::tests::{large_page, node};
    use crate::block_flow::{FormFactor, ImageSlot, Prim};
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    fn input<'a>(
        page: &'a PageSnapshot,
        titles: &'a BTreeMap<String, String>,
        images: &'a HashMap<String, ImageSlot>,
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
            direction: ui::Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        }
    }

    #[test]
    fn refused_image_patch_reports_the_image_bodies_that_the_page_pass_reuses() {
        let mut page = large_page();
        page.root.as_mut().unwrap().children[0].children[20] = node(
            "img",
            "affine:image",
            BlockContent::Image {
                source_id: "blob".into(),
                width: Some(200.0),
                height: Some(100.0),
                caption: String::new(),
                text_align: None,
            },
            vec![],
        );
        // (dirty blocks, error): the patch stops at the first block that is no image.
        let cases: [(&[&str], Result<(), usize>); 3] = [
            (&["img"], Ok(())),
            (&["img", "p30"], Err(1)),
            (&["p10", "img"], Err(0)),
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
                    let titles = BTreeMap::new();
                    let loading = HashMap::new();
                    let failed = HashMap::from([("blob".to_string(), ImageSlot::Unavailable)]);
                    for (dirty, want) in cases {
                        let dirty: BTreeSet<String> =
                            dirty.iter().map(|id| (*id).to_string()).collect();
                        let mut flow = BlockFlow::new();
                        let prev = flow.layout(&input(&page, &titles, &loading), window);
                        let edited = input(&page, &titles, &failed);
                        let got = flow.relayout_image_blocks(&prev, &edited, &dirty, window);
                        assert_eq!(got.as_ref().map(|_| ()).map_err(|n| *n), want, "{dirty:?}");
                        let Err(refused) = got else {
                            assert_eq!(got.unwrap().stats.laid_out, 1, "{dirty:?}");
                            continue;
                        };
                        let pass = flow.layout_with_title_slot(
                            &edited,
                            window,
                            Some(&dirty),
                            None,
                            false,
                            None,
                        );
                        assert_eq!(pass.stats.laid_out + refused, 1, "{dirty:?}");
                    }
                })
                .unwrap();
        });
    }

    /// Bits of the image box, the block height, the caption, the next block and the page.
    fn image_geometry(layout: &FlowLayout) -> Vec<u32> {
        let img = layout.block("img").expect("image block");
        let rect = img
            .body
            .prims
            .iter()
            .find_map(|prim| match prim {
                Prim::Image { rect, .. } | Prim::Quad { rect, .. } => Some(*rect),
                _ => None,
            })
            .expect("image box");
        let caption = img.body.caption_slot.as_ref().expect("caption");
        let next = layout.block("p21").expect("next block");
        [
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            img.y,
            img.body.height,
            caption.rect.x,
            caption.rect.y,
            caption.rect.w,
            caption.rect.h,
            caption.text_origin.0,
            caption.text_origin.1,
            next.y,
            layout.height,
        ]
        .map(f32::to_bits)
        .to_vec()
    }

    #[test]
    fn header_size_gives_loading_the_ready_geometry_and_relays_out_once_it_arrives() {
        let slots = |slot: Option<ImageSlot>| -> HashMap<String, ImageSlot> {
            slot.map(|slot| ("blob".to_string(), slot))
                .into_iter()
                .collect()
        };
        let no_size = slots(Some(ImageSlot::Loading(None)));
        let cases = [
            (None, None, (640, 400)),
            (Some(300.0), None, (640, 400)),
            (Some(300.0), Some(120.0), (640, 400)),
            (None, Some(120.0), (640, 400)),
            (None, None, (1600, 900)),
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
                    let titles = BTreeMap::new();
                    let dirty = BTreeSet::from(["img".to_string()]);
                    for (width, height, (nw, nh)) in cases {
                        let ready_img = Arc::new(RenderImage::new(vec![image::Frame::new(
                            image::RgbaImage::new(nw, nh),
                        )]));
                        let ready = slots(Some(ImageSlot::Ready(ready_img.clone())));
                        let sized = slots(Some(ImageSlot::Loading(Some((nw, nh)))));
                        let mut page = large_page();
                        page.root.as_mut().unwrap().children[0].children[20] = node(
                            "img",
                            "affine:image",
                            BlockContent::Image {
                                source_id: "blob".into(),
                                width,
                                height,
                                caption: "Caption".into(),
                                text_align: None,
                            },
                            vec![],
                        );
                        let full = |images: &HashMap<String, ImageSlot>| {
                            BlockFlow::new().layout(&input(&page, &titles, images), window)
                        };
                        let want = image_geometry(&full(&ready));
                        assert_eq!(image_geometry(&full(&sized)), want, "{width:?} {height:?}");

                        // Loading without size -> with size -> ready, patched in place.
                        let mut flow = BlockFlow::new();
                        let first = flow.layout(&input(&page, &titles, &no_size), window);
                        let with_size = flow
                            .relayout_image_blocks(
                                &first,
                                &input(&page, &titles, &sized),
                                &dirty,
                                window,
                            )
                            .expect("size patch");
                        assert_eq!(with_size.stats.laid_out, 1, "{width:?} {height:?}");
                        assert_eq!(image_geometry(&with_size), want, "{width:?} {height:?}");
                        let shown = flow
                            .relayout_image_blocks(
                                &with_size,
                                &input(&page, &titles, &ready),
                                &dirty,
                                window,
                            )
                            .expect("pixel patch");
                        assert_eq!(image_geometry(&shown), want, "{width:?} {height:?}");
                        assert!(shown.block("img").unwrap().body.prims.iter().any(|prim| {
                            matches!(prim, Prim::Image { image, .. } if image.id == ready_img.id)
                        }));
                    }
                })
                .unwrap();
        });
    }

    #[test]
    fn relayout_image_blocks_refuses_callout_resize_and_projected_surface_ref_images() {
        use blocksuite_playground_doc::read::{NoteDisplayMode, RichText};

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
                    let titles = BTreeMap::new();
                    let ready_img = Arc::new(RenderImage::new(vec![image::Frame::new(
                        image::RgbaImage::new(200, 100),
                    )]));
                    let initial_slots =
                        HashMap::from([("blob".to_string(), ImageSlot::Loading(Some((200, 100))))]);
                    let same_height_ready = HashMap::from([(
                        "blob".to_string(),
                        ImageSlot::Ready(Arc::clone(&ready_img)),
                    )]);
                    let taller_slots =
                        HashMap::from([("blob".to_string(), ImageSlot::Loading(Some((200, 240))))]);

                    // 1. An image inside a callout can patch same-height slots in place, but a
                    // height change must fall back so the callout box resizes around it.
                    let mut callout_page = large_page();
                    let callout_img = node(
                        "callout-img",
                        "affine:image",
                        BlockContent::Image {
                            source_id: "blob".into(),
                            width: Some(200.0),
                            height: None,
                            caption: String::new(),
                            text_align: None,
                        },
                        vec![],
                    );
                    callout_page.root.as_mut().unwrap().children[0].children[5] = node(
                        "callout",
                        "affine:callout",
                        BlockContent::Callout {
                            icon: "Info".into(),
                            text: RichText::default(),
                            background_color: None,
                        },
                        vec![callout_img],
                    );
                    let dirty_callout = BTreeSet::from(["callout-img".to_string()]);
                    let mut callout_flow = BlockFlow::new();
                    let prev_callout =
                        callout_flow.layout(&input(&callout_page, &titles, &initial_slots), window);
                    assert!(prev_callout.lookup.has_callout());

                    let same_h = callout_flow
                        .relayout_image_blocks(
                            &prev_callout,
                            &input(&callout_page, &titles, &same_height_ready),
                            &dirty_callout,
                            window,
                        )
                        .expect("same-height image inside callout patches in place");
                    assert!(same_h.lookup.has_callout());
                    assert_eq!(same_h.height, prev_callout.height);

                    let taller_input = input(&callout_page, &titles, &taller_slots);
                    let refused = callout_flow.relayout_image_blocks(
                        &same_h,
                        &taller_input,
                        &dirty_callout,
                        window,
                    );
                    assert_eq!(refused.err(), Some(1));
                    let recovered = callout_flow.layout_with_title_slot(
                        &taller_input,
                        window,
                        Some(&dirty_callout),
                        None,
                        false,
                        None,
                    );
                    let cold = BlockFlow::new().layout(&taller_input, window);
                    assert_eq!(recovered.stats.laid_out, 0);
                    assert!(recovered.lookup.has_callout());
                    assert_eq!(
                        recovered.block("callout").unwrap().body.height,
                        cold.block("callout").unwrap().body.height
                    );
                    assert_eq!(recovered.height, cold.height);

                    // 2. An image projected into a local surface-ref must refuse the fast patch so
                    // the surface-ref preview updates on the page pass.
                    let sr_page = PageSnapshot {
                        doc_id: "sr-img-relayout".into(),
                        surface_ref_registration: Default::default(),
                        root: Some(node(
                            "root",
                            "affine:page",
                            BlockContent::Page {
                                title: RichText::default(),
                            },
                            vec![
                                node(
                                    "note-main",
                                    "affine:note",
                                    BlockContent::Note {
                                        display_mode: NoteDisplayMode::Both,
                                        xywh: "[0,0,400,300]".into(),
                                        background: serde_json::Value::Null,
                                        hidden: false,
                                    },
                                    vec![node(
                                        "sr",
                                        "affine:surface-ref",
                                        BlockContent::SurfaceRef {
                                            reference: "frame-1".into(),
                                            ref_flavour: "affine:frame".into(),
                                            caption: String::new(),
                                        },
                                        vec![],
                                    )],
                                ),
                                node(
                                    "note-proj",
                                    "affine:note",
                                    BlockContent::Note {
                                        display_mode: NoteDisplayMode::Both,
                                        xywh: "[20,20,300,200]".into(),
                                        background: serde_json::Value::Null,
                                        hidden: false,
                                    },
                                    vec![node(
                                        "proj-img",
                                        "affine:image",
                                        BlockContent::Image {
                                            source_id: "blob".into(),
                                            width: Some(200.0),
                                            height: None,
                                            caption: String::new(),
                                            text_align: None,
                                        },
                                        vec![],
                                    )],
                                ),
                                node(
                                    "surface",
                                    "affine:surface",
                                    BlockContent::Surface {
                                        element_count: 0,
                                        elements: vec![],
                                    },
                                    vec![node(
                                        "frame-1",
                                        "affine:frame",
                                        BlockContent::Frame {
                                            title: RichText::default(),
                                            xywh: "[0,0,400,300]".into(),
                                        },
                                        vec![],
                                    )],
                                ),
                            ],
                        )),
                        detached: vec![],
                        lookup: Default::default(),
                    };
                    let mut sr_flow = BlockFlow::new();
                    let sr_prev = sr_flow.layout(&input(&sr_page, &titles, &initial_slots), window);
                    let dirty_proj = BTreeSet::from(["proj-img".to_string()]);
                    let sr_ready_input = input(&sr_page, &titles, &same_height_ready);
                    let sr_res =
                        sr_flow.relayout_image_blocks(&sr_prev, &sr_ready_input, &dirty_proj, window);
                    assert_eq!(sr_res.err(), Some(0));
                    let sr_recovered = sr_flow.layout_with_title_slot(
                        &sr_ready_input,
                        window,
                        Some(&dirty_proj),
                        None,
                        false,
                        None,
                    );
                    let sr_cold = BlockFlow::new().layout(&sr_ready_input, window);
                    let sr_has_ready = |layout: &FlowLayout| {
                        layout.block("sr").unwrap().body.prims.iter().any(|prim| {
                            matches!(
                                prim,
                                Prim::ScaledNote(note)
                                    if note.layout.block("proj-img").is_some_and(|img| {
                                        img.body.prims.iter().any(|p| {
                                            matches!(p, Prim::Image { image, .. } if image.id == ready_img.id)
                                        })
                                    })
                            )
                        })
                    };
                    assert!(!sr_has_ready(&sr_prev));
                    assert!(sr_has_ready(&sr_recovered));
                    assert!(sr_has_ready(&sr_cold));
                    assert_eq!(
                        sr_recovered.block("sr").unwrap().body.height,
                        sr_cold.block("sr").unwrap().body.height
                    );

                    // 3. A huge image height (`2^40`) loses exact f32 integer coordinates and
                    // must refuse the fast patch instead of collapsing following y offsets to 0.
                    let huge_h = (1u64 << 40) as f64;
                    let huge_page = PageSnapshot {
                        doc_id: "huge-img-relayout".into(),
                        surface_ref_registration: Default::default(),
                        root: Some(node(
                            "root",
                            "affine:page",
                            BlockContent::Page {
                                title: RichText::default(),
                            },
                            vec![node(
                                "note",
                                "affine:note",
                                BlockContent::Note {
                                    display_mode: NoteDisplayMode::Both,
                                    xywh: String::new(),
                                    background: serde_json::Value::Null,
                                    hidden: false,
                                },
                                vec![
                                    node(
                                        "huge-img",
                                        "affine:image",
                                        BlockContent::Image {
                                            source_id: "blob".into(),
                                            width: Some(200.0),
                                            height: Some(huge_h),
                                            caption: String::new(),
                                            text_align: None,
                                        },
                                        vec![],
                                    ),
                                    node(
                                        "after",
                                        "affine:paragraph",
                                        BlockContent::Paragraph {
                                            kind: blocksuite_playground_doc::schema::ParagraphType::Text,
                                            text: RichText {
                                                plain: "tail".into(),
                                                delta: Vec::new(),
                                            },
                                            collapsed: false,
                                            text_align: None,
                                        },
                                        vec![],
                                    ),
                                ],
                            )],
                        )),
                        detached: vec![],
                        lookup: Default::default(),
                    };
                    let mut huge_flow = BlockFlow::new();
                    let loading_slots = HashMap::new();
                    let unavailable_slots =
                        HashMap::from([("blob".to_string(), ImageSlot::Unavailable)]);
                    let huge_prev =
                        huge_flow.layout(&input(&huge_page, &titles, &loading_slots), window);
                    let huge_dirty = BTreeSet::from(["huge-img".to_string()]);
                    let huge_edited = input(&huge_page, &titles, &unavailable_slots);
                    let huge_refused = huge_flow.relayout_image_blocks(
                        &huge_prev,
                        &huge_edited,
                        &huge_dirty,
                        window,
                    );
                    assert_eq!(huge_refused.err(), Some(1));
                    let huge_recovered = huge_flow.layout_with_title_slot(
                        &huge_edited,
                        window,
                        Some(&huge_dirty),
                        None,
                        false,
                        None,
                    );
                    let huge_cold = BlockFlow::new().layout(&huge_edited, window);
                    assert_eq!(
                        huge_recovered.block("after").unwrap().y,
                        huge_cold.block("after").unwrap().y
                    );
                    assert!(huge_recovered.block("after").unwrap().y > 0.0);
                    assert_eq!(huge_recovered.height, huge_cold.height);
                })
                .unwrap();
        });
    }
}

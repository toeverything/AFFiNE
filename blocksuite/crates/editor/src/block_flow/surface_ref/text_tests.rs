use std::{collections::BTreeSet, rc::Rc, sync::Arc};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText},
    schema::ParagraphType,
};
use ui::{
    AppContext as _, Application, HeadlessPlatform, ScaledPixels, TransformationMatrix,
    WindowOptions,
};

use crate::{
    directory::{EditorDocMode, EditorDocSummary, InMemoryDocDirectory},
    theme::{PlaygroundTheme, register_bundled_fonts},
};

use super::{
    BlockFlow, FlowInput, FlowLayout, Prim,
    preview_tests::{flow_input, node, plain_text},
};

fn projection_ref(id: &str, reference: &str) -> BlockNode {
    node(
        id,
        "affine:surface-ref",
        BlockContent::SurfaceRef {
            reference: reference.into(),
            ref_flavour: if reference == "frame" {
                "affine:frame".into()
            } else {
                "group".into()
            },
            caption: String::new(),
        },
        vec![],
    )
}

fn projection_paragraph(id: &str, text: &str) -> BlockNode {
    node(
        id,
        "affine:paragraph",
        BlockContent::Paragraph {
            kind: ParagraphType::Text,
            text: plain_text(text),
            collapsed: false,
            text_align: None,
        },
        vec![],
    )
}

fn projection_page(id: &str, children: Vec<BlockNode>) -> PageSnapshot {
    PageSnapshot {
        doc_id: id.into(),
        root: Some(node(
            id,
            "affine:page",
            BlockContent::Page {
                title: RichText::default(),
            },
            children,
        )),
        detached: vec![],
        surface_ref_registration: Default::default(),
        lookup: Default::default(),
    }
}

fn projection_surface(rotate: f32) -> BlockNode {
    use blocksuite_playground_doc::read::SurfaceElement;
    use serde_json::json;

    let frame = node(
        "frame",
        "affine:frame",
        BlockContent::Frame {
            title: plain_text("Board frame"),
            xywh: "[0,0,240,120]".into(),
        },
        vec![],
    );
    let mut text = node(
        "canvas-text",
        "affine:edgeless-text",
        BlockContent::EdgelessText {
            xywh: "[45,45,220,38]".into(),
        },
        vec![projection_paragraph("text-child", "MMMMMMMMMMMMMMMMMMMM")],
    );
    text.props.extend([
        ("prop:rotate".into(), json!(rotate)),
        ("prop:scale".into(), json!(1.25)),
        ("prop:fontFamily".into(), json!("monospace")),
        ("prop:fontWeight".into(), json!("700")),
        ("prop:textAlign".into(), json!("right")),
        (
            "prop:color".into(),
            json!({"light":"#ee0033","dark":"#00ee33"}),
        ),
    ]);
    let group = SurfaceElement::from_properties(
        "group".into(),
        json!({"type":"group","index":"a1","children":{"canvas-text":true}}),
        plain_text("Board group"),
    );
    node(
        "surface",
        "affine:surface",
        BlockContent::Surface {
            element_count: 1,
            elements: vec![group],
        },
        vec![frame, text],
    )
}

fn projection_note() -> BlockNode {
    node(
        "reader-note",
        "affine:note",
        BlockContent::Note {
            xywh: "[0,500,500,800]".into(),
            background: serde_json::Value::Null,
            display_mode: NoteDisplayMode::Both,
            hidden: false,
        },
        vec![
            projection_ref("frame-card", "frame"),
            projection_ref("group-card", "group"),
            projection_paragraph("unrelated", "Before"),
        ],
    )
}

fn projected_text<'a>(layout: &'a FlowLayout, card: &str) -> &'a super::ScaledEdgelessTextPrim {
    layout
        .block(card)
        .unwrap()
        .body
        .prims
        .iter()
        .find_map(|prim| match prim {
            Prim::ScaledEdgelessText(text) => Some(text.as_ref()),
            _ => None,
        })
        .expect("Card has projected text")
}

#[test]
fn surface_ref_edgeless_text_reuses_layout_and_refreshes_only_affected_cards() {
    use serde_json::json;

    let app = Application::with_platform(HeadlessPlatform::new(800, 800, 1.0))
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        let handle = cx
            .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            .unwrap();
        handle
            .update(cx, |_, window, _| {
                for linked in [false, true] {
                    let mut source = projection_page("board", vec![projection_surface(0.0)]);
                    let mut reader = projection_page("reader", vec![projection_note()]);
                    let mut directory = InMemoryDocDirectory::with_docs([EditorDocSummary {
                        id: source.doc_id.as_str().into(),
                        title: "Board".into(),
                        mode: EditorDocMode::Edgeless,
                        updated_at_ms: 0,
                    }]);
                    reader.root.as_mut().unwrap().children[0].children.extend(
                        (1..4096).map(|i| projection_paragraph(&format!("unrelated-{i}"), "Body")),
                    );
                    let mut flow = BlockFlow::new();
                    let lay = |flow: &mut BlockFlow,
                               reader: &PageSnapshot,
                               source: &PageSnapshot,
                               directory: &mut InMemoryDocDirectory,
                               dirty: Option<&BTreeSet<String>>| {
                        directory.upsert_snapshot("board".into(), Arc::new(source.clone()));
                        flow.layout_changed(
                            &FlowInput {
                                doc_directory: linked.then_some(directory as &_),
                                ..flow_input(reader, PlaygroundTheme::Light)
                            },
                            window,
                            dirty,
                        )
                    };
                    if !linked {
                        reader
                            .root
                            .as_mut()
                            .unwrap()
                            .children
                            .push(projection_surface(0.0));
                    }
                    let before = lay(&mut flow, &reader, &source, &mut directory, None);
                    assert!(Rc::ptr_eq(
                        &projected_text(&before, "frame-card").layout,
                        &projected_text(&before, "group-card").layout,
                    ));

                    reader.root.as_mut().unwrap().children[0].children[2] =
                        projection_paragraph("unrelated", "After");
                    let unrelated = lay(
                        &mut flow,
                        &reader,
                        &source,
                        &mut directory,
                        Some(&BTreeSet::from(["unrelated".into()])),
                    );
                    assert_eq!(unrelated.stats.laid_out, 1);
                    for card in ["frame-card", "group-card"] {
                        assert!(Rc::ptr_eq(
                            &before.block(card).unwrap().body,
                            &unrelated.block(card).unwrap().body,
                        ));
                    }

                    let mut previous = unrelated;
                    for (dirty, rotate, label, color) in [
                        ("text-child", 0.0, "Updated label", "#ee0033"),
                        ("canvas-text", 20.0, "Updated label", "#ee0033"),
                        ("canvas-text", 20.0, "Updated label", "#0055ee"),
                    ] {
                        let (snapshot, surface_idx) = if linked {
                            (&mut source, 0)
                        } else {
                            (&mut reader, 1)
                        };
                        let text =
                            &mut snapshot.root.as_mut().unwrap().children[surface_idx].children[1];
                        text.props.insert("prop:rotate".into(), json!(rotate));
                        text.props
                            .insert("prop:color".into(), json!({"light":color,"dark":"#00ee33"}));
                        text.children[0] = projection_paragraph("text-child", label);

                        let after = lay(
                            &mut flow,
                            &reader,
                            &source,
                            &mut directory,
                            (!linked).then_some(&BTreeSet::from([dirty.into()])),
                        );
                        assert_eq!(after.stats.laid_out, 2);
                        for card in ["frame-card", "group-card"] {
                            assert!(!Rc::ptr_eq(
                                &previous.block(card).unwrap().body,
                                &after.block(card).unwrap().body,
                            ));
                            let projected = projected_text(&after, card);
                            assert_eq!(projected.geometry.rotate_deg, rotate);
                            assert_eq!(projected.geometry.scale, 1.25);
                            assert_eq!(
                                projected.layout.block("text-child").unwrap().body.plain,
                                label
                            );
                        }
                        previous = after;
                    }
                }
            })
            .unwrap();
    });
}

struct ProjectedTextView {
    snapshot: PageSnapshot,
    card: &'static str,
    theme: PlaygroundTheme,
    parent: TransformationMatrix,
}

impl ui::Render for ProjectedTextView {
    fn render(
        &mut self,
        window: &mut ui::Window,
        _: &mut ui::Context<Self>,
    ) -> impl ui::IntoElement {
        use ui::Styled as _;

        let layout = BlockFlow::new().layout(&flow_input(&self.snapshot, self.theme), window);
        let body = layout.block(self.card).unwrap().body.clone();
        let parent = self.parent;
        ui::canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let origin = bounds.origin + ui::point(ui::px(20.0), ui::px(20.0));
                window.with_paint_transformation(parent, |window| {
                    body.paint(origin, &super::BlockPaint::default(), window, cx);
                });
            },
        )
        .size_full()
    }
}

#[test]
fn surface_ref_edgeless_text_paints_theme_color_rotates_and_clips() {
    let platform = HeadlessPlatform::new(520, 330, 1.0);
    let app = Application::with_platform(platform.clone())
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    let handle = app.update(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| ProjectedTextView {
                snapshot: projection_page(
                    "reader",
                    vec![projection_note(), projection_surface(0.0)],
                ),
                card: "frame-card",
                theme: PlaygroundTheme::Light,
                parent: TransformationMatrix::unit(),
            })
        })
        .unwrap()
    });
    let headless = platform.windows().into_iter().next().unwrap();
    for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
        for card in ["frame-card", "group-card"] {
            let mut previous_height = 0;
            for angle in [0.0, 20.0] {
                app.update(|cx| {
                    handle.update(cx, |view, _, cx| {
                        view.theme = theme;
                        view.card = card;
                        view.snapshot.root.as_mut().unwrap().children[1] =
                            projection_surface(angle);
                        cx.notify();
                    })
                })
                .unwrap();
                headless.request_frame();
                let image = app
                    .update(|cx| {
                        handle.update(cx, |_, window, _| window.render_to_image().unwrap())
                    })
                    .unwrap();
                let ink: Vec<_> = image
                    .enumerate_pixels()
                    .filter_map(|(x, y, pixel)| {
                        let [r, g, b, _] = pixel.0;
                        let colored = match theme {
                            PlaygroundTheme::Light => r > 175 && g < 110 && b < 120,
                            PlaygroundTheme::Dark => g > 175 && r < 110 && b < 120,
                        };
                        colored.then_some((x, y))
                    })
                    .collect();
                assert!(ink.len() > 100, "{theme:?} {card} {angle}: {}", ink.len());
                let min_x = ink.iter().map(|&(x, _)| x).min().unwrap();
                let max_x = ink.iter().map(|&(x, _)| x).max().unwrap();
                let min_y = ink.iter().map(|&(_, y)| y).min().unwrap();
                let max_y = ink.iter().map(|&(_, y)| y).max().unwrap();
                let height = max_y - min_y;
                assert!(
                    (21..469).contains(&min_x) && (21..469).contains(&max_x) && min_y >= 21,
                    "{theme:?} {card} {angle}: {min_x}..={max_x}, {min_y}..={max_y}"
                );
                if angle != 0.0 {
                    assert!(height > previous_height + 15, "{theme:?} {card}: {height}");
                }
                if card == "frame-card" {
                    assert!(max_x > 461, "{theme:?} {angle}: {max_x}");
                    assert!(max_y < 244, "{theme:?} {angle}: {max_y}");
                }
                previous_height = height;
            }
        }
    }
}

fn rgb_ink(image: &image::RgbaImage, channel: usize) -> impl Iterator<Item = (u32, u32)> + '_ {
    image.enumerate_pixels().filter_map(move |(x, y, pixel)| {
        let rgb = &pixel.0[..3];
        (rgb[channel] > 175 && rgb[(channel + 1) % 3] < 110 && rgb[(channel + 2) % 3] < 120)
            .then_some((x, y))
    })
}

#[test]
fn surface_ref_edgeless_text_pixels_follow_frame_and_nested_group_order() {
    use blocksuite_playground_doc::read::SurfaceElement;
    use serde_json::json;

    let platform = HeadlessPlatform::new(520, 620, 1.0);
    let app = Application::with_platform(platform.clone())
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    let handle = app.update(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| ProjectedTextView {
                snapshot: projection_page(
                    "reader",
                    vec![projection_note(), projection_surface(0.0)],
                ),
                card: "frame-card",
                theme: PlaygroundTheme::Light,
                parent: TransformationMatrix::unit(),
            })
        })
        .unwrap()
    });
    let headless = platform.windows().into_iter().next().unwrap();
    for card in ["frame-card", "group-card"] {
        for (shape_index, red_visible) in [("a1", true), ("a3", false)] {
            let mut surface = projection_surface(0.0);
            surface.children[1]
                .props
                .insert("prop:index".into(), json!("a9"));
            let shape = SurfaceElement::from_properties(
                "blue".into(),
                json!({"type":"shape","shapeType":"rect","index":shape_index,"xywh":[0,0,480,200],
                       "filled":true,"fillColor":"#0000ff","strokeStyle":"none","shapeStyle":"General"}),
                RichText::default(),
            );
            let inner = SurfaceElement::from_properties(
                "inner".into(),
                json!({"type":"group","index":"a2","children":{"canvas-text":true}}),
                RichText::default(),
            );
            let outer = SurfaceElement::from_properties(
                "group".into(),
                json!({"type":"group","index":"a5","children":{"inner":true,"blue":true}}),
                plain_text("Board group"),
            );
            surface.content = BlockContent::Surface {
                element_count: 3,
                elements: vec![shape, inner, outer],
            };
            app.update(|cx| {
                handle.update(cx, |view, _, cx| {
                    view.card = card;
                    view.snapshot = projection_page("reader", vec![projection_note(), surface]);
                    cx.notify();
                })
            })
            .unwrap();
            headless.request_frame();
            let image = app
                .update(|cx| handle.update(cx, |_, window, _| window.render_to_image().unwrap()))
                .unwrap();
            let red = rgb_ink(&image, 0).count();
            let blue = rgb_ink(&image, 2).count();
            assert!(blue > 10_000, "{card} {shape_index}: {blue}");
            if red_visible {
                assert!(red > 100, "{card} {shape_index}: {red}");
            } else {
                assert_eq!(red, 0, "{card} {shape_index}");
            }
            println!("{card} shape {shape_index}: {red} red, {blue} blue pixels");
        }
    }
}

#[test]
fn surface_ref_edgeless_text_fitted_bounds_drive_frame_membership_and_group_camera() {
    use serde_json::json;

    let app = Application::with_platform(HeadlessPlatform::new(800, 800, 1.0))
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        let handle = cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            .unwrap();
        handle.update(cx, |_, window, _| {
            let long = "M".repeat(56);
            let wrapped = "MM ".repeat(40);
            for (case, xywh, bounded, changes) in [
                ("auto width", "[-225,45,220,38]", false, [(0.0_f32, "M", false), (0., long.as_str(), true), (0., "M", false)]),
                ("wrapped height", "[15,-90,125,38]", true, [(0., "M", false), (0., wrapped.as_str(), true), (0., "M", false)]),
                ("empty stored size", "[15,35,0,0]", false, [(0.0, "M", true), (0.0, long.as_str(), true), (0.0, "M", true)]),
                ("rotated height", "[-75,38,60,110]", true, [(0., "M", false), (90., "M", true), (0., "M", false)]),
            ] {
                for linked in [false, true] {
                    let mut reader = projection_page("reader", vec![projection_note()]);
                    let mut source = projection_page("board", vec![projection_surface(0.)]);
                    if !linked {
                        reader.root.as_mut().unwrap().children.push(projection_surface(0.));
                    }
                    let mut directory = InMemoryDocDirectory::with_docs([EditorDocSummary {
                        id: "board".into(), title: "Board".into(), mode: EditorDocMode::Edgeless,
                        updated_at_ms: 0,
                    }]);
                    let mut flow = BlockFlow::new();
                    let mut previous = None;
                    for (step, (angle, label, visible)) in changes.iter().copied().enumerate() {
                        let surface = if linked {
                            &mut source.root.as_mut().unwrap().children[0]
                        } else {
                            &mut reader.root.as_mut().unwrap().children[1]
                        };
                        let text = &mut surface.children[1];
                        text.content = BlockContent::EdgelessText { xywh: xywh.into() };
                        text.props.extend([
                            ("prop:scale".into(), json!(1.6)),
                            ("prop:rotate".into(), json!(angle)),
                            ("prop:hasMaxWidth".into(), json!(bounded)),
                        ]);
                        text.children[0] = projection_paragraph("text-child", label);
                        directory.upsert_snapshot("board".into(), Arc::new(source.clone()));
                        let dirty = BTreeSet::from([if case == "rotated height" {
                            "canvas-text".into()
                        } else {
                            "text-child".into()
                        }]);
                        let layout = flow.layout_changed(
                            &FlowInput { doc_directory: linked.then_some(&directory as &_), ..flow_input(&reader, PlaygroundTheme::Light) },
                            window,
                            (step > 0 && !linked).then_some(&dirty),
                        );
                        let frame = &layout.block("frame-card").unwrap().body;
                        assert_eq!(
                            frame.prims.iter().any(|p| matches!(p, Prim::ScaledEdgelessText(_))),
                            visible,
                            "{case} linked={linked} step={step}",
                        );
                        if let Some(old) = previous.replace(Rc::clone(frame)) {
                            assert!(!Rc::ptr_eq(&old, frame));
                            assert_eq!(layout.stats.laid_out, 2);
                        }
                        let group = projected_text(&layout, "group-card");
                        let rect = group.geometry.rect;
                        let (cx, cy) = rect.center();
                        let (wx, wy) = group.world_origin;
                        let (sin, cos) = angle.to_radians().sin_cos();
                        let (half_w, half_h) = (
                            (cos.abs() * rect.w + sin.abs() * rect.h) * 0.5,
                            (sin.abs() * rect.w + cos.abs() * rect.h) * 0.5,
                        );
                        let x0 = (cx - half_w - wx) * group.viewport_scale;
                        let x1 = (cx + half_w - wx) * group.viewport_scale;
                        let y0 = (cy - half_h - wy) * group.viewport_scale;
                        let y1 = (cy + half_h - wy) * group.viewport_scale;
                        assert!(x0 > 0. && x1 < group.clip.w && y0 > 0. && y1 < group.clip.h, "{case}: [{x0}, {y0}]–[{x1}, {y1}] vs {:?}", group.clip);
                        println!("{case} linked={linked} step={step}: {rect:?}, frame={visible}, group right={x1:.1}/{}", group.clip.w);
                    }
                }
            }
        }).unwrap();
    });
}

#[test]
fn surface_ref_edgeless_text_clips_at_dpr_two_under_parent_transform() {
    let platform = HeadlessPlatform::new(1400, 900, 2.0);
    let app = Application::with_platform(platform.clone())
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    let scale = 1.125;
    let tx = 12.0;
    let ty = 17.0;
    let parent = TransformationMatrix::unit()
        .translate(ui::point(ScaledPixels(tx), ScaledPixels(ty)))
        .scale(ui::size(scale, scale));
    let handle = app.update(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| ProjectedTextView {
                snapshot: projection_page(
                    "reader",
                    vec![projection_note(), projection_surface(20.0)],
                ),
                card: "frame-card",
                theme: PlaygroundTheme::Light,
                parent,
            })
        })
        .unwrap()
    });
    platform.windows()[0].request_frame();
    let image = app
        .update(|cx| handle.update(cx, |_, window, _| window.render_to_image().unwrap()))
        .unwrap();
    let right = (2.0_f32 * (scale * 469.0 + tx)).ceil() as u32;
    let ink: Vec<_> = rgb_ink(&image, 0).collect();
    assert!(ink.len() > 500);
    let max_x = ink.iter().map(|&(x, _)| x).max().unwrap();
    assert!((right - 12..right).contains(&max_x), "{max_x} vs {right}");
    assert!(ink.iter().all(|&(_, y)| {
        (2.0 * (scale * 21.0 + ty)..2.0 * (scale * 244.0 + ty)).contains(&(y as f32))
    }));
    println!("DPR 2: furthest red pixel {max_x}, clip edge {right}");
}

#[test]
fn surface_ref_edgeless_text_group_paints_the_last_auto_width_glyph() {
    use serde_json::json;
    use y_octo::{Any, TextDeltaOp, TextInsert};

    let mut surface = projection_surface(0.0);
    let text = &mut surface.children[1];
    text.content = BlockContent::EdgelessText {
        xywh: "[-225,45,220,38]".into(),
    };
    text.props.insert("prop:scale".into(), json!(1.6));
    let prefix = "M".repeat(56);
    let label = format!("{prefix}Z");
    text.children[0] = projection_paragraph("text-child", &label);
    if let BlockContent::Paragraph { text, .. } = &mut text.children[0].content {
        text.delta = vec![
            TextDeltaOp::Insert {
                insert: TextInsert::Text(prefix),
                format: None,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text("Z".into()),
                format: Some(
                    [("color".into(), Any::String("#00ee00".into()))]
                        .into_iter()
                        .collect(),
                ),
            },
        ];
    }
    let platform = HeadlessPlatform::new(520, 330, 1.0);
    let app = Application::with_platform(platform.clone())
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    let handle = app.update(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| ProjectedTextView {
                snapshot: projection_page("reader", vec![projection_note(), surface]),
                card: "group-card",
                theme: PlaygroundTheme::Light,
                parent: TransformationMatrix::unit(),
            })
        })
        .unwrap()
    });
    let headless = platform.windows().into_iter().next().unwrap();
    for (card, terminal_visible) in [("group-card", true), ("frame-card", false)] {
        app.update(|cx| {
            handle.update(cx, |view, _, cx| {
                view.card = card;
                cx.notify();
            })
        })
        .unwrap();
        headless.request_frame();
        let image = app
            .update(|cx| handle.update(cx, |_, window, _| window.render_to_image().unwrap()))
            .unwrap();
        let prefix = rgb_ink(&image, 0).count();
        let terminal: Vec<_> = rgb_ink(&image, 1).collect();
        assert!(prefix > 100, "{card}: {prefix}");
        if terminal_visible {
            assert!(terminal.len() > 5, "{card}: {terminal:?}");
            assert!(
                terminal.iter().all(|&(x, _)| (415..449).contains(&x)),
                "{terminal:?}"
            );
        } else {
            assert!(terminal.is_empty(), "{card}: {terminal:?}");
            assert!(rgb_ink(&image, 0).all(|(x, _)| (21..469).contains(&x)));
        }
        println!(
            "{card}: {prefix} red prefix and {} green terminal pixels",
            terminal.len()
        );
    }
}

#[test]
fn surface_ref_group_refreshes_connectors_to_edgeless_text_outside_the_group() {
    use blocksuite_playground_doc::read::SurfaceElement;
    use serde_json::json;

    let app = Application::with_platform(HeadlessPlatform::new(800, 800, 1.0))
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        let handle = cx
            .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            .unwrap();
        handle.update(cx, |_, window, _| {
            for text_is_source in [false, true] {
                let mut board = projection_surface(0.0);
                let text = &mut board.children[1];
                text.content = BlockContent::EdgelessText { xywh: "[-225,45,220,38]".into() };
                text.props.extend([
                    ("prop:scale".into(), json!(1.6)),
                    ("prop:hasMaxWidth".into(), json!(false)),
                ]);
                text.children[0] = projection_paragraph("text-child", "M");
                let anchor = SurfaceElement::from_properties(
                    "anchor".into(),
                    json!({"type":"shape","shapeType":"rect","index":"a1","xywh":[800,45,30,60]}),
                    RichText::default(),
                );
                let text_endpoint = json!({"id":"canvas-text","position":[1.0,0.5]});
                let anchor_endpoint = json!({"id":"anchor","position":[0.0,0.5]});
                let (source, target) = if text_is_source {
                    (text_endpoint, anchor_endpoint)
                } else {
                    (anchor_endpoint, text_endpoint)
                };
                let edge = SurfaceElement::from_properties(
                    "edge".into(),
                    json!({"type":"connector","index":"a2","mode":0,"source":source,"target":target}),
                    RichText::default(),
                );
                let group = SurfaceElement::from_properties(
                    "group".into(),
                    json!({"type":"group","index":"a3","children":{"anchor":true,"edge":true}}),
                    plain_text("Group"),
                );
                board.content = BlockContent::Surface {
                    element_count: 3,
                    elements: vec![anchor, edge, group],
                };
                let mut reader = projection_page("reader", vec![projection_note(), board]);
                let read_edge = |layout: &FlowLayout| {
                    let prims = &layout.block("group-card").unwrap().body.prims;
                    assert!(!prims.iter().any(|p| matches!(p, Prim::ScaledEdgelessText(_))));
                    prims.iter().find_map(|prim| {
                        let Prim::Surface { layout, items, .. } = prim else {
                            return None;
                        };
                        let index = items.clone().find(|&i| layout.item_id(i) == "edge")?;
                        Some(layout.item_polyline(index).to_vec())
                    }).unwrap()
                };
                let mut flow = BlockFlow::new();
                let before = flow.layout(&flow_input(&reader, PlaygroundTheme::Light), window);
                reader.root.as_mut().unwrap().children[1].children[1].children[0] =
                    projection_paragraph("text-child", &"M".repeat(56));
                let input = flow_input(&reader, PlaygroundTheme::Light);
                let dirty = flow.layout_changed(&input, window, Some(&BTreeSet::from(["text-child".into()])));
                let cold = BlockFlow::new().layout(&input, window);
                let old = read_edge(&before);
                let new = read_edge(&dirty);
                assert_eq!(new, read_edge(&cold));
                assert_ne!(old, new);
                let end = if text_is_source { 0 } else { new.len() - 1 };
                assert_eq!((old[end].0, new[end].0), (-5.0, 607.0));
                println!("External text as {}: {old:?} -> {new:?}", if text_is_source { "source" } else { "target" });
            }
        }).unwrap();
    });
}

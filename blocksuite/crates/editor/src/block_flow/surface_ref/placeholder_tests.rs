use std::{collections::BTreeMap, rc::Rc};

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, MindmapLayoutType, MindmapNodeDetail, MindmapStyle, NoteDisplayMode,
    PageSnapshot, RichText, SurfaceElement, SurfaceElementKind, SurfaceMindmap,
};
use ui::{AppContext as _, Application, Direction, HeadlessPlatform, WindowOptions};

use crate::{
    directory::{EditorDocMode, EditorDocSummary, InMemoryDocDirectory},
    theme::{PlaygroundTheme, hsla, register_bundled_fonts},
};

use super::{
    BlockFlow, FlowInput, FlowKind, FlowRect, FormFactor, ImageSlot, Prim, tests::test_shape,
};

const CASES: [(&str, &str, &str, &str, &str); 4] = [
    ("frame", "affine:frame", "Frame", "frame", "FrameIcon"),
    ("group", "group", "Group", "group", "GroupIcon"),
    ("mindmap", "mindmap", "Mind map", "mind map", "MindmapIcon"),
    (
        "shape",
        "shape",
        "Edgeless content",
        "edgeless content",
        "EdgelessIcon",
    ),
];

fn node(id: &str, flavour: &str, content: BlockContent, children: Vec<BlockNode>) -> BlockNode {
    BlockNode {
        id: id.into(),
        flavour: flavour.into(),
        version: Some(1),
        content,
        props: BTreeMap::new(),
        children,
    }
}

fn page() -> PageSnapshot {
    let refs = CASES
        .iter()
        .map(|(id, flavour, _, _, _)| {
            node(
                &format!("ref-{id}"),
                "affine:surface-ref",
                BlockContent::SurfaceRef {
                    reference: (*id).into(),
                    ref_flavour: (*flavour).into(),
                    caption: String::new(),
                },
                vec![],
            )
        })
        .collect();
    let shape = test_shape("shape", [50.0, 50.0, 60.0, 40.0]);
    let elements = vec![
        SurfaceElement {
            id: "group".into(),
            kind: SurfaceElementKind::Group {
                title: RichText::default(),
                children: vec![shape.id.clone()],
            },
            ..shape.clone()
        },
        SurfaceElement {
            id: "mindmap".into(),
            kind: SurfaceElementKind::Mindmap(SurfaceMindmap {
                layout_type: MindmapLayoutType::Right,
                style: MindmapStyle::One,
                nodes: BTreeMap::from([(
                    "mindmap-root".into(),
                    MindmapNodeDetail {
                        index: "a0".into(),
                        parent: None,
                        collapsed: false,
                    },
                )]),
            }),
            ..shape.clone()
        },
        test_shape("mindmap-root", [400.0, 100.0, 60.0, 40.0]),
        shape,
    ];

    PageSnapshot {
        doc_id: "surface-ref".into(),
        root: Some(node(
            "page",
            "affine:page",
            BlockContent::Page {
                title: RichText::default(),
            },
            vec![
                node(
                    "note",
                    "affine:note",
                    BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[0,0,450,100]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    refs,
                ),
                node(
                    "surface",
                    "affine:surface",
                    BlockContent::Surface {
                        element_count: elements.len(),
                        elements,
                    },
                    vec![node(
                        "frame",
                        "affine:frame",
                        BlockContent::Frame {
                            title: RichText::default(),
                            xywh: "[40,40,160,120]".into(),
                        },
                        vec![],
                    )],
                ),
            ],
        )),
        detached: vec![],
        surface_ref_registration: Default::default(),
        lookup: Default::default(),
    }
}

fn flow_input(snapshot: &PageSnapshot, theme: PlaygroundTheme) -> FlowInput<'_> {
    use std::{collections::HashMap, sync::LazyLock};

    static TITLES: BTreeMap<String, String> = BTreeMap::new();
    static IMAGES: LazyLock<HashMap<String, ImageSlot>> = LazyLock::new(HashMap::new);
    FlowInput {
        typography: None,
        snapshot,
        width: 450.0,
        theme,
        page_titles: &TITLES,
        images: &IMAGES,
        pdf_previews: None,
        doc_directory: None,
        equation_draft: None,
        env_rev: 0,
        direction: Direction::Ltr,
        locale: ui_i18n::Locale::En,
        form_factor: FormFactor::Desktop,
        default_code_line_numbers: None,
        utc_offset_minutes: 0,
        utc_offset_at: None,
    }
}

#[test]
fn deleting_and_restoring_surface_ref_targets_updates_page_cards_in_both_themes() {
    let app = Application::with_platform(HeadlessPlatform::new(800, 800, 1.0))
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        let handle = cx
            .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            .unwrap();
        handle
            .update(cx, |_, window, _| {
                let valid = page();
                let mut missing = valid.clone();
                let surface = &mut missing.root.as_mut().unwrap().children[1];
                surface.children.clear();
                surface.content = BlockContent::Surface {
                    element_count: 0,
                    elements: vec![],
                };

                for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
                    let mut flow = BlockFlow::new();
                    let before = flow.layout(&flow_input(&valid, theme), window);
                    let deleted = flow.layout(&flow_input(&missing, theme), window);
                    let restored = flow.layout(&flow_input(&valid, theme), window);
                    let tokens = theme.tokens();
                    for (id, _, kind, lower, icon_name) in CASES {
                        let block_id = format!("ref-{id}");
                        let preview = &before.block(&block_id).unwrap().body;
                        let body = &deleted.block(&block_id).unwrap().body;
                        let restored = &restored.block(&block_id).unwrap().body;

                        for body in [preview, restored] {
                            assert_eq!(body.kind, FlowKind::SurfaceRef);
                            assert_eq!(body.content_height(), 166.0);
                            assert!(body.prims.iter().any(|p| matches!(
                                p, Prim::Quad { rect, .. } if rect.h == 120.0
                            )));
                            assert!(body.prims.iter().any(|p| matches!(p, Prim::Surface { .. })));
                            assert!(body.prims.iter().any(|p| matches!(
                                p, Prim::Icon { rect, icon, .. }
                                    if rect.w == 16.0 && icon.key() == icon_name
                            )));
                        }

                        assert!(!Rc::ptr_eq(preview, body));
                        assert!(!Rc::ptr_eq(restored, body));
                        assert_eq!(body.kind, FlowKind::SurfaceRef);
                        assert_eq!(body.content_height(), 80.0);
                        assert_eq!((body.margin_top, body.margin_bottom), (10.0, 10.0));
                        let title = format!("This {kind} not available");
                        let description = format!("The {lower} is deleted or not in this doc.");
                        assert_eq!(body.plain, title);

                        let [
                            Prim::Quad {
                                rect,
                                fill,
                                border,
                                radius,
                                ..
                            },
                            Prim::Image { rect: banner, .. },
                            Prim::Icon {
                                rect: icon_rect,
                                icon,
                                color,
                            },
                            Prim::Text {
                                x: title_x,
                                y: title_y,
                                layout: title_layout,
                                ..
                            },
                            Prim::Text {
                                x: description_x,
                                y: description_y,
                                layout: description_layout,
                                ..
                            },
                        ] = body.prims.as_slice()
                        else {
                            panic!("unexpected missing-reference primitives for {id}");
                        };
                        assert_eq!(*rect, FlowRect::new(0.0, 0.0, 450.0, 80.0));
                        assert_eq!(*radius, 8.0);
                        assert_eq!(
                            *fill,
                            tokens
                                .color("--affine-v2-layer-background-secondary")
                                .map(hsla)
                        );
                        assert_eq!(
                            *border,
                            tokens
                                .color("--affine-v2-edgeless-frame-border-default")
                                .map(hsla)
                        );
                        assert_eq!(*banner, FlowRect::new(233.0, 18.0, 204.0, 61.0));
                        assert_eq!(*icon_rect, FlowRect::new(13.0, 17.0, 14.0, 14.0));
                        assert_eq!(icon.key(), "DeleteIcon");
                        assert_eq!(
                            Some(*color),
                            tokens.color("--affine-v2-text-primary").map(hsla)
                        );

                        for (x, y, layout, content, expected) in [
                            (
                                *title_x,
                                *title_y,
                                title_layout,
                                title.as_str(),
                                (35.0, 13.0, 22.0),
                            ),
                            (
                                *description_x,
                                *description_y,
                                description_layout,
                                description.as_str(),
                                (13.0, 47.0, 20.0),
                            ),
                        ] {
                            assert_eq!((x, y, layout.line_height), expected);
                            assert_eq!(layout.line_count, 1);
                            let text: String = layout
                                .pieces
                                .iter()
                                .map(|piece| piece.shaped.text.as_ref())
                                .collect();
                            assert_eq!(text, content);
                        }
                    }
                }
            })
            .unwrap();
    });
}

#[test]
fn positioned_graphic_block_uses_the_preview_fallback_until_deleted() {
    let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        let handle = cx
            .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            .unwrap();
        handle
            .update(cx, |_, window, _| {
                let mut source = page();
                let root = source.root.as_mut().unwrap();
                root.children[0].children = vec![node(
                    "reference",
                    "affine:surface-ref",
                    BlockContent::SurfaceRef {
                        reference: "graphic-text".into(),
                        ref_flavour: "affine:edgeless-text".into(),
                        caption: String::new(),
                    },
                    vec![],
                )];
                let mut linked = source.clone();
                linked.doc_id = "linked".into();
                linked.root.as_mut().unwrap().children[1].children.push(node(
                    "graphic-text",
                    "affine:edgeless-text",
                    BlockContent::EdgelessText {
                        xywh: "[40,40,160,120]".into(),
                    },
                    vec![],
                ));
                let mut directory = InMemoryDocDirectory::with_docs([EditorDocSummary {
                    id: "linked".into(),
                    title: String::new(),
                    mode: EditorDocMode::Edgeless,
                    updated_at_ms: 0,
                }]);
                directory.upsert_snapshot("linked".into(), std::sync::Arc::new(linked.clone()));
                let layout = |flow: &mut BlockFlow, directory: &InMemoryDocDirectory| {
                    flow.layout(
                        &FlowInput {
                            doc_directory: Some(directory),
                            ..flow_input(&source, PlaygroundTheme::Light)
                        },
                        window,
                    )
                };

                let mut flow = BlockFlow::new();
                let before = layout(&mut flow, &directory);
                let preview = &before.block("reference").unwrap().body;
                assert_eq!(preview.content_height(), 166.0);
                assert!(preview.prims.iter().any(|p| matches!(
                    p, Prim::Icon { rect, icon, .. } if rect.w == 24.0 && icon.key() == "EdgelessIcon"
                )));

                linked.root.as_mut().unwrap().children[1].children.pop();
                directory.upsert_snapshot("linked".into(), std::sync::Arc::new(linked));
                let after = layout(&mut flow, &directory);
                let placeholder = &after.block("reference").unwrap().body;
                assert_eq!(placeholder.content_height(), 80.0);
                assert_eq!(placeholder.plain, "This Edgeless content not available");
            })
            .unwrap();
    });
}

#[test]
fn empty_frame_places_the_missing_banner_at_inline_end_and_hidden_surface_stays_valid() {
    let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        let handle = cx
            .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            .unwrap();
        handle
            .update(cx, |_, window, _| {
                let mut snapshot = page();
                let surface = &mut snapshot.root.as_mut().unwrap().children[1];
                let BlockContent::Frame { xywh, .. } = &mut surface.children[0].content else {
                    panic!("expected the frame fixture");
                };
                xywh.clear();
                let BlockContent::Surface { elements, .. } = &mut surface.content else {
                    panic!("expected the surface fixture");
                };
                elements.iter_mut().find(|element| element.id == "shape").unwrap().hidden = true;

                for (direction, banner_x, icon_x) in [
                    (Direction::Ltr, 233.0, 13.0),
                    (Direction::Rtl, 13.0, 423.0),
                ] {
                    let layout = BlockFlow::new().layout(
                        &FlowInput { direction, ..flow_input(&snapshot, PlaygroundTheme::Light) },
                        window,
                    );
                    let frame = &layout.block("ref-frame").unwrap().body;
                    assert_eq!(frame.content_height(), 80.0);
                    assert_eq!(frame.plain, "This Frame not available");
                    assert!(frame.prims.iter().any(|p| matches!(
                        p, Prim::Image { rect, .. } if *rect == FlowRect::new(banner_x, 18.0, 204.0, 61.0)
                    )));
                    assert!(frame.prims.iter().any(|p| matches!(
                        p, Prim::Icon { rect, icon, .. } if rect.x == icon_x && icon.key() == "DeleteIcon"
                    )));

                    let hidden = &layout.block("ref-shape").unwrap().body;
                    assert_eq!(hidden.content_height(), 166.0);
                    assert!(hidden.prims.iter().any(|p| matches!(
                        p, Prim::Icon { rect, icon, .. } if rect.w == 24.0 && icon.key() == "EdgelessIcon"
                    )));
                }
            })
            .unwrap();
    });
}

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
    sync::{Arc, LazyLock},
};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText},
    schema::ParagraphType,
};
use ui::{AppContext as _, Application, Direction, HeadlessPlatform, WindowOptions};

use crate::{
    directory::{EditorDocMode, EditorDocSummary, InMemoryDocDirectory},
    theme::{PlaygroundTheme, register_bundled_fonts},
};

use super::{
    BlockFlow, EquationDraft, FlowInput, FlowLayout, FormFactor, ImageSlot, Prim,
    collect_image_affected_blocks,
};

pub(super) fn node(
    id: &str,
    flavour: &str,
    content: BlockContent,
    children: Vec<BlockNode>,
) -> BlockNode {
    BlockNode {
        id: id.into(),
        flavour: flavour.into(),
        version: Some(1),
        content,
        props: BTreeMap::new(),
        children,
    }
}

pub(super) fn plain_text(s: &str) -> RichText {
    RichText {
        plain: s.into(),
        delta: vec![y_octo::TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text(s.into()),
            format: None,
        }],
    }
}

pub(super) fn flow_input(snapshot: &PageSnapshot, theme: PlaygroundTheme) -> FlowInput<'_> {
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
fn surface_ref_cross_doc_isolation_dual_note_invalidation_flat_props_images_and_layout_sharing() {
    let app = Application::with_platform(HeadlessPlatform::new(800, 800, 1.0))
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        let handle = cx
            .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            .unwrap();
        handle
            .update(cx, |_, window, _| {
                // Cross-doc same block IDs do not exclude remote Note or leak equation draft.
                let remote = PageSnapshot {
                    doc_id: "doc-b".into(),
                    root: Some(node(
                        "page-b",
                        "affine:page",
                        BlockContent::Page {
                            title: RichText::default(),
                        },
                        vec![
                            node(
                                "shared-note",
                                "affine:note",
                                BlockContent::Note {
                                    display_mode: NoteDisplayMode::EdgelessOnly,
                                    xywh: "[20,20,300,200]".into(),
                                    background: serde_json::Value::Null,
                                    hidden: false,
                                },
                                vec![
                                    node(
                                        "sr-same-id",
                                        "affine:paragraph",
                                        BlockContent::Paragraph {
                                            kind: ParagraphType::Text,
                                            text: plain_text("Remote Note Body"),
                                            collapsed: false,
                                            text_align: None,
                                        },
                                        vec![],
                                    ),
                                    node(
                                        "eq-same-id",
                                        "affine:latex",
                                        BlockContent::Latex {
                                            latex: "a+b".into(),
                                        },
                                        vec![],
                                    ),
                                ],
                            ),
                            node(
                                "surface-b",
                                "affine:surface",
                                BlockContent::Surface {
                                    element_count: 0,
                                    elements: vec![],
                                },
                                vec![node(
                                    "frame-b",
                                    "affine:frame",
                                    BlockContent::Frame {
                                        title: plain_text("Remote Frame"),
                                        xywh: "[0,0,600,300]".into(),
                                    },
                                    vec![],
                                )],
                            ),
                        ],
                    )),
                    detached: vec![],
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let mut dir = InMemoryDocDirectory::with_docs([EditorDocSummary {
                    id: "doc-b".into(),
                    title: "Doc B".into(),
                    mode: EditorDocMode::Edgeless,
                    updated_at_ms: 0,
                }]);
                dir.upsert_snapshot("doc-b".into(), Arc::new(remote));
                let local_cross = PageSnapshot {
                    doc_id: "doc-a".into(),
                    root: Some(node(
                        "page-a",
                        "affine:page",
                        BlockContent::Page {
                            title: RichText::default(),
                        },
                        vec![node(
                            "note-a",
                            "affine:note",
                            BlockContent::Note {
                                display_mode: NoteDisplayMode::Both,
                                xywh: "[0,0,450,200]".into(),
                                background: serde_json::Value::Null,
                                hidden: false,
                            },
                            vec![
                                node(
                                    "sr-same-id",
                                    "affine:surface-ref",
                                    BlockContent::SurfaceRef {
                                        reference: "frame-b".into(),
                                        ref_flavour: "affine:frame".into(),
                                        caption: String::new(),
                                    },
                                    vec![],
                                ),
                                node(
                                    "sr-dup",
                                    "affine:surface-ref",
                                    BlockContent::SurfaceRef {
                                        reference: "frame-b".into(),
                                        ref_flavour: "affine:frame".into(),
                                        caption: String::new(),
                                    },
                                    vec![],
                                ),
                            ],
                        )],
                    )),
                    detached: vec![],
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let draft = EquationDraft::Block {
                    block_id: "eq-same-id".into(),
                    latex: "LEAKED_DRAFT".into(),
                };
                let mut flow = BlockFlow::new();
                let laid = flow.layout(
                    &FlowInput {
                        doc_directory: Some(&dir),
                        equation_draft: Some(&draft),
                        ..flow_input(&local_cross, PlaygroundTheme::Light)
                    },
                    window,
                );
                let note_1 = laid
                    .block("sr-same-id")
                    .unwrap()
                    .body
                    .prims
                    .iter()
                    .find_map(|p| match p {
                        Prim::ScaledNote(n) => Some(n),
                        _ => None,
                    })
                    .expect("cross-doc Note must not be excluded by same block id");
                let note_2 = laid
                    .block("sr-dup")
                    .unwrap()
                    .body
                    .prims
                    .iter()
                    .find_map(|p| match p {
                        Prim::ScaledNote(n) => Some(n),
                        _ => None,
                    })
                    .expect("second card must also render remote Note");
                assert!(Rc::ptr_eq(&note_1.layout, &note_2.layout));
                let eq_blk = note_1
                    .layout
                    .blocks
                    .iter()
                    .find(|b| b.block_id == "eq-same-id")
                    .unwrap();
                assert_eq!(eq_blk.body.plain, "a+b");

                // Dual Both Notes, flat prop:edgeless.scale, and image readiness invalidation.
                let mut note_b = node(
                    "note-b",
                    "affine:note",
                    BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[20,20,320,220]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    vec![
                        node(
                            "p-in-b",
                            "affine:paragraph",
                            BlockContent::Paragraph {
                                kind: ParagraphType::Text,
                                text: plain_text("Before edit"),
                                collapsed: false,
                                text_align: None,
                            },
                            vec![],
                        ),
                        node(
                            "img-in-b",
                            "affine:image",
                            BlockContent::Image {
                                source_id: "blob-1".into(),
                                width: Some(100.0),
                                height: Some(80.0),
                                caption: String::new(),
                                text_align: None,
                            },
                            vec![],
                        ),
                    ],
                );
                note_b.props.insert(
                    "prop:edgeless.scale".into(),
                    serde_json::Value::from(1.0_f64),
                );
                let mut dual = PageSnapshot {
                    doc_id: "dual-note".into(),
                    root: Some(node(
                        "page-dual",
                        "affine:page",
                        BlockContent::Page {
                            title: RichText::default(),
                        },
                        vec![
                            node(
                                "note-a",
                                "affine:note",
                                BlockContent::Note {
                                    display_mode: NoteDisplayMode::Both,
                                    xywh: "[800,0,450,200]".into(),
                                    background: serde_json::Value::Null,
                                    hidden: false,
                                },
                                vec![
                                    node(
                                        "p-unrelated",
                                        "affine:paragraph",
                                        BlockContent::Paragraph {
                                            kind: ParagraphType::Text,
                                            text: plain_text("Untouched"),
                                            collapsed: false,
                                            text_align: None,
                                        },
                                        vec![],
                                    ),
                                    node(
                                        "sr-dual",
                                        "affine:surface-ref",
                                        BlockContent::SurfaceRef {
                                            reference: "frame-dual".into(),
                                            ref_flavour: "affine:frame".into(),
                                            caption: String::new(),
                                        },
                                        vec![],
                                    ),
                                ],
                            ),
                            note_b,
                            node(
                                "surface-dual",
                                "affine:surface",
                                BlockContent::Surface {
                                    element_count: 0,
                                    elements: vec![],
                                },
                                vec![node(
                                    "frame-dual",
                                    "affine:frame",
                                    BlockContent::Frame {
                                        title: plain_text("Dual Frame"),
                                        xywh: "[0,0,600,300]".into(),
                                    },
                                    vec![],
                                )],
                            ),
                        ],
                    )),
                    detached: vec![],
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let mut dual_flow = BlockFlow::new();
                let mut layout_1 =
                    dual_flow.layout(&flow_input(&dual, PlaygroundTheme::Light), window);
                dual.root.as_mut().unwrap().children[1].children[0].content =
                    BlockContent::Paragraph {
                        kind: ParagraphType::Text,
                        text: plain_text("After edit"),
                        collapsed: false,
                        text_align: None,
                    };
                let dirty_p = BTreeSet::from(["p-in-b".to_string()]);
                assert!(
                    dual_flow
                        .relayout_in_place(
                            &mut layout_1,
                            &flow_input(&dual, PlaygroundTheme::Light),
                            window,
                            &dirty_p,
                            true,
                            None,
                        )
                        .is_err()
                );
                let layout_2 = dual_flow.layout_changed(
                    &flow_input(&dual, PlaygroundTheme::Light),
                    window,
                    Some(&dirty_p),
                );
                assert_eq!(layout_2.stats.laid_out, 2);
                let updated_note = layout_2
                    .block("sr-dual")
                    .unwrap()
                    .body
                    .prims
                    .iter()
                    .find_map(|p| match p {
                        Prim::ScaledNote(n) => Some(n),
                        _ => None,
                    })
                    .unwrap();
                assert!(
                    updated_note
                        .layout
                        .blocks
                        .iter()
                        .any(|b| b.block_id == "p-in-b" && b.body.plain == "After edit")
                );

                // Flat prop:edgeless.scale mutation invalidates sr-dual.
                let sr_before_scale = layout_2.block("sr-dual").unwrap().body.clone();
                dual.root.as_mut().unwrap().children[1].props.insert(
                    "prop:edgeless.scale".into(),
                    serde_json::Value::from(1.5_f64),
                );
                let layout_3 = dual_flow.layout(&flow_input(&dual, PlaygroundTheme::Light), window);
                assert!(!Rc::ptr_eq(
                    &sr_before_scale,
                    &layout_3.block("sr-dual").unwrap().body
                ));

                // Image readiness inside Note marks sr-dual affected and invalidates cache.
                let dirty_blobs = BTreeSet::from(["blob-1".to_string()]);
                let (affected, can_fast) = collect_image_affected_blocks(&dual, None, &dirty_blobs);
                assert!(affected.contains("sr-dual"));
                assert!(!can_fast);
                let sr_before_img = layout_3.block("sr-dual").unwrap().body.clone();
                let mut ready_images = HashMap::new();
                ready_images.insert("blob-1".to_string(), ImageSlot::Unavailable);
                let layout_4 = dual_flow.layout(
                    &FlowInput {
                        images: &ready_images,
                        ..flow_input(&dual, PlaygroundTheme::Light)
                    },
                    window,
                );
                assert!(!Rc::ptr_eq(
                    &sr_before_img,
                    &layout_4.block("sr-dual").unwrap().body
                ));

                // Directory title/mode update on a third doc referenced inside a projected Note
                // invalidates the hot SurfaceRef card without bumping env_rev and matches cold.
                let mut fmt = BTreeMap::new();
                fmt.insert(
                    "reference".to_string(),
                    y_octo::Any::Object(Box::new(
                        [
                            ("type".into(), y_octo::Any::String("LinkedPage".into())),
                            ("pageId".into(), y_octo::Any::String("doc-c".into())),
                        ]
                        .into_iter()
                        .collect(),
                    )),
                );
                let link_text = RichText {
                    plain: " ".into(),
                    delta: vec![y_octo::TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text(" ".into()),
                        format: Some(fmt),
                    }],
                };
                let link_doc = PageSnapshot {
                    doc_id: "host-link".into(),
                    root: Some(node(
                        "page-link",
                        "affine:page",
                        BlockContent::Page {
                            title: RichText::default(),
                        },
                        vec![
                            node(
                                "note-host",
                                "affine:note",
                                BlockContent::Note {
                                    display_mode: NoteDisplayMode::Both,
                                    xywh: "[800,0,450,200]".into(),
                                    background: serde_json::Value::Null,
                                    hidden: false,
                                },
                                vec![node(
                                    "sr-link",
                                    "affine:surface-ref",
                                    BlockContent::SurfaceRef {
                                        reference: "frame-link".into(),
                                        ref_flavour: "affine:frame".into(),
                                        caption: String::new(),
                                    },
                                    vec![],
                                )],
                            ),
                            node(
                                "note-edgeless-link",
                                "affine:note",
                                BlockContent::Note {
                                    display_mode: NoteDisplayMode::EdgelessOnly,
                                    xywh: "[20,20,320,200]".into(),
                                    background: serde_json::Value::Null,
                                    hidden: false,
                                },
                                vec![node(
                                    "p-link",
                                    "affine:paragraph",
                                    BlockContent::Paragraph {
                                        kind: ParagraphType::Text,
                                        text: link_text,
                                        collapsed: false,
                                        text_align: None,
                                    },
                                    vec![],
                                )],
                            ),
                            node(
                                "surface-link",
                                "affine:surface",
                                BlockContent::Surface {
                                    element_count: 0,
                                    elements: vec![],
                                },
                                vec![node(
                                    "frame-link",
                                    "affine:frame",
                                    BlockContent::Frame {
                                        title: plain_text("Link Frame"),
                                        xywh: "[0,0,600,300]".into(),
                                    },
                                    vec![],
                                )],
                            ),
                        ],
                    )),
                    detached: vec![],
                    surface_ref_registration: Default::default(),
                    lookup: Default::default(),
                };
                let mut link_dir = InMemoryDocDirectory::with_docs([EditorDocSummary {
                    id: "doc-c".into(),
                    title: "Before".into(),
                    mode: EditorDocMode::Page,
                    updated_at_ms: 1,
                }]);
                let mut hot_flow = BlockFlow::new();
                let hot_before = hot_flow.layout(
                    &FlowInput {
                        doc_directory: Some(&link_dir),
                        ..flow_input(&link_doc, PlaygroundTheme::Light)
                    },
                    window,
                );
                let sr_before_dir = hot_before.block("sr-link").unwrap().body.clone();
                link_dir.upsert(EditorDocSummary {
                    id: "doc-c".into(),
                    title: "After".into(),
                    mode: EditorDocMode::Edgeless,
                    updated_at_ms: 2,
                });
                let hot_after = hot_flow.layout(
                    &FlowInput {
                        doc_directory: Some(&link_dir),
                        ..flow_input(&link_doc, PlaygroundTheme::Light)
                    },
                    window,
                );
                assert!(!Rc::ptr_eq(
                    &sr_before_dir,
                    &hot_after.block("sr-link").unwrap().body
                ));
                let mut cold_flow = BlockFlow::new();
                let cold_after = cold_flow.layout(
                    &FlowInput {
                        doc_directory: Some(&link_dir),
                        ..flow_input(&link_doc, PlaygroundTheme::Light)
                    },
                    window,
                );
                let note_link_height = |layout: &FlowLayout| {
                    layout
                        .block("sr-link")
                        .unwrap()
                        .body
                        .prims
                        .iter()
                        .find_map(|p| match p {
                            Prim::ScaledNote(n) => Some(n.layout.height),
                            _ => None,
                        })
                        .unwrap()
                };
                assert_eq!(note_link_height(&hot_after), note_link_height(&cold_after));
            })
            .unwrap();
    });
}

#[test]
fn surface_ref_pdf_uses_only_its_owner_preview_and_updates_on_page_change() {
    use super::{PdfPreviewPage, rgba_pixels_to_render_image};

    let pdf = |source: &str| {
        node(
            "pdf",
            "affine:attachment",
            BlockContent::Attachment {
                name: "plan.pdf".into(),
                size: 10,
                mime_type: "application/pdf".into(),
                source_id: source.into(),
                caption: String::new(),
                embed: true,
            },
            vec![],
        )
    };
    let note = |id, xywh: &str, display_mode, children| {
        node(
            id,
            "affine:note",
            BlockContent::Note {
                display_mode,
                xywh: xywh.into(),
                background: serde_json::Value::Null,
                hidden: false,
            },
            children,
        )
    };
    let canvas = |frame_id| {
        node(
            "surface",
            "affine:surface",
            BlockContent::Surface {
                element_count: 0,
                elements: vec![],
            },
            vec![node(
                frame_id,
                "affine:frame",
                BlockContent::Frame {
                    title: RichText::default(),
                    xywh: "[0,0,600,300]".into(),
                },
                vec![],
            )],
        )
    };
    let surface_ref = |id, frame_id: &str| {
        node(
            id,
            "affine:surface-ref",
            BlockContent::SurfaceRef {
                reference: frame_id.into(),
                ref_flavour: "affine:frame".into(),
                caption: String::new(),
            },
            vec![],
        )
    };
    let page = |id: &str, children| PageSnapshot {
        doc_id: id.into(),
        root: Some(node(
            "root",
            "affine:page",
            BlockContent::Page {
                title: RichText::default(),
            },
            children,
        )),
        detached: vec![],
        surface_ref_registration: Default::default(),
        lookup: Default::default(),
    };
    let host = page(
        "host",
        vec![
            note(
                "flow-note",
                "[0,400,600,300]",
                NoteDisplayMode::Both,
                vec![
                    surface_ref("local-ref", "local-frame"),
                    surface_ref("remote-ref", "remote-frame"),
                ],
            ),
            note(
                "local-note",
                "[20,20,500,250]",
                NoteDisplayMode::EdgelessOnly,
                vec![pdf("local-pdf")],
            ),
            canvas("local-frame"),
        ],
    );
    let remote = page(
        "remote",
        vec![
            note(
                "remote-note",
                "[20,20,500,250]",
                NoteDisplayMode::EdgelessOnly,
                vec![pdf("remote-pdf")],
            ),
            canvas("remote-frame"),
        ],
    );
    let mut directory = InMemoryDocDirectory::with_docs([EditorDocSummary {
        id: "remote".into(),
        title: "Remote".into(),
        mode: EditorDocMode::Edgeless,
        updated_at_ms: 0,
    }]);
    directory.upsert_snapshot("remote".into(), Arc::new(remote));
    let nested_pdf = |layout: &FlowLayout, id: &str| {
        layout
            .block(id)
            .unwrap()
            .body
            .prims
            .iter()
            .find_map(|p| match p {
                Prim::ScaledNote(note) => Some(note.layout.block("pdf").unwrap().body.clone()),
                _ => None,
            })
            .unwrap()
    };
    let app = Application::with_platform(HeadlessPlatform::new(800, 800, 1.0))
        .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        let handle = cx
            .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            .unwrap();
        handle.update(cx, |_, window, _| {
            let mut flow = BlockFlow::new();
            let input = FlowInput { doc_directory: Some(&directory), ..flow_input(&host, PlaygroundTheme::Light) };
            let pending = flow.layout(&input, window);
            let remote_body = nested_pdf(&pending, "remote-ref");
            let local_body = nested_pdf(&pending, "local-ref");
            assert!(local_body.pdf_controls().is_none());
            for page_index in 0..2 {
                let pixels = [50 + page_index as u8, 100, 150, 255];
                let image = rgba_pixels_to_render_image(1, 1, &pixels).unwrap();
                let previews = HashMap::from([("pdf".into(), PdfPreviewPage {
                    page_index, page_count: 2, image: image.clone(),
                    width_pt: 400.0, height_pt: 300.0,
                })]);
                let ready = flow.layout(&FlowInput { typography: None, pdf_previews: Some(&previews), ..input }, window);
                let local = nested_pdf(&ready, "local-ref");
                let remote = nested_pdf(&ready, "remote-ref");
                assert!(!Rc::ptr_eq(&local, &local_body));
                assert!(local.prims.iter().any(|p| matches!(p, Prim::Image { image: actual, .. } if Arc::ptr_eq(actual, &image))));
                assert!(remote.prims.iter().all(|p| !matches!(p, Prim::Image { image: actual, .. } if Arc::ptr_eq(actual, &image))));
                assert!(Rc::ptr_eq(&remote, &remote_body));
                assert_eq!(ready.stats.laid_out, 1);
            }
        }).unwrap();
    });
}

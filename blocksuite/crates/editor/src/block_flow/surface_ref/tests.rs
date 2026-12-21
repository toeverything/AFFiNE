use std::{
    collections::{BTreeMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
};

use blocksuite_playground_doc::{
    read::{BlockContent, ExternalEmbedKind, RichText, TableData, TextAlign},
    schema::{ListType, ParagraphType},
};

use super::{hash_debug, hash_fmt};

#[test]
fn hash_debug_and_hash_fmt_match_format_string_hash_bitwise() {
    let rich_text = RichText {
        plain: "Hello world!".to_string(),
        delta: vec![
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text("Hello ".to_string()),
                format: None,
            },
            y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text("world!".to_string()),
                format: Some(BTreeMap::from([("bold".to_string(), y_octo::Any::True)])),
            },
        ],
    };
    let cases: Vec<(&str, BlockContent)> = vec![
        (
            "empty_paragraph",
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: RichText::default(),
                collapsed: false,
                text_align: None,
            },
        ),
        (
            "rich_paragraph",
            BlockContent::Paragraph {
                kind: ParagraphType::H2,
                text: rich_text.clone(),
                collapsed: true,
                text_align: Some(TextAlign::Center),
            },
        ),
        (
            "code_block",
            BlockContent::Code {
                language: "rust".to_string(),
                wrap: true,
                text: "fn main() {\n    println!(\"hi\");\n}\n".to_string(),
                caption: "example".to_string(),
            },
        ),
        (
            "list_block",
            BlockContent::List {
                kind: ListType::Numbered,
                checked: false,
                collapsed: false,
                text: rich_text,
                order: Some(1),
                numbered_index: Some(2),
                text_align: Some(TextAlign::Left),
            },
        ),
        (
            "embed_linked_doc",
            BlockContent::EmbedLinkedDoc {
                page_id: "doc-123".to_string(),
                style: "horizontal".to_string(),
                caption: "linked".to_string(),
            },
        ),
        (
            "external_embed",
            BlockContent::ExternalEmbed {
                kind: ExternalEmbedKind::Github,
                url: "https://github.com/toeverything/AFFiNE".to_string(),
                title: Some("AFFiNE".to_string()),
                description: None,
                html: None,
                caption: String::new(),
            },
        ),
        (
            "table_block",
            BlockContent::Table(TableData {
                rows: Vec::new(),
                columns: Vec::new(),
                cells: BTreeMap::new(),
            }),
        ),
    ];

    for (label, content) in &cases {
        let mut expected = DefaultHasher::new();
        format!("{content:?}").hash(&mut expected);

        let mut streaming = DefaultHasher::new();
        hash_debug(content, &mut streaming);

        let dyn_ref: &dyn std::fmt::Debug = content;
        let mut streaming_dyn = DefaultHasher::new();
        hash_debug(dyn_ref, &mut streaming_dyn);

        assert_eq!(
            streaming.finish(),
            expected.finish(),
            "hash_debug mismatch for {label}"
        );
        assert_eq!(
            streaming_dyn.finish(),
            expected.finish(),
            "hash_debug(&dyn Debug) mismatch for {label}"
        );
    }

    let rect = (12.5_f32, -4.0_f32, 320.0_f32, 180.0_f32);
    let rel = ["shape-a", "shape-b"];
    let mut expected_fmt = DefaultHasher::new();
    format!("{rect:?}{rel:?}").hash(&mut expected_fmt);
    let mut streaming_fmt = DefaultHasher::new();
    hash_fmt(format_args!("{rect:?}{rel:?}"), &mut streaming_fmt);
    assert_eq!(streaming_fmt.finish(), expected_fmt.finish());
}

pub(super) fn test_shape(
    id: &str,
    xywh: [f64; 4],
) -> blocksuite_playground_doc::read::SurfaceElement {
    use blocksuite_playground_doc::read::{
        ColorValue, ShapeStyle, ShapeType, StrokeStyle, SurfaceElement, SurfaceElementKind,
        SurfaceShape, TextAlign, VerticalAlign,
    };
    SurfaceElement {
        id: id.to_string(),
        index: "a0".to_string(),
        hidden: false,
        locked_by_self: false,
        seed: 1,
        rotate: 0.0,
        props: BTreeMap::new(),
        kind: SurfaceElementKind::Shape(SurfaceShape {
            shape_type: ShapeType::Rect,
            radius: 0.0,
            xywh,
            filled: true,
            fill_color: ColorValue::Single("#fff".into()),
            stroke_color: ColorValue::Single("#000".into()),
            stroke_width: 2.0,
            stroke_style: StrokeStyle::Solid,
            shape_style: ShapeStyle::General,
            roughness: 0.0,
            text: RichText::default(),
            text_display: false,
            color: ColorValue::Single("#111".into()),
            font_family: "Inter".into(),
            font_size: 14.0,
            font_weight: "400".into(),
            font_style: "normal".into(),
            text_align: TextAlign::Center,
            text_vertical_align: VerticalAlign::Center,
            padding: [0.0, 0.0],
        }),
    }
}

fn test_connector(
    id: &str,
    src: Option<&str>,
    dst: Option<&str>,
) -> blocksuite_playground_doc::read::SurfaceElement {
    use blocksuite_playground_doc::read::{
        ColorValue, ConnectorEndpoint, ConnectorLabelConstraints, ConnectorLabelOffset,
        ConnectorLabelStyle, ConnectorMode, EndpointStyle, StrokeStyle, SurfaceConnector,
        SurfaceElement, SurfaceElementKind, TextAlign,
    };
    SurfaceElement {
        id: id.to_string(),
        index: "a1".to_string(),
        hidden: false,
        locked_by_self: false,
        seed: 2,
        rotate: 0.0,
        props: BTreeMap::new(),
        kind: SurfaceElementKind::Connector(SurfaceConnector {
            rough: false,
            mode: ConnectorMode::Straight,
            source: ConnectorEndpoint {
                id: src.map(str::to_string),
                position: Some([0.0, 0.5]),
            },
            target: ConnectorEndpoint {
                id: dst.map(str::to_string),
                position: Some([1.0, 0.5]),
            },
            stroke: ColorValue::Single("#000".into()),
            stroke_width: 2.0,
            stroke_style: StrokeStyle::Solid,
            roughness: 0.0,
            front_endpoint_style: EndpointStyle::None,
            rear_endpoint_style: EndpointStyle::Arrow,
            text: RichText::default(),
            label_display: false,
            label_xywh: None,
            label_offset: ConnectorLabelOffset {
                distance: 0.5,
                anchor: "middle".to_string(),
            },
            label_constraints: ConnectorLabelConstraints {
                has_max_width: false,
                max_width: 0.0,
            },
            label_style: ConnectorLabelStyle {
                color: ColorValue::Single("#000".into()),
                font_family: "Inter".into(),
                font_size: 12.0,
                font_weight: "400".into(),
                font_style: "normal".into(),
                text_align: TextAlign::Center,
            },
        }),
    }
}

#[test]
fn relevant_surface_indices_preserve_cyclic_multi_parent_and_one_hop_connector_semantics() {
    use super::{
        DebugPick, ResolvedSurfaceCache, SurfaceRefPassCache,
        collect_frame_relevant_surface_indices, hash_debug, hash_fmt, surface_ref_fingerprint,
    };
    use blocksuite_playground_doc::read::{
        BlockContent, BlockNode, MindmapLayoutType, MindmapNodeDetail, MindmapStyle,
        NoteDisplayMode, PageSnapshot, SurfaceElement, SurfaceElementKind, SurfaceMindmap,
    };
    use std::collections::HashMap;

    let mut mm_nodes = BTreeMap::new();
    mm_nodes.insert(
        "mm-root".to_string(),
        MindmapNodeDetail {
            index: "a0".to_string(),
            parent: None,
            collapsed: true,
        },
    );
    mm_nodes.insert(
        "mm-collapsed-leaf".to_string(),
        MindmapNodeDetail {
            index: "a1".to_string(),
            parent: Some("mm-root".to_string()),
            collapsed: false,
        },
    );

    let elements = vec![
        test_shape("in-frame", [10.0, 10.0, 40.0, 40.0]),
        test_shape("outside-bound", [500.0, 500.0, 40.0, 40.0]),
        test_shape("mm-root", [600.0, 600.0, 60.0, 40.0]),
        test_shape("mm-collapsed-leaf", [700.0, 700.0, 60.0, 40.0]),
        test_shape("unrelated-far", [2000.0, 2000.0, 40.0, 40.0]),
        test_connector("conn-cross", Some("in-frame"), Some("mm-collapsed-leaf")),
        test_connector("conn-outer-group", Some("g-outer"), Some("unrelated-far")),
        SurfaceElement {
            id: "mm-1".to_string(),
            index: "a2".to_string(),
            hidden: false,
            locked_by_self: false,
            seed: 3,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Mindmap(SurfaceMindmap {
                layout_type: MindmapLayoutType::Right,
                style: MindmapStyle::One,
                nodes: mm_nodes,
            }),
        },
        SurfaceElement {
            id: "g-a".to_string(),
            index: "a3".to_string(),
            hidden: false,
            locked_by_self: false,
            seed: 4,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Group {
                title: RichText::default(),
                children: vec!["in-frame".into(), "g-b".into()],
            },
        },
        SurfaceElement {
            id: "g-b".to_string(),
            index: "a4".to_string(),
            hidden: false,
            locked_by_self: false,
            seed: 5,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Group {
                title: RichText::default(),
                children: vec!["in-frame".into(), "g-a".into()],
            },
        },
        SurfaceElement {
            id: "g-outer".to_string(),
            index: "a5".to_string(),
            hidden: false,
            locked_by_self: false,
            seed: 6,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Group {
                title: RichText::default(),
                children: vec!["g-a".into()],
            },
        },
    ];

    let frame_node = BlockNode {
        id: "frame-1".into(),
        flavour: "affine:frame".into(),
        version: Some(1),
        content: BlockContent::Frame {
            title: RichText::default(),
            xywh: "[0,0,100,100]".into(),
        },
        props: BTreeMap::new(),
        children: vec![],
    };

    let (all_bounds, collapsed_hidden) =
        crate::surface::resolve_surface_element_bounds(&elements, &BTreeMap::new());
    assert!(collapsed_hidden.contains("mm-collapsed-leaf"));
    let visible_shape_indices = elements
        .iter()
        .enumerate()
        .filter_map(|(idx, el)| {
            if !el.hidden
                && !collapsed_hidden.contains(&el.id)
                && let SurfaceElementKind::Shape(s) = &el.kind
            {
                Some((idx, s.shape_type))
            } else {
                None
            }
        })
        .collect();
    let resolved = ResolvedSurfaceCache {
        all_bounds,
        collapsed_hidden,
        visible_shape_indices,
    };
    let mut reverse_parents: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, el) in elements.iter().enumerate() {
        if el.hidden {
            continue;
        }
        match &el.kind {
            SurfaceElementKind::Group { children, .. } => {
                for c in children {
                    reverse_parents.entry(c.clone()).or_default().push(idx);
                }
            }
            SurfaceElementKind::Mindmap(mm) => {
                for nid in mm.nodes.keys() {
                    reverse_parents.entry(nid.clone()).or_default().push(idx);
                }
            }
            _ => {}
        }
    }

    let (rel_indices, inc) = collect_frame_relevant_surface_indices(
        &frame_node,
        (0.0, 0.0, 100.0, 100.0),
        &std::collections::BTreeSet::new(),
        &elements,
        &resolved,
        &reverse_parents,
    );
    let rel_ids: Vec<&str> = rel_indices
        .iter()
        .map(|&i| elements[i].id.as_str())
        .collect();
    // `conn-cross` pulls in `mm-collapsed-leaf` (1-hop without `!collapsed_hidden`) and
    // Stage 3 pulls in `mm-1`, cyclic `g-a` <-> `g-b`, and `g-outer`, while `conn-outer-group`
    // and `unrelated-far` MUST NOT be pulled in by Stage 3.
    assert_eq!(
        rel_ids,
        vec![
            "in-frame",
            "mm-collapsed-leaf",
            "conn-cross",
            "mm-1",
            "g-a",
            "g-b",
            "g-outer"
        ]
    );
    assert!(!inc.contains("conn-outer-group"));
    assert!(!inc.contains("unrelated-far"));

    // `DebugPick` must produce the exact bitwise `u64` hash of `&Vec<SurfaceElement>`.
    let rel_cloned: Vec<SurfaceElement> =
        rel_indices.iter().map(|&i| elements[i].clone()).collect();
    let mut h_pick = DefaultHasher::new();
    let mut h_vec = DefaultHasher::new();
    hash_debug(&DebugPick(&elements, &rel_indices), &mut h_pick);
    hash_debug(&rel_cloned, &mut h_vec);
    assert_eq!(h_pick.finish(), h_vec.finish());

    let rect = (0.0_f32, 0.0_f32, 100.0_f32, 100.0_f32);
    let mut h_fmt_pick = DefaultHasher::new();
    let mut h_fmt_vec = DefaultHasher::new();
    let picked = DebugPick(&elements, &rel_indices);
    hash_fmt(format_args!("{rect:?}{picked:?}"), &mut h_fmt_pick);
    hash_fmt(format_args!("{rect:?}{rel_cloned:?}"), &mut h_fmt_vec);
    assert_eq!(h_fmt_pick.finish(), h_fmt_vec.finish());

    // Same-Note vs Cross-Note isolation + non-Frame Group/Mindmap target fingerprinting.
    let sr = |id: &str, reference: &str| BlockNode {
        id: id.into(),
        flavour: "affine:surface-ref".into(),
        version: Some(1),
        content: BlockContent::SurfaceRef {
            reference: reference.into(),
            ref_flavour: "affine:frame".into(),
            caption: String::new(),
        },
        props: BTreeMap::new(),
        children: vec![],
    };
    let snap = PageSnapshot {
        doc_id: "doc-1".into(),
        root: Some(BlockNode {
            id: "page-1".into(),
            flavour: "affine:page".into(),
            version: Some(1),
            content: BlockContent::Page {
                title: RichText::default(),
            },
            props: BTreeMap::new(),
            children: vec![
                BlockNode {
                    id: "note-a".into(),
                    flavour: "affine:note".into(),
                    version: Some(1),
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[0,0,80,80]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![
                        sr("sr-1", "frame-1"),
                        sr("sr-2", "frame-1"),
                        sr("sr-group", "g-a"),
                        sr("sr-mm", "mm-1"),
                    ],
                },
                BlockNode {
                    id: "note-b".into(),
                    flavour: "affine:note".into(),
                    version: Some(1),
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[10,10,80,80]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![sr("sr-3", "frame-1")],
                },
                BlockNode {
                    id: "surface-1".into(),
                    flavour: "affine:surface".into(),
                    version: Some(1),
                    content: BlockContent::Surface {
                        element_count: elements.len(),
                        elements,
                    },
                    props: BTreeMap::new(),
                    children: vec![frame_node],
                },
            ],
        }),
        detached: vec![],
        surface_ref_registration: Default::default(),
        lookup: Default::default(),
    };

    let fp_1 = surface_ref_fingerprint(&snap, None, "frame-1", "sr-1");
    let fp_2 = surface_ref_fingerprint(&snap, None, "frame-1", "sr-2");
    let fp_3 = surface_ref_fingerprint(&snap, None, "frame-1", "sr-3");
    let fp_group = surface_ref_fingerprint(&snap, None, "g-a", "sr-group");
    let fp_mm = surface_ref_fingerprint(&snap, None, "mm-1", "sr-mm");
    assert_ne!(fp_1, 0);
    assert_eq!(fp_1, fp_2, "same Note cards must share fingerprint");
    assert_ne!(
        fp_1, fp_3,
        "cross-Note cards exclude different Notes and must differ"
    );
    assert_ne!(fp_group, 0);
    assert_ne!(fp_mm, 0);

    let mut pass_cache = SurfaceRefPassCache::default();
    let (_, ex_1, b_1) = pass_cache
        .resolve(&snap, None, "frame-1", "sr-1", None)
        .unwrap();
    let (_, ex_2, b_2) = pass_cache
        .resolve(&snap, None, "frame-1", "sr-2", None)
        .unwrap();
    let (_, ex_3, b_3) = pass_cache
        .resolve(&snap, None, "frame-1", "sr-3", None)
        .unwrap();
    assert_eq!(ex_1, ex_2);
    assert_ne!(ex_1, ex_3);
    assert!(std::rc::Rc::ptr_eq(&b_1, &b_2));
    assert!(!std::rc::Rc::ptr_eq(&b_1, &b_3));
}

#[test]
fn for_each_surface_ref_preview_block_filters_non_edgeless_text_connector_endpoints() {
    use super::for_each_surface_ref_preview_block;
    use blocksuite_playground_doc::read::{
        BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, SurfaceElement, SurfaceElementKind,
    };
    use std::collections::BTreeSet;

    let elements = vec![
        test_shape("s-in", [10.0, 10.0, 40.0, 40.0]),
        test_connector("c-to-note", Some("s-in"), Some("note-out")),
        test_connector("c-to-text", Some("s-in"), Some("et-out")),
        SurfaceElement {
            id: "g-1".into(),
            index: "a2".into(),
            hidden: false,
            locked_by_self: false,
            seed: 3,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Group {
                children: vec!["s-in".into(), "c-to-note".into(), "c-to-text".into()],
                title: RichText::default(),
            },
        },
    ];

    let snap = PageSnapshot {
        doc_id: "doc-group-ep".into(),
        root: Some(BlockNode {
            id: "page".into(),
            flavour: "affine:page".into(),
            version: Some(1),
            content: BlockContent::Page {
                title: RichText::default(),
            },
            props: BTreeMap::new(),
            children: vec![
                BlockNode {
                    id: "note-host".into(),
                    flavour: "affine:note".into(),
                    version: Some(1),
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::DocOnly,
                        xywh: "[0,0,100,100]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![BlockNode {
                        id: "sr-group".into(),
                        flavour: "affine:surface-ref".into(),
                        version: Some(1),
                        content: BlockContent::SurfaceRef {
                            reference: "g-1".into(),
                            ref_flavour: "group".into(),
                            caption: String::new(),
                        },
                        props: BTreeMap::new(),
                        children: vec![],
                    }],
                },
                BlockNode {
                    id: "note-out".into(),
                    flavour: "affine:note".into(),
                    version: Some(1),
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::EdgelessOnly,
                        xywh: "[200,0,200,150]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![BlockNode {
                        id: "img-out".into(),
                        flavour: "affine:image".into(),
                        version: Some(1),
                        content: BlockContent::Image {
                            source_id: "blob-out".into(),
                            width: Some(100.0),
                            height: Some(80.0),
                            caption: String::new(),
                            text_align: None,
                        },
                        props: BTreeMap::new(),
                        children: vec![],
                    }],
                },
                BlockNode {
                    id: "surface-1".into(),
                    flavour: "affine:surface".into(),
                    version: Some(1),
                    content: BlockContent::Surface {
                        element_count: elements.len(),
                        elements,
                    },
                    props: BTreeMap::new(),
                    children: vec![BlockNode {
                        id: "et-out".into(),
                        flavour: "affine:edgeless-text".into(),
                        version: Some(1),
                        content: BlockContent::EdgelessText {
                            xywh: "[200,200,120,40]".into(),
                        },
                        props: BTreeMap::new(),
                        children: vec![],
                    }],
                },
            ],
        }),
        detached: vec![],
        surface_ref_registration: Default::default(),
        lookup: Default::default(),
    };

    let mut visited = BTreeSet::new();
    for_each_surface_ref_preview_block(&snap, None, "g-1", "sr-group", |_, block| {
        for node in block.walk() {
            visited.insert(node.id.clone());
        }
    });

    assert!(
        !visited.contains("note-out"),
        "outside Note connector endpoint must not be visited: {visited:?}"
    );
    assert!(
        !visited.contains("img-out"),
        "children of outside Note connector endpoint must not be visited: {visited:?}"
    );
    assert!(
        visited.contains("et-out"),
        "outside EdgelessText connector endpoint must still be visited: {visited:?}"
    );
}

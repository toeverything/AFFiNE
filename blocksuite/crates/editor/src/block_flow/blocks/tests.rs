use std::collections::{BTreeMap, HashMap};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, RichText};
use ui::{
    AppContext as _, Application, Bounds, Direction, HeadlessPlatform, WindowBounds, WindowOptions,
    point, px, size,
};

use super::{BlockFlow, FlowInput, FormFactor, Prim};
use crate::theme::{PlaygroundTheme, register_bundled_fonts};

#[test]
fn collapsed_code_body_streams_at_most_eight_lines_and_handles_edge_cases() {
    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform).run_embedded(|cx| {
        register_bundled_fonts(cx).expect("fonts");
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(800.0), px(600.0)),
                ))),
                ..Default::default()
            },
            |window, cx| {
                let cases: [(&str, &str, bool, bool, Option<bool>, usize, bool); 7] = [
                    ("empty_collapsed", "", true, false, Some(true), 1, false),
                    ("one_line_collapsed", "a", true, false, Some(true), 1, false),
                    (
                        "eight_lines_exact",
                        "1\n2\n3\n4\n5\n6\n7\n8",
                        true,
                        false,
                        Some(true),
                        8,
                        false,
                    ),
                    (
                        "eight_lines_trailing_nl_cuts",
                        "1\n2\n3\n4\n5\n6\n7\n8\n",
                        true,
                        false,
                        Some(true),
                        8,
                        true,
                    ),
                    (
                        "nine_lines_collapsed_cuts",
                        "1\n2\n3\n4\n5\n6\n7\n8\n9",
                        true,
                        false,
                        Some(false),
                        8,
                        true,
                    ),
                    (
                        "nine_lines_expanded",
                        "1\n2\n3\n4\n5\n6\n7\n8\n9",
                        false,
                        false,
                        Some(true),
                        9,
                        false,
                    ),
                    (
                        "wrapped_long_line_collapsed",
                        &"word ".repeat(80),
                        true,
                        true,
                        Some(true),
                        1,
                        false,
                    ),
                ];
                let titles = BTreeMap::new();
                let images = HashMap::new();
                for (label, code, collapsed, wrap, line_num, expected_min_lines, expect_fade) in
                    cases
                {
                    let mut code_props = BTreeMap::new();
                    if collapsed {
                        code_props.insert("prop:collapsed".into(), serde_json::Value::Bool(true));
                    }
                    if let Some(ln) = line_num {
                        code_props.insert("prop:lineNumber".into(), serde_json::Value::Bool(ln));
                    }
                    let code_node = BlockNode {
                        id: format!("code-{label}"),
                        flavour: "affine:code".into(),
                        version: None,
                        content: BlockContent::Code {
                            language: "plain text".into(),
                            text: code.into(),
                            caption: String::new(),
                            wrap,
                        },
                        props: code_props,
                        children: Vec::new(),
                    };
                    let note = BlockNode {
                        id: "note".into(),
                        flavour: "affine:note".into(),
                        version: None,
                        content: BlockContent::Note {
                            display_mode: blocksuite_playground_doc::read::NoteDisplayMode::Both,
                            xywh: String::new(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        props: BTreeMap::new(),
                        children: vec![code_node],
                    };
                    let root = BlockNode {
                        id: "root".into(),
                        flavour: "affine:page".into(),
                        version: None,
                        content: BlockContent::Page {
                            title: RichText::default(),
                        },
                        props: BTreeMap::new(),
                        children: vec![note],
                    };
                    let snap = PageSnapshot {
                        doc_id: "code-test".into(),
                        surface_ref_registration: Default::default(),
                        root: Some(root),
                        detached: Vec::new(),
                        lookup: Default::default(),
                    };
                    let mut flow = BlockFlow::new();
                    let input = FlowInput {
                        typography: Default::default(),
                        snapshot: &snap,
                        width: 480.0,
                        theme: PlaygroundTheme::Light,
                        page_titles: &titles,
                        images: &images,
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
                    };
                    let laid = flow.layout(&input, window);
                    let blk = laid.block(&format!("code-{label}")).expect("code block");
                    let text = blk.body.text.as_ref().expect("code text");
                    if wrap {
                        assert!(
                            text.layout.line_count() > expected_min_lines,
                            "{label}: expected soft-wrapped lines"
                        );
                    } else {
                        assert_eq!(
                            text.layout.line_count(),
                            expected_min_lines,
                            "{label}: line count mismatch"
                        );
                    }
                    let quad_count = blk
                        .body
                        .prims
                        .iter()
                        .filter(|p| matches!(p, Prim::Quad { .. }))
                        .count();
                    // Base background quad (1) + optional 10 fade bands (80px) when cut.
                    assert_eq!(
                        quad_count,
                        if expect_fade { 11 } else { 1 },
                        "{label}: fade band quad count mismatch"
                    );
                }
                cx.new(|_| ui::Empty)
            },
        );
    });
    drop(app);
}

#[test]
fn code_body_line_numbers_empty_lines_and_utf16_source_offsets_match_expected() {
    use super::{FlowTextLayout, InlineAlign, InlineBaseline, InlineStyle, layout_inline};
    use crate::theme::{FONT_CODE, FONT_SANS, TYPOGRAPHY};

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform).run_embedded(|cx| {
        register_bundled_fonts(cx).expect("fonts");
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(800.0), px(600.0)),
                ))),
                ..Default::default()
            },
            |window, cx| {
                let code = "\nlet emoji = \"🚀👨‍👩‍👧‍👦\";\n\n// 中文注释 with long wrapped suffix: alpha beta gamma delta epsilon zeta eta theta iota kappa\nlet end = 42;\n";
                let lines: Vec<&str> = code.split('\n').collect();
                let titles = BTreeMap::new();
                let images = HashMap::new();

                let theme = PlaygroundTheme::Light;
                let palette = theme.palette();
                let font_size = TYPOGRAPHY.font_base_px - 3.0;
                let line_height = font_size + 8.0;
                let code_style =
                    InlineStyle::new(FONT_CODE, font_size, 400.0, palette.text_primary);
                let number_style =
                    InlineStyle::new(FONT_SANS, font_size, 400.0, palette.text_secondary);

                for wrap in [false, true] {
                    let mut code_props = BTreeMap::new();
                    code_props.insert("prop:lineNumber".into(), serde_json::Value::Bool(true));
                    let code_node = BlockNode {
                        id: format!("code-wrap-{wrap}"),
                        flavour: "affine:code".into(),
                        version: None,
                        content: BlockContent::Code {
                            language: "rust".into(),
                            text: code.into(),
                            caption: String::new(),
                            wrap,
                        },
                        props: code_props,
                        children: Vec::new(),
                    };
                    let note = BlockNode {
                        id: "note".into(),
                        flavour: "affine:note".into(),
                        version: None,
                        content: BlockContent::Note {
                            display_mode:
                                blocksuite_playground_doc::read::NoteDisplayMode::Both,
                            xywh: String::new(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        props: BTreeMap::new(),
                        children: vec![code_node],
                    };
                    let root = BlockNode {
                        id: "root".into(),
                        flavour: "affine:page".into(),
                        version: None,
                        content: BlockContent::Page {
                            title: RichText::default(),
                        },
                        props: BTreeMap::new(),
                        children: vec![note],
                    };
                    let snap = PageSnapshot {
                        doc_id: "code-utf16-test".into(),
                        surface_ref_registration: Default::default(),
                        root: Some(root),
                        detached: Vec::new(),
                        lookup: Default::default(),
                    };
                    let mut flow = BlockFlow::new();
                    let input = FlowInput {
                        typography: Default::default(),
                        snapshot: &snap,
                        width: 360.0,
                        theme,
                        page_titles: &titles,
                        images: &images,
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
                    };
                    let laid = flow.layout(&input, window);
                    let blk = laid
                        .block(&format!("code-wrap-{wrap}"))
                        .expect("code block");

                    // Slot 0 background quad matches final block height.
                    match blk.body.prims.first() {
                        Some(Prim::Quad { rect, .. }) => {
                            assert_eq!(rect.h, blk.body.height, "wrap={wrap}: quad height");
                        }
                        _ => panic!("wrap={wrap}: first prim must be background quad"),
                    }

                    // Line number prims sit at pad_x and match `layout_inline` bitwise.
                    let (_, pad_x) = super::code_padding_for_form_factor(FormFactor::Desktop);
                    let number_prims: Vec<_> = blk
                        .body
                        .prims
                        .iter()
                        .filter_map(|p| match p {
                            Prim::Text { x, layout, .. } if (*x - pad_x).abs() < 0.01 => {
                                Some(layout)
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(number_prims.len(), lines.len(), "wrap={wrap}: line numbers");
                    for (idx, got_num) in number_prims.iter().enumerate() {
                        let expected_num = layout_inline(
                            &(idx + 1).to_string(),
                            &number_style,
                            f32::MAX,
                            line_height,
                            InlineBaseline::Of(&code_style),
                            InlineAlign::Left,
                            window,
                        );
                        assert_eq!(got_num.width, f32::MAX);
                        assert_eq!(got_num.baseline, expected_num.baseline);
                        assert_eq!(got_num.pieces.len(), 1);
                        assert_eq!(
                            got_num.pieces[0].baseline_shift,
                            expected_num.pieces[0].baseline_shift,
                            "wrap={wrap} line={}: baseline_shift",
                            idx + 1
                        );
                        assert_eq!(
                            got_num.pieces[0].shaped.text.as_ref(),
                            expected_num.pieces[0].shaped.text.as_ref()
                        );
                    }

                    // Verify every logical line's UTF-16 source_start and empty-line caret stops.
                    let FlowTextLayout::Plain(ref plain_layout) =
                        blk.body.text.as_ref().expect("code text").layout
                    else {
                        panic!("expected plain code layout");
                    };
                    let mut expected_offset = 0usize;
                    let mut piece_idx = 0usize;
                    for (line_idx, logical_line) in lines.iter().enumerate() {
                        let expected_len = logical_line.encode_utf16().count();
                        let first_piece =
                            &plain_layout.pieces[piece_idx];
                        assert_eq!(
                            first_piece.source_start, expected_offset,
                            "wrap={wrap} line={line_idx}: source_start"
                        );
                        if expected_len == 0 {
                            assert_eq!(first_piece.source_len, 0);
                            piece_idx += 1;
                        } else {
                            let mut covered = 0usize;
                            while covered < expected_len {
                                let p = &plain_layout.pieces[piece_idx];
                                assert_eq!(p.source_start, expected_offset + covered);
                                covered += p.source_len;
                                piece_idx += 1;
                            }
                            assert_eq!(covered, expected_len);
                        }
                        expected_offset += expected_len + 1;
                    }
                    assert_eq!(piece_idx, plain_layout.pieces.len());
                }
                cx.new(|_| ui::Empty)
            },
        );
    });
    drop(app);
}

#[test]
fn plain_paragraph_omits_prims_allocation_while_quote_and_collapsed_keep_exact_prims() {
    use blocksuite_playground_doc::schema::ParagraphType;

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform).run_embedded(|cx| {
        register_bundled_fonts(cx).expect("fonts");
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(800.0), px(600.0)),
                ))),
                ..Default::default()
            },
            |window, cx| {
                let para = |id: &str, kind: ParagraphType, collapsed: bool, text: &str| BlockNode {
                    id: id.into(),
                    flavour: "affine:paragraph".into(),
                    version: None,
                    content: BlockContent::Paragraph {
                        kind,
                        text: RichText {
                            plain: text.into(),
                            delta: vec![y_octo::TextDeltaOp::Insert {
                                insert: y_octo::TextInsert::Text(text.into()),
                                format: None,
                            }],
                        },
                        collapsed,
                        text_align: None,
                    },
                    props: BTreeMap::new(),
                    children: Vec::new(),
                };
                let note = BlockNode {
                    id: "note".into(),
                    flavour: "affine:note".into(),
                    version: None,
                    content: BlockContent::Note {
                        display_mode: blocksuite_playground_doc::read::NoteDisplayMode::Both,
                        xywh: String::new(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![
                        para("plain", ParagraphType::Text, false, "Plain paragraph"),
                        para("quote", ParagraphType::Quote, false, "Quoted text"),
                        para("folded", ParagraphType::H2, true, "Folded heading"),
                    ],
                };
                let root = BlockNode {
                    id: "root".into(),
                    flavour: "affine:page".into(),
                    version: None,
                    content: BlockContent::Page {
                        title: RichText::default(),
                    },
                    props: BTreeMap::new(),
                    children: vec![note],
                };
                let snapshot = PageSnapshot {
                    doc_id: "page".into(),
                    surface_ref_registration: Default::default(),
                    root: Some(root),
                    detached: Vec::new(),
                    lookup: Default::default(),
                };
                let pages = BTreeMap::new();
                let images = HashMap::new();
                let mut flow = BlockFlow::new();
                let layout = flow.layout(
                    &FlowInput {
                        typography: None,
                        snapshot: &snapshot,
                        width: 752.0,
                        theme: PlaygroundTheme::Light,
                        page_titles: &pages,
                        images: &images,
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
                    },
                    window,
                );
                let plain = layout.block("plain").expect("plain block");
                assert!(plain.body.prims.is_empty());
                assert_eq!(plain.body.prims.capacity(), 0);
                assert_eq!(plain.body.prim_count(), 1);
                assert_eq!((*plain.body).clone().into_prims().len(), 1);
                assert_eq!(
                    super::display_sig::block_drawn_link_snapshot(&plain.body).1,
                    vec!["Plain paragraph".to_string()]
                );

                let quote = layout.block("quote").expect("quote block");
                assert_eq!(quote.body.prims.len(), 2);
                assert_eq!(quote.body.prims.capacity(), 2);

                let folded = layout.block("folded").expect("folded block");
                assert_eq!(folded.body.prims.len(), 2);
                assert_eq!(folded.body.prims.capacity(), 2);
                cx.new(|_| ui::Empty)
            },
        );
    });
    drop(app);
}

#[test]
fn flow_text_plain_utf16_len_matches_inline_input_across_rich_and_unicode_cases() {
    use blocksuite_playground_doc::schema::{ListType, ParagraphType};
    use y_octo::{Any, TextDeltaOp, TextInsert};

    let make_attr = |key: &str, val: Any| {
        let mut map = BTreeMap::new();
        map.insert(key.to_string(), val);
        Some(map)
    };
    let plain_rich = |s: &str| RichText {
        plain: s.into(),
        delta: if s.is_empty() {
            Vec::new()
        } else {
            vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(s.into()),
                format: None,
            }]
        },
    };
    let cases: Vec<(&str, RichText)> = vec![
        ("empty", plain_rich("")),
        ("ascii", plain_rich("Hello world 123")),
        ("cjk", plain_rich("中文段落测试数据")),
        ("emoji_surrogate", plain_rich("🚀👨‍👩‍👧‍👦🎉")),
        ("cr_crlf", plain_rich("line1\rline2\r\nline3")),
        (
            "mention",
            RichText {
                plain: "Hi   there".into(),
                delta: vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("Hi ".into()),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: make_attr(
                            "mention",
                            Any::Object(Box::new(
                                [("member".into(), Any::String("user-1".into()))]
                                    .into_iter()
                                    .collect(),
                            )),
                        ),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" there".into()),
                        format: None,
                    },
                ],
            },
        ),
        (
            "reference",
            RichText {
                plain: "See   doc".into(),
                delta: vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("See ".into()),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: make_attr(
                            "reference",
                            Any::Object(Box::new(
                                [
                                    ("type".into(), Any::String("LinkedPage".into())),
                                    ("pageId".into(), Any::String("doc-1".into())),
                                ]
                                .into_iter()
                                .collect(),
                            )),
                        ),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" doc".into()),
                        format: None,
                    },
                ],
            },
        ),
        (
            "inline_math",
            RichText {
                plain: "Sum   end".into(),
                delta: vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("Sum ".into()),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: make_attr("latex", Any::String("x^2 + y^2".into())),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" end".into()),
                        format: None,
                    },
                ],
            },
        ),
        (
            "embed_fallback",
            RichText {
                plain: "ab".into(),
                delta: vec![
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("a".into()),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Embed(vec![Any::True]),
                        format: None,
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text("b".into()),
                        format: None,
                    },
                ],
            },
        ),
        (
            "mismatched_plain_fallback",
            RichText {
                plain: "fallback 🚀".into(),
                delta: Vec::new(),
            },
        ),
    ];

    let platform = HeadlessPlatform::new(800, 600, 1.0);
    let app = Application::with_platform(platform).run_embedded(move |cx| {
        register_bundled_fonts(cx).expect("fonts");
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(800.0), px(600.0)),
                ))),
                ..Default::default()
            },
            move |window, cx| {
                let mut children = Vec::with_capacity(cases.len() * 2);
                for (label, text) in &cases {
                    children.push(BlockNode {
                        id: format!("p-{label}"),
                        flavour: "affine:paragraph".into(),
                        version: None,
                        content: BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            text: text.clone(),
                            collapsed: false,
                            text_align: None,
                        },
                        props: BTreeMap::new(),
                        children: Vec::new(),
                    });
                    children.push(BlockNode {
                        id: format!("l-{label}"),
                        flavour: "affine:list".into(),
                        version: None,
                        content: BlockContent::List {
                            kind: ListType::Bulleted,
                            checked: false,
                            collapsed: false,
                            text: text.clone(),
                            order: None,
                            numbered_index: None,
                            text_align: None,
                        },
                        props: BTreeMap::new(),
                        children: Vec::new(),
                    });
                }
                let note = BlockNode {
                    id: "note".into(),
                    flavour: "affine:note".into(),
                    version: None,
                    content: BlockContent::Note {
                        display_mode: blocksuite_playground_doc::read::NoteDisplayMode::Both,
                        xywh: String::new(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children,
                };
                let root = BlockNode {
                    id: "root".into(),
                    flavour: "affine:page".into(),
                    version: None,
                    content: BlockContent::Page {
                        title: RichText::default(),
                    },
                    props: BTreeMap::new(),
                    children: vec![note],
                };
                let snapshot = PageSnapshot {
                    doc_id: "utf16-len-test".into(),
                    surface_ref_registration: Default::default(),
                    root: Some(root),
                    detached: Vec::new(),
                    lookup: Default::default(),
                };
                let titles = BTreeMap::from([("doc-1".to_string(), "Linked".to_string())]);
                let images = HashMap::new();
                let mut flow = BlockFlow::new();
                let layout = flow.layout(
                    &FlowInput {
                        typography: None,
                        snapshot: &snapshot,
                        width: 600.0,
                        theme: PlaygroundTheme::Light,
                        page_titles: &titles,
                        images: &images,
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
                    },
                    window,
                );
                for (label, text) in &cases {
                    let expected = crate::inline_input::utf16_len(&text.plain);
                    for prefix in ["p", "l"] {
                        let id = format!("{prefix}-{label}");
                        let flow_text = layout
                            .block(&id)
                            .expect("block")
                            .body
                            .text
                            .as_ref()
                            .expect("flow text");
                        assert_eq!(
                            flow_text.plain_utf16_len, expected,
                            "{id}: plain_utf16_len mismatch"
                        );
                    }
                }
                cx.new(|_| ui::Empty)
            },
        );
    });
    drop(app);
}

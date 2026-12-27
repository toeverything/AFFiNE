use std::{cell::RefCell, rc::Rc};

use blocksuite_playground_doc::{
    read::TextAlign as BlockAlign,
    schema::{BlockSpec, ParagraphType},
};
use ui::{
    AppContext as _, Application, Bounds, Direction, HeadlessPlatform, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use y_octo::{Any, SessionValue};

use super::slice_utf16;
use crate::{
    DocState, PlaygroundOptions, PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
    theme::register_bundled_fonts,
};

fn ref_slice_utf16(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let s = start.min(units.len());
    let e = end.min(units.len());
    if s >= e {
        String::new()
    } else {
        String::from_utf16_lossy(&units[s..e])
    }
}

#[test]
fn slice_utf16_matches_encode_utf16_across_bmp_surrogates_and_bounds() {
    let samples = [
        "",
        "hello world",
        "a😀b",
        "😀😀",
        "中文🚀测试✨end",
        "x\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}y",
    ];
    for sample in samples {
        let max_u16 = sample.encode_utf16().count();
        for start in 0..=(max_u16 + 2) {
            for end in 0..=(max_u16 + 2) {
                assert_eq!(
                    slice_utf16(sample, start, end),
                    ref_slice_utf16(sample, start, end),
                    "sample={sample:?} start={start} end={end}"
                );
            }
        }
    }
}

pub(super) fn with_view(
    direction: Direction,
    f: impl FnOnce(&ui::ApplicationHandle, &WindowHandle<PlaygroundView>, &ui::HeadlessWindow),
) {
    let platform = HeadlessPlatform::new(960, 640, 1.0);
    let handle_cell: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_bundled_fonts(cx).expect("fonts");
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                |window, cx| {
                    window.set_root_layout_direction(direction);
                    cx.new(|cx| PlaygroundView::with_options(PlaygroundOptions::default(), cx))
                },
            )
            .expect("open window");
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle_cell.borrow_mut().take().expect("window");
    let headless_win = platform.windows().into_iter().next().expect("headless win");
    f(&app, &window, &headless_win);
}

#[test]
fn selection_format_reads_inherited_ltr_rtl_and_absorbing_block_selection_alignment() {
    let cases = [
        (Direction::Ltr, Some("center"), None, BlockAlign::Center),
        (Direction::Rtl, None, None, BlockAlign::Right),
        (Direction::Rtl, None, Some("left"), BlockAlign::Left),
    ];
    for (dir, parent_align, child_align, expected) in cases {
        with_view(dir, |app, window, headless_win| {
            let mut doc = DocState::new("align-doc", 91).expect("doc");
            doc.workspace
                .create_page("align-doc", "Align", 1)
                .expect("create page");
            let page = doc.workspace.page_mut("align-doc").expect("page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Align".into(),
                },
                None,
                None,
                1,
            )
            .expect("root");
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .expect("note");
            page.add_block(
                "parent",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Parent text".into(),
                },
                Some("note"),
                None,
                3,
            )
            .expect("parent");
            if let Some(a) = parent_align {
                page.set_block_prop(
                    "parent",
                    "prop:textAlign",
                    SessionValue::Any(Any::String(a.into())),
                    4,
                )
                .expect("parent align");
            }
            page.add_block(
                "child",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Child text".into(),
                },
                Some("parent"),
                None,
                5,
            )
            .expect("child");
            if let Some(a) = child_align {
                page.set_block_prop(
                    "child",
                    "prop:textAlign",
                    SessionValue::Any(Any::String(a.into())),
                    6,
                )
                .expect("child align");
            }
            // Extra trailing empty block with opposite alignment to test absorbing-state loop
            // does not skip alignment/anchor computation for remaining blocks.
            page.add_block(
                "tail_empty",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some("note"),
                None,
                7,
            )
            .expect("tail");
            let opposite = match expected {
                BlockAlign::Center => "right",
                BlockAlign::Right => "center",
                BlockAlign::Left => "center",
            };
            page.set_block_prop(
                "tail_empty",
                "prop:textAlign",
                SessionValue::Any(Any::String(opposite.into())),
                8,
            )
            .expect("tail align");

            app.update(|cx| {
                window
                    .update(cx, |view, w, cx| {
                        view.set_document(doc, cx);
                        view.change_selection(
                            DocumentSelection {
                                anchor: DocPoint::new("child", 0),
                                focus: DocPoint::new("child", 5),
                            },
                            w,
                            cx,
                        );
                    })
                    .expect("setup");
            });
            headless_win.request_frame();

            app.update(|cx| {
                window
                    .update(cx, |view, w, cx| {
                        let layout = view.flow_layout().expect("layout");
                        let text_fmt = view.selection_format(&layout).expect("text format");
                        assert_eq!(
                            text_fmt.align,
                            Some(expected),
                            "dir={dir:?} parent={parent_align:?} child={child_align:?} text"
                        );
                        assert_eq!(text_fmt.selected_text.as_deref(), Some("Child"));

                        // Whole-block selection on `child` alone matches expected alignment.
                        view.set_block_selection(vec!["child".into()], false, w, cx);
                        let blk_fmt = view.selection_format(&layout).expect("block format");
                        assert_eq!(blk_fmt.align, Some(expected), "dir={dir:?} block single");

                        // Adding `tail_empty` (different alignment) after plain `child` (which
                        // already reaches mark absorbing state) must clear shared alignment
                        // and expand anchor_world to include `tail_empty`.
                        let child_rect = layout.block("child").unwrap().rect();
                        let tail_rect = layout.block("tail_empty").unwrap().rect();
                        view.set_block_selection(
                            vec!["child".into(), "tail_empty".into()],
                            false,
                            w,
                            cx,
                        );
                        let multi_fmt = view.selection_format(&layout).expect("multi block format");
                        assert_eq!(
                            multi_fmt.align, None,
                            "mixed alignment must become None even after marks absorb"
                        );
                        assert!(
                            multi_fmt.anchor_world.bottom() >= tail_rect.bottom() - 0.1
                                && multi_fmt.anchor_world.y <= child_rect.y + 0.1
                        );
                    })
                    .expect("verify");
            });
        });
    }
}

#[test]
fn layout_cache_key_misses_new_rc_with_same_shape_and_duplicate_id_uses_first_row() {
    with_view(Direction::Ltr, |app, window, headless_win| {
        let mut doc = DocState::new("cache-doc", 92).expect("doc");
        doc.workspace
            .create_page("cache-doc", "Cache", 1)
            .expect("create page");
        let page = doc.workspace.page_mut("cache-doc").expect("page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Cache".into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Hello world".into(),
            },
            Some("note"),
            None,
            3,
        )
        .expect("p1");

        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    view.set_document(doc, cx);
                    view.set_block_selection(vec!["p1".into()], false, w, cx);
                })
                .expect("setup");
        });
        headless_win.request_frame();

        app.update(|cx| {
            window
                .update(cx, |view, w, _cx| {
                    let base_layout = view.flow_layout().expect("layout");
                    let p1_orig = base_layout.block("p1").expect("p1");
                    let make_p1 = |x: f32, y: f32| crate::block_flow::FlowBlock {
                        block_id: "p1".to_string(),
                        is_title_block: p1_orig.is_title_block,
                        x,
                        y,
                        has_gutter_chevron: false,
                        args: p1_orig.args,
                        body: std::rc::Rc::clone(&p1_orig.body),
                    };
                    let layout_a = std::rc::Rc::new(crate::block_flow::FlowLayout {
                        blocks: vec![make_p1(10.0, 20.0)],
                        width: 800.0,
                        height: 200.0,
                        direction: Direction::Ltr,
                        stats: Default::default(),
                        lookup: Default::default(),
                    });
                    let fmt_a = view.selection_format(&layout_a).expect("fmt a");
                    assert_eq!(fmt_a.align, Some(BlockAlign::Left));
                    assert!((fmt_a.anchor_world.x - 10.0).abs() < 0.01);

                    // Drop layout_a before allocating layout_b with identical width, height,
                    // blocks.len(), and doc_rev to verify Weak<FlowLayout> ABA immunity.
                    drop(layout_a);
                    let layout_b = std::rc::Rc::new(crate::block_flow::FlowLayout {
                        blocks: vec![make_p1(58.0, 20.0)],
                        width: 800.0,
                        height: 200.0,
                        direction: Direction::Ltr,
                        stats: Default::default(),
                        lookup: Default::default(),
                    });
                    let fmt_b = view.selection_format(&layout_b).expect("fmt b");
                    assert!((fmt_b.anchor_world.x - 58.0).abs() < 0.01);

                    // Flip direction to RTL at the same doc_rev: fresh layout updates align.
                    w.set_root_layout_direction(Direction::Rtl);
                    let layout_rtl = view.ensure_layout(800.0, w).expect("rtl layout");
                    let fmt_rtl = view.selection_format(&layout_rtl).expect("fmt rtl");
                    assert_eq!(fmt_rtl.align, Some(BlockAlign::Right));

                    // Duplicate block_id in layout: first matching row wins for anchor_world.
                    let layout_dup = std::rc::Rc::new(crate::block_flow::FlowLayout {
                        blocks: vec![make_p1(58.0, 20.0), make_p1(999.0, 999.0)],
                        width: 800.0,
                        height: 200.0,
                        direction: Direction::Ltr,
                        stats: Default::default(),
                        lookup: Default::default(),
                    });
                    let fmt_dup = view.selection_format(&layout_dup).expect("fmt dup");
                    assert!((fmt_dup.anchor_world.x - 58.0).abs() < 0.01);
                    assert!((fmt_dup.anchor_world.y - 20.0).abs() < 0.01);
                    assert!(fmt_dup.anchor_world.right() < 900.0);

                    // Overlays::reset drops all caches.
                    view.overlays.reset();
                    assert!(view.overlays.format_cache.is_none());
                    assert!(view.overlays.block_format_cache.is_none());
                    assert!(view.overlays.block_selection_rects_cache.is_none());
                })
                .expect("verify");
        });
    });
}

#[test]
fn create_linked_doc_moves_whole_selected_blocks_after_the_title_dialog_and_undoes_in_one_step() {
    use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};
    use y_octo::{TextAttributes, TextDeltaOp};

    use super::OverlayEvent;
    use crate::directory::EditorDocId;

    fn children(snapshot: &PageSnapshot, id: &str) -> Vec<String> {
        snapshot
            .block(id)
            .expect("block")
            .children
            .iter()
            .map(|c| c.id.clone())
            .collect()
    }
    fn texts(snapshot: &PageSnapshot) -> Vec<String> {
        snapshot
            .root
            .iter()
            .flat_map(|root| root.walk())
            .filter_map(|block| match &block.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                _ => None,
            })
            .collect()
    }
    fn bold_runs(snapshot: &PageSnapshot) -> usize {
        snapshot
            .root
            .iter()
            .flat_map(|root| root.walk())
            .filter_map(|block| match &block.content {
                BlockContent::Paragraph { text, .. } => Some(text.delta.iter()),
                _ => None,
            })
            .flatten()
            .filter(|op| {
                matches!(op, TextDeltaOp::Insert { format: Some(f), .. } if f.contains_key("bold"))
            })
            .count()
    }

    enum Pick {
        Text(&'static str, u64, &'static str, u64),
        Blocks(&'static [&'static str]),
    }
    // (selection, first block type, confirm, expected dialog text, title, moved text, kept ids)
    let cases = [
        (
            Pick::Text("h", 0, "p", 3),
            ParagraphType::H2,
            true,
            "Plan",
            "Plan",
            vec!["Plan", "ABCDEF"],
            vec!["keep"],
        ),
        (
            Pick::Text("p", 2, "p", 4),
            ParagraphType::H2,
            true,
            "",
            "Untitled",
            vec!["ABCDEF"],
            vec!["h", "keep"],
        ),
        (
            Pick::Blocks(&["h", "p"]),
            ParagraphType::Text,
            true,
            "",
            "Untitled",
            vec!["Plan", "ABCDEF"],
            vec!["keep"],
        ),
        (
            Pick::Blocks(&["h", "p"]),
            ParagraphType::H1,
            false,
            "Plan",
            "",
            Vec::new(),
            vec!["h", "p", "keep"],
        ),
    ];
    for (pick, first_type, confirm, dialog, title, moved, kept) in cases {
        with_view(Direction::Ltr, |app, window, headless_win| {
            let mut doc = DocState::new("source", 93).expect("doc");
            doc.workspace
                .create_page("source", "Source", 1)
                .expect("create page");
            let page = doc.workspace.page_mut("source").expect("page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Source".into(),
                },
                None,
                None,
                1,
            )
            .expect("root");
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .expect("note");
            for (id, kind, text) in [
                ("h", first_type, "Plan"),
                ("p", ParagraphType::Text, "ABCDEF"),
                ("keep", ParagraphType::Text, "keep"),
            ] {
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: kind,
                        text: text.into(),
                    },
                    Some("note"),
                    None,
                    3,
                )
                .expect("paragraph");
            }
            page.format_text(
                "p",
                "prop:text",
                0,
                2,
                TextAttributes::from([("bold".to_string(), Any::True)]),
                4,
            )
            .expect("bold");
            app.update(|cx| {
                window
                    .update(cx, |view, w, cx| {
                        view.set_document(doc, cx);
                        match pick {
                            Pick::Text(a, a_at, f, f_at) => view.change_selection(
                                DocumentSelection {
                                    anchor: DocPoint::new(a, a_at),
                                    focus: DocPoint::new(f, f_at),
                                },
                                w,
                                cx,
                            ),
                            Pick::Blocks(ids) => view.set_block_selection(
                                ids.iter().map(|id| id.to_string()).collect(),
                                false,
                                w,
                                cx,
                            ),
                        }
                    })
                    .expect("setup");
            });
            headless_win.request_frame();

            app.update(|cx| {
                window
                    .update(cx, |view, w, cx| {
                        view.run_create_linked_doc_from_selection(w, cx)
                            .expect("open dialog");
                        let shown = view
                            .overlays
                            .linked_doc_title_prompt()
                            .map(|prompt| prompt.input.text());
                        assert_eq!(shown.as_deref(), Some(dialog));
                        let event = if confirm {
                            OverlayEvent::BookmarkApply
                        } else {
                            OverlayEvent::CloseBookmarkPrompt
                        };
                        view.dispatch_overlay(event, w, cx);
                        assert!(view.overlays.linked_doc_title_prompt().is_none());
                        let source = view.page_snapshot().expect("source").clone();
                        let after = children(&source, "note");
                        if !confirm {
                            assert_eq!(after, kept);
                            assert_eq!(
                                view.state.workspace.list_pages().map(|p| p.len()).ok(),
                                Some(1)
                            );
                            return;
                        }
                        let rest: Vec<&str> = after
                            .iter()
                            .map(String::as_str)
                            .filter(|id| kept.contains(id))
                            .collect();
                        assert_eq!(rest, kept);
                        assert_eq!(after.len(), kept.len() + 1);
                        let page_id = after
                            .iter()
                            .find_map(|id| match source.block(id).map(|b| &b.content) {
                                Some(BlockContent::EmbedLinkedDoc { page_id, .. }) => {
                                    Some(page_id.clone())
                                }
                                _ => None,
                            })
                            .expect("card in place of the moved blocks");
                        let seeded = view
                            .doc_directory()
                            .doc_snapshot(&EditorDocId::new(&page_id))
                            .expect("seeded snapshot");
                        assert_eq!(seeded.title(), title);
                        assert_eq!(texts(&seeded), moved);
                        assert_eq!(bold_runs(&seeded), 1);

                        view.page_mut().expect("page").undo().expect("undo");
                        view.refresh_document();
                        let restored = view.page_snapshot().expect("restored");
                        assert_eq!(children(restored, "note"), ["h", "p", "keep"]);
                        assert_eq!(texts(restored), ["Plan", "ABCDEF", "keep"]);
                        assert_eq!(bold_runs(restored), 1);
                    })
                    .expect("verify");
            });
        });
    }
}

#[test]
fn create_linked_doc_keeps_code_table_cell_and_reference_text_of_the_moved_blocks() {
    use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};
    use y_octo::{AHashMap, TextAttributes, TextDeltaOp};

    use super::OverlayEvent;
    use crate::directory::EditorDocId;

    fn contents(snapshot: &PageSnapshot) -> (String, Vec<String>, Vec<String>) {
        let mut code = String::new();
        let mut cells = Vec::new();
        let mut references = Vec::new();
        for block in snapshot.root.iter().flat_map(|root| root.walk()) {
            match &block.content {
                BlockContent::Code { text, .. } => code = text.clone(),
                BlockContent::Table(table) => {
                    cells.extend(table.cells.values().map(|cell| cell.text.plain.clone()))
                }
                BlockContent::Paragraph { text, .. } => {
                    references.extend(text.delta.iter().filter_map(|op| match op {
                        TextDeltaOp::Insert {
                            format: Some(format),
                            ..
                        } => match format.get("reference") {
                            Some(Any::Object(reference)) => match reference.get("pageId") {
                                Some(Any::String(page_id)) => Some(page_id.clone()),
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    }))
                }
                _ => {}
            }
        }
        cells.sort();
        (code, cells, references)
    }

    with_view(Direction::Ltr, |app, window, headless_win| {
        let mut doc = DocState::new("source", 94).expect("doc");
        doc.workspace
            .create_page("source", "Source", 1)
            .expect("create page");
        let page = doc.workspace.page_mut("source").expect("page");
        let blocks = [
            (
                "root",
                BlockSpec::Page {
                    title: "Source".into(),
                },
                None,
            ),
            ("note", BlockSpec::Note { xywh: None }, Some("root")),
            (
                "code",
                BlockSpec::Code {
                    text: "return 72".into(),
                    language: Some("rust".into()),
                    caption: String::new(),
                },
                Some("note"),
            ),
            (
                "table",
                BlockSpec::Table {
                    rows: vec![
                        vec!["Alpha".into(), "Beta".into()],
                        vec!["7".into(), "9".into()],
                    ],
                },
                Some("note"),
            ),
            (
                "link",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "see X".into(),
                },
                Some("note"),
            ),
        ];
        for (id, spec, parent) in blocks {
            page.add_block(id, spec, parent, None, 2).expect("block");
        }
        let mut reference = AHashMap::default();
        reference.insert("type".to_string(), Any::String("LinkedPage".into()));
        reference.insert("pageId".to_string(), Any::String("other".into()));
        page.format_text(
            "link",
            "prop:text",
            4,
            1,
            TextAttributes::from([("reference".to_string(), Any::Object(Box::new(reference)))]),
            3,
        )
        .expect("reference");
        let expected = (
            "return 72".to_string(),
            vec!["7", "9", "Alpha", "Beta"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
            vec!["other".to_string()],
        );
        assert_eq!(
            contents(&page.read_page_snapshot().expect("source")),
            expected
        );
        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    view.set_document(doc, cx);
                    view.set_block_selection(
                        vec!["code".into(), "table".into(), "link".into()],
                        false,
                        w,
                        cx,
                    );
                })
                .expect("setup");
        });
        headless_win.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    view.run_create_linked_doc_from_selection(w, cx)
                        .expect("open dialog");
                    view.dispatch_overlay(OverlayEvent::BookmarkApply, w, cx);
                    let source = view.page_snapshot().expect("source").clone();
                    let page_id = source
                        .block("note")
                        .expect("note")
                        .children
                        .iter()
                        .find_map(|block| match &block.content {
                            BlockContent::EmbedLinkedDoc { page_id, .. } => Some(page_id.clone()),
                            _ => None,
                        })
                        .expect("card in place of the moved blocks");
                    let seeded = view
                        .doc_directory()
                        .doc_snapshot(&EditorDocId::new(&page_id))
                        .expect("seeded snapshot");
                    assert_eq!(contents(&seeded), expected);
                })
                .expect("verify");
        });
    });
}

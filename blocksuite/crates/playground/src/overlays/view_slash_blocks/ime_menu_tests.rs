use blocksuite_editor::directory::{
    EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory,
};
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode},
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::{
    AppContext as _, Bounds, EntityInputHandler, Window, WindowBounds, WindowOptions, point, px,
    size,
};
use y_octo::{Any, TextDeltaOp};

use crate::{
    HOME_PAGE_ID, PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
    overlays::{OverlayEvent, tests::Session},
    room_client::DocState,
};

/// A 1280 × 900 view of a page whose note `n` holds `blocks` as `(id, text, parent)`
/// paragraphs (`None` puts the block in the note), and a linked-doc directory with
/// one document titled `Target Spec`.
pub(in crate::overlays) fn open_doc(
    blocks: &[(&str, &str, Option<&str>)],
    extra: impl FnOnce(&mut PageDocSession),
) -> Session {
    let mut state = DocState::new("menu-doc", 71).expect("doc");
    state
        .workspace
        .create_page(HOME_PAGE_ID, "T", 1)
        .expect("page meta");
    let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
    page.add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
        .expect("root");
    page.add_block("n", BlockSpec::Note { xywh: None }, Some("page"), None, 2)
        .expect("note");
    for (index, (id, text, parent)) in blocks.iter().enumerate() {
        page.add_block(
            *id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: (*text).to_string(),
            },
            Some(parent.unwrap_or("n")),
            None,
            3 + index as u64,
        )
        .expect("paragraph");
    }
    extra(page);
    let mut directory = InMemoryDocDirectory::new();
    directory.upsert(EditorDocSummary {
        id: EditorDocId("ref-target".into()),
        title: "Target Spec".into(),
        mode: EditorDocMode::Page,
        updated_at_ms: 100,
    });
    let platform = ui::HeadlessPlatform::new(1280, 900, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).expect("fonts");
    });
    let window = app.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(900.0)),
                ))),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| {
                    let mut view = PlaygroundView::new(cx);
                    view.set_document(state, cx);
                    view.set_doc_directory(Box::new(directory));
                    view
                })
            },
        )
        .expect("window")
    });
    let headless = platform.windows().into_iter().next().expect("headless");
    let session = Session {
        platform,
        app,
        window,
        headless,
    };
    session.frame();
    session.platform.run_until_parked();
    session
}

pub(in crate::overlays) fn with<R>(
    session: &Session,
    f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut ui::Context<PlaygroundView>) -> R,
) -> R {
    session
        .app
        .update(|cx| session.window.update(cx, f).expect("update view"))
}

pub(in crate::overlays) fn select(session: &Session, anchor: (&str, u64), focus: (&str, u64)) {
    with(session, |view, window, cx| {
        view.select_document_range(
            DocumentSelection {
                anchor: DocPoint::new(anchor.0, anchor.1),
                focus: DocPoint::new(focus.0, focus.1),
            },
            window,
            cx,
        );
    });
    session.frame();
}

/// Committed plain text of a block, or `None` when the block is gone.
pub(in crate::overlays) fn plain(session: &Session, id: &str) -> Option<String> {
    session.view(|view, _| {
        view.page_snapshot()?.block(id)?;
        view.page()?
            .read_editable_text(id)
            .ok()
            .map(|(rich, _)| rich.plain)
    })
}

pub(in crate::overlays) fn children(session: &Session, id: &str) -> Vec<String> {
    session.view(|view, _| {
        view.page_snapshot()
            .and_then(|snapshot| snapshot.block(id))
            .map(|node| node.children.iter().map(|c| c.id.clone()).collect())
            .unwrap_or_default()
    })
}

pub(in crate::overlays) fn node(session: &Session, id: &str) -> Option<BlockNode> {
    session.view(|view, _| view.page_snapshot()?.block(id).cloned())
}

fn type_text(session: &Session, text: &str) {
    with(session, |view, window, cx| {
        view.replace_text_in_range(None, text, window, cx);
    });
    session.frame();
}

fn compose(session: &Session, text: &str) {
    with(session, |view, window, cx| {
        view.replace_and_mark_text_in_range(None, text, None, window, cx);
    });
    session.frame();
}

fn reference_page(session: &Session, id: &str) -> Option<String> {
    session.view(|view, _| {
        let (rich, _) = view.page()?.read_editable_text(id).ok()?;
        rich.delta.iter().find_map(|op| match op {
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
        })
    })
}

#[test]
fn typed_slash_filters_on_composition_and_writes_no_composed_text() {
    let session = open_doc(&[("p", "tail", None)], |_| {});

    // A composition of `/` itself is not a trigger.
    select(&session, ("p", 0), ("p", 0));
    compose(&session, "/");
    assert!(session.view(|view, _| view.overlays().slash_menu().is_none()));
    compose(&session, "");
    assert_eq!(plain(&session, "p").as_deref(), Some("tail"));

    // A committed `/` opens the menu; the composition after it filters the menu.
    type_text(&session, "/");
    compose(&session, "head");
    let menu = session
        .view(|view, _| view.overlays().slash_menu().cloned())
        .expect("slash menu");
    assert_eq!((menu.query.as_str(), menu.utf16_offset), ("head", 0));
    assert_eq!(plain(&session, "p").as_deref(), Some("/tail"));
    let snapshot = session.settle();
    assert!(snapshot.elements.contains_key("overlay.slash_menu.item.h1"));
    assert!(
        !snapshot
            .elements
            .contains_key("overlay.slash_menu.item.quote")
    );

    // A click on a row removes only the committed `/` and drops the composition.
    session.click(&snapshot, "overlay.slash_menu.item.h1");
    session.frame();
    assert!(matches!(
        node(&session, "p").map(|n| n.content),
        Some(BlockContent::Paragraph {
            kind: ParagraphType::H1,
            ..
        })
    ));
    assert_eq!(plain(&session, "p").as_deref(), Some("tail"));
    assert!(session.view(|view, _| !view.editor.composing()));
    let written = session.written();
    with(&session, |view, window, cx| {
        view.commit_active_preedit(window, cx)
    });
    assert_eq!(session.written(), written);
    assert_eq!(plain(&session, "p").as_deref(), Some("tail"));
}

#[test]
fn typed_at_filters_on_composition_and_inserts_a_clean_chip_in_text_and_table_cells() {
    let session = open_doc(&[("p", "tail", None)], |page| {
        page.add_block(
            "tbl",
            BlockSpec::Table {
                rows: vec![vec!["tail".into()]],
            },
            Some("n"),
            None,
            10,
        )
        .expect("table");
    });

    // Paragraph text.
    select(&session, ("p", 0), ("p", 0));
    type_text(&session, "@");
    compose(&session, "tar");
    let menu = session
        .view(|view, _| view.overlays().linked_doc_menu().cloned())
        .expect("linked-doc menu");
    assert_eq!(menu.query, "tar");
    assert_eq!(menu.results.items[0].doc.id.0, "ref-target");
    assert_eq!(plain(&session, "p").as_deref(), Some("@tail"));
    session.overlay(OverlayEvent::LinkedDocSelect(0));
    assert_eq!(plain(&session, "p").as_deref(), Some(" tail"));
    assert_eq!(reference_page(&session, "p").as_deref(), Some("ref-target"));
    assert!(session.view(|view, _| !view.editor.composing()));
    let written = session.written();
    with(&session, |view, window, cx| {
        view.commit_active_preedit(window, cx)
    });
    assert_eq!(session.written(), written);

    // Table cell text.
    let (row, column) = session.view(|view, _| {
        let Some(BlockContent::Table(table)) = view
            .page_snapshot()
            .and_then(|s| s.block("tbl"))
            .map(|b| b.content.clone())
        else {
            panic!("table");
        };
        (
            table.rows[0].row_id.clone(),
            table.columns[0].column_id.clone(),
        )
    });
    let cell_text = || {
        session.view(|view, _| {
            let Some(BlockContent::Table(table)) = view
                .page_snapshot()
                .and_then(|s| s.block("tbl"))
                .map(|b| b.content.clone())
            else {
                panic!("table");
            };
            let cell = &table.cells[&(row.clone(), column.clone())];
            let reference = cell.text.delta.iter().any(|op| {
                matches!(op, TextDeltaOp::Insert { format: Some(f), .. }
                    if f.contains_key("reference"))
            });
            (cell.text.plain.clone(), reference)
        })
    };
    with(&session, |view, window, cx| {
        view.focus_table_cell("tbl".into(), row.clone(), column.clone(), None, window, cx);
        view.table_cell_input(window, cx, |cell| cell.input.select(0..0));
    });
    type_text(&session, "@");
    compose(&session, "tar");
    let menu = session
        .view(|view, _| view.overlays().linked_doc_menu().cloned())
        .expect("table cell linked-doc menu");
    assert_eq!(
        (menu.query.as_str(), menu.table_cell.is_some()),
        ("tar", true)
    );
    assert_eq!(cell_text(), ("@tail".to_string(), false));
    session.overlay(OverlayEvent::LinkedDocSelect(0));
    assert_eq!(cell_text(), (" tail".to_string(), true));
    assert!(session.view(|view, _| {
        view.active_table_cell()
            .is_some_and(|cell| !cell.input.composing() && cell.input.text == " tail")
    }));
    let written = session.written();
    with(&session, |view, window, cx| {
        view.finish_inline_targets(
            super::InlineTargetEnd::CommitPreedit,
            Some(window),
            Some(cx),
        );
    });
    assert_eq!(session.written(), written);
    assert_eq!(cell_text(), (" tail".to_string(), true));
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Surface {
    Slash,
    At,
    CellAt,
}

/// A page with paragraph `p` and a one-cell table `tbl`, both `"尾😀"`, with the caret at
/// the start of the text of `surface`.
fn open_surface(surface: Surface) -> Session {
    let session = open_doc(&[("p", "尾😀", None)], |page| {
        page.add_block(
            "tbl",
            BlockSpec::Table {
                rows: vec![vec!["尾😀".into()]],
            },
            Some("n"),
            None,
            10,
        )
        .expect("table");
    });
    with(&session, |view, _, _| {
        let mut directory = InMemoryDocDirectory::new();
        directory.upsert(EditorDocSummary {
            id: EditorDocId("ref-daily".into()),
            title: "日报".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 100,
        });
        view.set_doc_directory(Box::new(directory));
    });
    if surface == Surface::CellAt {
        let (row, column) = cell_ids(&session);
        with(&session, |view, window, cx| {
            view.focus_table_cell("tbl".into(), row, column, None, window, cx);
            view.table_cell_input(window, cx, |cell| cell.input.select(0..0));
        });
    } else {
        select(&session, ("p", 0), ("p", 0));
    }
    session
}

fn cell_ids(session: &Session) -> (String, String) {
    session.view(
        |view, _| match view.page_snapshot().and_then(|s| s.block("tbl")) {
            Some(BlockNode {
                content: BlockContent::Table(table),
                ..
            }) => (
                table.rows[0].row_id.clone(),
                table.columns[0].column_id.clone(),
            ),
            _ => panic!("table"),
        },
    )
}

/// The committed text of `surface` and the page of its first inline reference.
fn committed(session: &Session, surface: Surface) -> (String, Option<String>) {
    let rich = session.view(|view, _| {
        if surface != Surface::CellAt {
            return view.page()?.read_editable_text("p").ok().map(|(r, _)| r);
        }
        let BlockContent::Table(table) = &view.page_snapshot()?.block("tbl")?.content else {
            return None;
        };
        table.cells.values().next().map(|cell| cell.text.clone())
    });
    let rich = rich.expect("committed text");
    let page = rich.delta.iter().find_map(|op| match op {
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
    });
    (rich.plain, page)
}

fn menu_query(session: &Session, surface: Surface) -> Option<String> {
    session.view(|view, _| match surface {
        Surface::Slash => view.overlays().slash_menu().map(|m| m.query.clone()),
        _ => view.overlays().linked_doc_menu().map(|m| m.query.clone()),
    })
}

fn composing(session: &Session, surface: Surface) -> bool {
    session.view(|view, _| match surface {
        Surface::CellAt => view
            .active_table_cell()
            .is_some_and(|cell| cell.input.composing()),
        _ => view.editor.composing(),
    })
}

fn compose_over(session: &Session, range: std::ops::Range<usize>, text: &str) {
    with(session, |view, window, cx| {
        view.replace_and_mark_text_in_range(Some(range), text, None, window, cx);
    });
    session.frame();
}

const RECOMPOSED_MENUS: [(Surface, &str, &str, &str); 3] = [
    (Surface::Slash, "/", "head", "quote"),
    (Surface::At, "@", "tar", "日报"),
    (Surface::CellAt, "@", "tar", "日报"),
];

fn type_before_recomposition(
    session: &Session,
    surface: Surface,
    trigger: &str,
    text: &str,
    caret: usize,
) {
    type_text(session, trigger);
    type_text(session, text);
    // The platform can replace a range before it reports a change to the
    // committed selection. Keep the original menu open for this input event.
    with(session, |view, window, cx| {
        if surface == Surface::CellAt {
            view.table_cell_input(window, cx, |cell| cell.input.select(caret..caret));
        } else {
            view.editor.selection =
                Some(DocumentSelection::caret(DocPoint::new("p", caret as u64)));
        }
    });
}

#[test]
fn mention_invite_cleans_only_the_committed_query_during_ime() {
    for surface in [Surface::At, Surface::CellAt] {
        for (typed, range, caret) in [("Z", 1..1, 1), ("abcZ", 1..4, 5)] {
            let session = open_surface(surface);
            let opens = std::rc::Rc::new(std::cell::Cell::new(0));
            with(&session, |view, _, _| {
                view.set_doc_directory(crate::mention_members_tests::invite_test_directory());
                let opens = opens.clone();
                view.set_invite_members_handler(move |request, window, app| {
                    let opens = opens.clone();
                    window.defer(app, move |window, app| {
                        request
                            .source
                            .clone()
                            .update(app, |view, cx| {
                                if view.complete_invite_members(request, window, cx) {
                                    opens.set(opens.get() + 1);
                                }
                            })
                            .unwrap();
                    });
                });
                view.set_mention_inserted_handler(Some(Box::new(|_, _, _| {
                    panic!("invite inserted a mention")
                })));
            });
            type_before_recomposition(&session, surface, "@", typed, caret);
            compose_over(&session, range, "日报");
            assert_eq!(menu_query(&session, surface).as_deref(), Some("日报"));
            let before = format!("@{typed}尾😀");
            assert_eq!(committed(&session, surface), (before.clone(), None));
            let snapshot = session.settle();
            session.click(&snapshot, "overlay.linked_doc_menu.item.invite_members");
            session.frame();
            assert_eq!(opens.get(), 1);
            assert_eq!(committed(&session, surface), ("Z尾😀".into(), None));
            assert!(!composing(&session, surface));
            let written = session.written();
            with(&session, |view, window, cx| {
                view.commit_active_preedit(window, cx);
                view.finish_inline_targets(
                    super::InlineTargetEnd::CommitPreedit,
                    Some(window),
                    Some(cx),
                );
            });
            assert_eq!(session.written(), written);
            session.undo();
            assert_eq!(committed(&session, surface), (before, None));
        }
    }
}

#[test]
fn a_recomposed_query_filters_the_menu_and_its_item_preserves_the_suffix() {
    let mut failures = Vec::new();
    for (surface, trigger, original, recomposed) in RECOMPOSED_MENUS {
        for (typed, end, caret, suffix) in [
            (original, 1 + original.len(), 1 + original.len(), "尾😀"),
            ("abcZ", 4, 5, "Z尾😀"),
            ("abcZ", 4, 1, "Z尾😀"),
            ("abcZ", 4, 0, "Z尾😀"),
        ] {
            let session = open_surface(surface);
            type_before_recomposition(&session, surface, trigger, typed, caret);
            let before_write = session.written();
            compose_over(&session, 1..end, recomposed);
            let query = menu_query(&session, surface);
            if query.as_deref() != Some(recomposed) {
                failures.push((surface, caret, query));
                continue;
            }
            let before = format!("{trigger}{typed}尾😀");
            assert_eq!(committed(&session, surface).0, before, "{surface:?}");
            assert_eq!(session.written(), before_write, "{surface:?}");

            let snapshot = session.settle();
            let item = if surface == Surface::Slash {
                "overlay.slash_menu.item.quote"
            } else {
                "overlay.linked_doc_menu.item.0"
            };
            session.click(&snapshot, item);
            session.frame();
            let (text, page) = committed(&session, surface);
            if surface == Surface::Slash {
                assert_eq!(text, suffix);
                assert!(matches!(
                    node(&session, "p").map(|n| n.content),
                    Some(BlockContent::Paragraph {
                        kind: ParagraphType::Quote,
                        ..
                    })
                ));
            } else {
                assert_eq!(text, format!(" {suffix}"), "{surface:?}");
                assert_eq!(page.as_deref(), Some("ref-daily"), "{surface:?}");
            }
            assert!(!composing(&session, surface), "{surface:?}");
            let written = session.written();
            assert_ne!(written, before_write, "{surface:?}");
            with(&session, |view, window, cx| {
                view.commit_active_preedit(window, cx);
                view.finish_inline_targets(
                    super::InlineTargetEnd::CommitPreedit,
                    Some(window),
                    Some(cx),
                );
            });
            assert_eq!(session.written(), written, "{surface:?}");
            session.undo();
            assert_eq!(committed(&session, surface), (before, None), "{surface:?}");
        }

        // A composition that replaces the trigger itself closes the menu.
        let session = open_surface(surface);
        type_text(&session, trigger);
        type_text(&session, original);
        compose_over(&session, 0..1 + original.len(), recomposed);
        assert_eq!(menu_query(&session, surface), None, "{surface:?}");
    }
    assert!(failures.is_empty(), "query changed or closed: {failures:?}");
}

#[test]
fn committing_a_recomposed_query_keeps_the_menu_open_at_the_end_of_the_query() {
    for (surface, trigger, _, recomposed) in RECOMPOSED_MENUS {
        let session = open_surface(surface);
        type_before_recomposition(&session, surface, trigger, "abcZ", 5);
        compose_over(&session, 1..4, recomposed);
        let caret = 1 + recomposed.encode_utf16().count();
        let selection = |session| {
            with(session, |view, window, cx| {
                view.selected_text_range(false, window, cx).map(|s| s.range)
            })
        };
        assert_eq!(selection(&session), Some(caret..caret), "{surface:?}");

        type_text(&session, recomposed);
        assert!(!composing(&session, surface), "{surface:?}");
        assert_eq!(selection(&session), Some(caret..caret), "{surface:?}");
        assert_eq!(
            committed(&session, surface),
            (format!("{trigger}{recomposed}Z尾😀"), None),
            "{surface:?}"
        );
        assert_eq!(
            menu_query(&session, surface).as_deref(),
            Some(recomposed),
            "{surface:?}"
        );
    }
}

#[test]
fn an_empty_commit_cancels_the_composition_and_restores_the_committed_query() {
    for (surface, trigger) in [
        (Surface::Slash, "/"),
        (Surface::At, "@"),
        (Surface::CellAt, "@"),
    ] {
        let session = open_surface(surface);
        type_text(&session, trigger);
        compose(&session, "ta");
        assert_eq!(
            menu_query(&session, surface).as_deref(),
            Some("ta"),
            "{surface:?}"
        );
        let written = session.written();
        with(&session, |view, window, cx| {
            view.replace_text_in_range(None, "", window, cx);
            view.unmark_text(window, cx);
        });
        session.frame();
        assert_eq!(
            menu_query(&session, surface).as_deref(),
            Some(""),
            "{surface:?}"
        );
        assert!(!composing(&session, surface), "{surface:?}");
        assert_eq!(session.written(), written, "{surface:?}");
        assert_eq!(
            committed(&session, surface).0,
            format!("{trigger}尾😀"),
            "{surface:?}"
        );
    }
}

#[test]
fn batch_typed_slash_group_matches_surface_ref_group_and_inserts_block() {
    use blocksuite_playground_doc::schema::SurfaceElementSpec;

    let open_with_group = || {
        let session = open_doc(&[("p", "", None)], |page| {
            page.add_block("surface", BlockSpec::Surface, Some("page"), None, 10)
                .expect("surface");
            page.add_block(
                "frame-1",
                BlockSpec::Frame {
                    title: "Frame 1".into(),
                    xywh: Some("[0,0,400,300]".into()),
                    presentation_index: Some("a0".into()),
                },
                Some("surface"),
                None,
                11,
            )
            .expect("frame");
            page.add_surface_element(
                "surface",
                "group-rw",
                "a1",
                SurfaceElementSpec::Group {
                    seed: 7,
                    title: "Research workflow".into(),
                    children: Vec::new(),
                },
                12,
            )
            .expect("group");
        });
        select(&session, ("p", 0), ("p", 0));
        session
    };

    for query in ["/group", "/research", "/group "] {
        let session = open_with_group();
        type_text(&session, query);
        let menu = with(&session, |view, _, _| view.overlays.slash_menu().cloned());
        let expected_query = &query[1..];
        let Some(menu) = menu else {
            panic!("batch-inserted `{query}` must keep slash menu open for live surface group");
        };
        assert_eq!(menu.query, expected_query, "query={query}");
        let has_group_ref = menu
            .context
            .surface_refs
            .iter()
            .any(|sr| sr.reference == "group-rw" && sr.title == "Group: Research workflow");
        assert!(
            has_group_ref,
            "slash context for `{query}` must include Group: Research workflow, got {:?}",
            menu.context.surface_refs
        );
        let frame = session.frame();
        let has_group_row = frame.elements.values().any(|el| {
            el.id.starts_with("overlay.slash_menu.item.")
                && el.text.as_deref() == Some("Group: Research workflow")
        });
        assert!(
            has_group_row,
            "slash menu for `{query}` must render Group: Research workflow row"
        );
    }

    // Confirm selecting the matched `/group` item inserts the `affine:surface-ref` block.
    let session = open_with_group();
    type_text(&session, "/group");
    session
        .headless
        .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
            keystroke: ui::Keystroke {
                modifiers: ui::Modifiers::default(),
                key: "enter".into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }));
    session.platform.run_until_parked();
    session.frame();
    let inserted = with(&session, |view, _, _| {
        let snap = view.page_snapshot().expect("snapshot");
        let note = snap.block("n").expect("note");
        note.children.iter().find_map(|child| match &child.content {
            BlockContent::SurfaceRef {
                reference,
                ref_flavour,
                ..
            } => Some((reference.clone(), ref_flavour.clone())),
            _ => None,
        })
    });
    assert_eq!(
        inserted,
        Some(("group-rw".into(), "group".into())),
        "executing `/group` must insert the Group surface-ref block"
    );
}

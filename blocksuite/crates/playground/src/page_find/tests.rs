use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::{EntityInputHandler, KeyDownEvent, Keystroke, Modifiers};

use crate::{
    DocPanelTab, DocState, HOME_PAGE_ID, PlaygroundOptions,
    editor_session::{DocPoint, DocumentSelection},
    tests::{Session, open},
};

#[test]
fn page_find_prefills_navigates_refreshes_and_restores_focus_in_readonly_page() {
    let session = open(
        1280,
        800,
        PlaygroundOptions {
            page_readonly: true,
            ..Default::default()
        },
    );
    session.frame();
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.select_document_range(
                    DocumentSelection {
                        anchor: DocPoint::new("showcase-intro", 5),
                        focus: DocPoint::new("showcase-intro", 9),
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
    });
    let check_focus = |find: bool| {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    assert_eq!(view.page_find_has_focus(window, cx), find);
                    assert_eq!(view.editor_focus.is_focused(window), !find);
                })
                .unwrap();
        });
    };

    assert!(key(
        &session,
        "f",
        Modifiers {
            control: true,
            ..Default::default()
        }
    ));
    let (first, _) = session.frame();
    assert_eq!(
        first.elements["overlay.page_find.query"].text.as_deref(),
        Some("page")
    );
    assert!(first.elements.contains_key("page.find.current.0.0"));
    check_focus(true);

    assert!(key(&session, "enter", Modifiers::default()));
    let (second, _) = session.frame();
    assert!(second.elements.contains_key("page.find.current.1.0"));
    assert!(key(
        &session,
        "enter",
        Modifiers {
            shift: true,
            ..Default::default()
        }
    ));
    let (previous, _) = session.frame();
    assert!(previous.elements.contains_key("page.find.current.0.0"));

    session.view(|view, cx| {
        let page = view.page().unwrap();
        let mut peer = PageDocSession::new(view.page_id.as_deref().unwrap(), 7201).unwrap();
        peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        let update = peer
            .insert_text("showcase-intro", "prop:text", 0, "page ", 1_000)
            .unwrap()
            .unwrap()
            .update;
        view.page_mut()
            .unwrap()
            .apply_remote_update_v1(&update)
            .unwrap();
        view.refresh_document();
        cx.notify();
    });
    let (updated, _) = session.frame();
    let total = |frame: &ui::FrameSnapshot| {
        frame.elements["overlay.page_find.count"]
            .text
            .as_deref()
            .unwrap()
            .split_once(" / ")
            .unwrap()
            .1
            .parse::<usize>()
            .unwrap()
    };
    assert_eq!(total(&updated), total(&first) + 1);

    let revision = session.view(|view, _| view.doc_rev);
    assert!(key(&session, "z", Modifiers::default()));
    let (empty, _) = session.frame();
    assert_eq!(
        empty.elements["overlay.page_find.query"].text.as_deref(),
        Some("z")
    );
    assert_eq!(session.view(|view, _| view.doc_rev), revision);

    assert!(key(&session, "escape", Modifiers::default()));
    let (closed, _) = session.frame();
    assert!(
        !closed
            .elements
            .keys()
            .any(|id| id.starts_with("page.find.") || id.starts_with("overlay.page_find"))
    );
    check_focus(false);
    session.view(|view, _| assert!(view.page_readonly()));
}

fn key(session: &Session, key: &str, modifiers: Modifiers) -> bool {
    session.app.update(|cx| {
        ui::AnyWindowHandle::from(session.window)
            .update(cx, |_, window, cx| {
                window.dispatch_keystroke(
                    Keystroke {
                        key: key.into(),
                        key_char: None,
                        modifiers,
                    },
                    cx,
                )
            })
            .unwrap()
    })
}

fn find_shortcut(session: &Session) {
    assert!(key(
        session,
        "f",
        Modifiers {
            control: true,
            ..Default::default()
        }
    ));
    session.frame();
}

fn set_query(session: &Session, query: &str) {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                let input = view.page_find.as_ref().unwrap().input.clone();
                input.update(cx, |input, cx| {
                    let end = input.query().encode_utf16().count();
                    input.replace_text_in_range(Some(0..end), query, window, cx);
                });
            })
            .unwrap();
    });
}

fn fixture(line_count: usize) -> DocState {
    let mut state = DocState::new("page-find-tests", 41).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Find fixture", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Find fixture".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    for i in 0..line_count {
        page.add_block(
            &format!("line-{i}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: if i == 0 {
                    "first marker".into()
                } else {
                    format!("body line {i}")
                },
            },
            Some("note"),
            None,
            (3 + i) as u64,
        )
        .unwrap();
    }
    page.add_block(
        "table",
        BlockSpec::Table {
            rows: vec![vec!["cell marker".into(), "other".into()]],
        },
        Some("note"),
        None,
        (3 + line_count) as u64,
    )
    .unwrap();
    state
}

#[test]
fn passive_find_updates_keep_the_reading_position() {
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|view, cx| view.set_document(fixture(60), cx));
    session.frame();
    find_shortcut(&session);
    set_query(&session, "first marker");
    assert_eq!(
        session.frame().0.elements["overlay.page_find.count"]
            .text
            .as_deref(),
        Some("1 / 1")
    );
    session.view(|view, cx| assert!(view.scroll_to_block("line-42", cx)));
    session.frame();
    let before = session.view(|view, _| view.scroll_offset());
    assert!(before > 800.0);

    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.select_document_range(
                    DocumentSelection::caret(DocPoint::new("line-43", 0)),
                    window,
                    cx,
                );
                view.replace_text_in_range(None, "Edit ", window, cx);
            })
            .unwrap();
    });
    session.frame();
    session.view(|view, _| {
        assert_eq!(view.scroll_offset(), before);
        assert!(view.page_find.as_ref().unwrap().scroll.is_none());
        assert_eq!(view.block_text("line-43"), Some("Edit body line 43"));
    });

    session.view(|view, cx| {
        let mut peer = PageDocSession::new(HOME_PAGE_ID, 42).unwrap();
        peer.apply_remote_update_v1(&view.page().unwrap().encode_update_v1().unwrap())
            .unwrap();
        let update = peer
            .insert_text("line-44", "prop:text", 0, "first marker ", 2_000)
            .unwrap()
            .unwrap()
            .update;
        view.page_mut()
            .unwrap()
            .apply_remote_update_v1(&update)
            .unwrap();
        view.refresh_document();
        cx.notify();
    });
    let (frame, _) = session.frame();
    assert_eq!(
        frame.elements["overlay.page_find.count"].text.as_deref(),
        Some("1 / 2")
    );
    session.view(|view, _| {
        assert_eq!(view.scroll_offset(), before);
        assert!(view.page_find.as_ref().unwrap().scroll.is_none());
    });
}

#[test]
fn reopening_find_selects_the_query_and_cancels_preedit_on_blur() {
    let session = open(1280, 800, PlaygroundOptions::default());
    session.frame();
    find_shortcut(&session);
    set_query(&session, "page");
    let selected = || {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    let input = view.page_find.as_ref().unwrap().input.clone();
                    input.update(cx, |input, cx| {
                        let selection = input.selected_text_range(false, window, cx).unwrap().range;
                        (
                            input.query().to_owned(),
                            selection,
                            input.marked_text_range(window, cx),
                        )
                    })
                })
                .unwrap()
        })
    };
    find_shortcut(&session);
    assert_eq!(selected(), ("page".into(), 0..4, None));

    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                let input = view.page_find.as_ref().unwrap().input.clone();
                input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(None, "候補", Some(2..2), window, cx);
                });
            })
            .unwrap();
    });
    session.frame();
    assert!(selected().2.is_some());

    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.select_document_range(
                    DocumentSelection {
                        anchor: DocPoint::new("showcase-intro", 0),
                        focus: DocPoint::new("showcase-intro", 4),
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
    });
    session.frame();
    assert_eq!(selected(), ("page".into(), 0..4, None));
    find_shortcut(&session);
    assert_eq!(selected(), ("This".into(), 0..4, None));
}

#[test]
fn escape_closes_the_doc_panel_before_find_and_claims_the_next_escape() {
    let session = open(1280, 800, PlaygroundOptions::default());
    session.frame();
    find_shortcut(&session);
    session.view(|view, cx| view.set_doc_panel_tab(Some(DocPanelTab::Outline), cx));
    session.frame();
    assert!(key(&session, "escape", Modifiers::default()));
    session.view(|view, _| {
        assert!(view.doc_panel_tab().is_none());
        assert!(view.page_find.is_some());
    });
    session.frame();
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                let event = KeyDownEvent {
                    keystroke: Keystroke {
                        key: "escape".into(),
                        key_char: None,
                        modifiers: Modifiers::default(),
                    },
                    is_held: false,
                    prefer_character_input: false,
                };
                assert!(view.dismiss_transient_on_escape(&event, window, cx));
                assert!(view.editor_input_is_focused(window));
                assert!(view.page_find.is_none());
                assert!(!view.dismiss_transient_on_escape(&event, window, cx));
            })
            .unwrap();
    });
}

#[test]
fn table_find_paints_in_cell_bounds_and_never_spans_cells() {
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|view, cx| view.set_document(fixture(1), cx));
    session.frame();
    find_shortcut(&session);
    set_query(&session, "cell marker");
    let (frame, _) = session.frame();
    assert_eq!(
        frame.elements["overlay.page_find.count"].text.as_deref(),
        Some("1 / 1")
    );
    let hit = frame.elements["page.find.current.0.0"].bounds;
    let cell = frame.elements["page.block.table.cell.row-0.col-0"].bounds;
    assert!(hit.x > cell.x && hit.right() < cell.right());
    assert!(hit.y > cell.y && hit.bottom() < cell.bottom());

    set_query(&session, "markerother");
    let (frame, _) = session.frame();
    assert_eq!(
        frame.elements["overlay.page_find.count"].text.as_deref(),
        Some("0 / 0")
    );
    assert!(!frame.elements.keys().any(|id| id.starts_with("page.find.")));
}

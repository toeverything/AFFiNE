use super::controls_tests::{cell_point, open_table, table_data};
use crate::{HOME_PAGE_ID, PlaygroundOptions, room_client::DocState};

fn toolbar_table(options: PlaygroundOptions) -> super::Session {
    let session = open_table(900, 540, options);
    let seed = session.view(|view, cx| {
        view.edit_document(cx, |state| {
            let source = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            source
                .splice_table_cell_text("table", "row-0", "col-1", 0, 6, "B🧭", 5)
                .unwrap();
            source.encode_update_v1().unwrap()
        })
    });
    let mut state = DocState::new("table-toolbar", 43).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Simple table", 1)
        .unwrap();
    state
        .workspace
        .ensure_page(HOME_PAGE_ID)
        .unwrap()
        .apply_remote_update_v1(&seed)
        .unwrap();
    session.view(|v, cx| v.set_document(state, cx));
    session.settle();
    session
}

#[test]
fn table_tab_moves_in_row_order_and_leaves_non_cell_tab_to_the_host() {
    use ui::{KeyDownEvent, Keystroke, Modifiers};

    for page_readonly in [false, true] {
        let s = toolbar_table(PlaygroundOptions {
            page_readonly,
            ..Default::default()
        });
        let before = s.written();
        s.app.update(|cx| {
            s.window
                .update(cx, |v, window, cx| {
                    v.focus_table_cell(
                        "table".into(),
                        "row-0".into(),
                        "col-0".into(),
                        None,
                        window,
                        cx,
                    );
                    for (shift, row, col) in [
                        (true, "row-0", "col-0"),
                        (false, "row-0", "col-1"),
                        (false, "row-1", "col-0"),
                        (false, "row-1", "col-1"),
                        (false, "row-1", "col-1"),
                        (true, "row-1", "col-0"),
                        (true, "row-0", "col-1"),
                        (true, "row-0", "col-0"),
                    ] {
                        let event = KeyDownEvent {
                            keystroke: Keystroke {
                                key: "tab".into(),
                                key_char: None,
                                modifiers: Modifiers {
                                    shift,
                                    ..Default::default()
                                },
                            },
                            is_held: false,
                            prefer_character_input: false,
                        };
                        assert!(v.table_cell_key_down(&event, window, cx));
                        let cell = v.active_table_cell().unwrap();
                        assert_eq!((cell.row_id.as_str(), cell.column_id.as_str()), (row, col));
                        if !(shift
                            && row == "row-0"
                            && col == "col-0"
                            && cell.input.selection.start == 0)
                        {
                            let end = cell.input.text().encode_utf16().count();
                            assert_eq!(cell.input.selection, end..end);
                        }
                    }
                    for modifiers in [
                        Modifiers {
                            control: true,
                            ..Default::default()
                        },
                        Modifiers {
                            platform: true,
                            ..Default::default()
                        },
                        Modifiers {
                            alt: true,
                            ..Default::default()
                        },
                    ] {
                        let event = KeyDownEvent {
                            keystroke: Keystroke {
                                key: "tab".into(),
                                key_char: None,
                                modifiers,
                            },
                            is_held: false,
                            prefer_character_input: false,
                        };
                        assert!(!v.table_cell_key_down(&event, window, cx));
                    }
                    let plain = KeyDownEvent {
                        keystroke: Keystroke {
                            key: "tab".into(),
                            key_char: None,
                            modifiers: Modifiers::default(),
                        },
                        is_held: false,
                        prefer_character_input: false,
                    };
                    v.table_cell.as_mut().unwrap().input.mark(None, "候", None);
                    assert!(!v.table_cell_key_down(&plain, window, cx));
                    let cell = v.table_cell.as_mut().unwrap();
                    cell.input.cancel_preedit();
                    cell.select_area((0, 0), (1, 1));
                    assert!(!v.table_cell_key_down(&plain, window, cx));
                })
                .unwrap()
        });
        assert_eq!(s.written(), before);
        assert!(s.view(|v, _| !v.page().unwrap().can_undo()));
    }
}

#[test]
fn table_inline_toolbar_marks_and_link_undo_and_remote_link_guard() {
    use super::{FormatAction, HighlightColor, OverlayEvent};
    use blocksuite_playground_doc::session::PageDocSession;
    use ui::EntityInputHandler;
    use y_octo::{Any, TextAttributes, TextDeltaOp};

    const URL_A: &str = "https://example.com/a";
    const URL_B: &str = "https://example.com/b";
    let s = toolbar_table(PlaygroundOptions::default());
    let text = || {
        table_data(&s).cells[&("row-0".into(), "col-0".into())]
            .text
            .clone()
    };
    let mark = |key: &str| {
        text().delta.iter().find_map(|op| match op {
            TextDeltaOp::Insert {
                format: Some(attrs),
                ..
            } => attrs.get(key).cloned(),
            _ => None,
        })
    };
    let select = || {
        let (x, y) = cell_point(&s, 0, 60.0, 18.0);
        s.press(x, y, 3);
        s.release(x, y);
        s.view(|v, _| v.table_cell.as_mut().unwrap().input.select_all());
        s.settle();
    };
    let input = |range, value: &str| {
        s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(range, value, w, cx);
                })
                .unwrap()
        })
    };

    select();
    s.click(&s.settle(), "overlay.format_toolbar.bold");
    assert_eq!(mark("bold"), Some(Any::True));
    s.undo();
    assert_eq!(mark("bold"), None);
    select();
    s.click(&s.settle(), "overlay.format_toolbar.highlight");
    s.overlay(OverlayEvent::FormatBgColor(HighlightColor::Yellow));
    assert!(mark("background").is_some());
    s.undo();
    assert_eq!(mark("background"), None);

    select();
    s.click(&s.settle(), "overlay.format_toolbar.link");
    // Text without a link opens the one-field `create` template: the text stays.
    input(None, URL_A);
    s.overlay(OverlayEvent::LinkApply);
    assert_eq!(text().plain, "Item");
    assert_eq!(mark("link"), Some(Any::String(URL_A.into())));
    s.undo();
    assert_eq!(text().plain, "Item");
    assert_eq!(mark("link"), None);

    let baseline = s.view(|v, _| v.page().unwrap().encode_update_v1().unwrap());
    let mut peer = PageDocSession::new(HOME_PAGE_ID, 4242).unwrap();
    peer.apply_remote_update_v1(&baseline).unwrap();
    let mut set_peer_url = |url: &str, now| {
        let commit = peer
            .apply_table_cell_text_delta(
                "table",
                "row-0",
                "col-0",
                &[TextDeltaOp::Retain {
                    retain: 4,
                    format: Some(TextAttributes::from([(
                        "link".into(),
                        Any::String(url.into()),
                    )])),
                }],
                now,
            )
            .unwrap()
            .unwrap();
        s.view(|v, cx| {
            v.edit_document(cx, |state| {
                state
                    .workspace
                    .page_mut(HOME_PAGE_ID)
                    .unwrap()
                    .apply_remote_update_v1(&commit.update)
                    .unwrap();
            })
        });
    };
    set_peer_url(URL_A, 100);
    select();
    s.overlay(OverlayEvent::Format(FormatAction::Link));
    assert_eq!(
        s.view(|v, _| v.overlays.active_text_field().unwrap().text()),
        URL_A
    );
    set_peer_url(URL_B, 101);
    s.settle();
    assert_eq!(
        s.view(|v, _| v.overlays.active_text_field().unwrap().text()),
        URL_A,
    );
    let before_remove = s.written();
    assert!(s.view(|v, _| !v.page().unwrap().can_undo()));
    s.overlay(OverlayEvent::LinkRemove);
    assert_eq!(mark("link"), Some(Any::String(URL_B.into())));
    assert_eq!(s.written(), before_remove);
    assert!(s.view(|v, _| !v.page().unwrap().can_undo()));
}

#[test]
fn table_link_apply_rejects_a_new_partial_remote_link_and_accepts_unchanged_mixed_links() {
    use super::{FormatAction, OverlayEvent, link_spans_in_range};
    use blocksuite_playground_doc::session::PageDocSession;
    use ui::EntityInputHandler;
    use y_octo::{Any, TextAttributes, TextDeltaOp};

    const LOCAL: &str = "https://example.com/a";
    const PEER: &str = "https://example.com/b";
    for peer_changes_after_open in [true, false] {
        let s = toolbar_table(PlaygroundOptions::default());
        let baseline = s.view(|v, _| v.page().unwrap().encode_update_v1().unwrap());
        let mut peer = PageDocSession::new(HOME_PAGE_ID, 4242).unwrap();
        peer.apply_remote_update_v1(&baseline).unwrap();
        let update = peer
            .apply_table_cell_text_delta(
                "table",
                "row-0",
                "col-0",
                &[TextDeltaOp::Retain {
                    retain: 2,
                    format: Some(TextAttributes::from([(
                        "link".into(),
                        Any::String(PEER.into()),
                    )])),
                }],
                100,
            )
            .unwrap()
            .unwrap()
            .update;
        let receive = || {
            s.view(|v, cx| {
                v.edit_document(cx, |state| {
                    state
                        .workspace
                        .page_mut(HOME_PAGE_ID)
                        .unwrap()
                        .apply_remote_update_v1(&update)
                        .unwrap();
                })
            })
        };
        if !peer_changes_after_open {
            receive();
        }
        let (x, y) = cell_point(&s, 0, 60.0, 18.0);
        s.press(x, y, 3);
        s.release(x, y);
        s.view(|v, _| v.table_cell.as_mut().unwrap().input.select_all());
        s.settle();
        s.overlay(OverlayEvent::Format(FormatAction::Link));
        s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    v.replace_text_in_range(None, LOCAL, w, cx);
                })
                .unwrap()
        });
        if peer_changes_after_open {
            receive();
            s.settle();
        }
        assert_eq!(
            s.view(|v, _| v.overlays.active_text_field().unwrap().text()),
            LOCAL
        );
        let spans = || {
            let text = &table_data(&s).cells[&("row-0".into(), "col-0".into())].text;
            assert_eq!(text.plain, "Item");
            link_spans_in_range(text, 0, 4)
        };
        let mixed = vec![(0, 2, PEER.to_owned())];
        assert_eq!(spans(), mixed);
        let before = s.written();
        assert!(s.view(|v, _| !v.page().unwrap().can_undo()));
        s.overlay(OverlayEvent::LinkApply);
        if peer_changes_after_open {
            assert_eq!(spans(), mixed);
            assert_eq!(s.written(), before);
            assert!(s.view(|v, _| !v.page().unwrap().can_undo()));
        } else {
            assert_eq!(spans(), vec![(0, 4, LOCAL.to_owned())]);
            s.undo();
            assert_eq!(spans(), mixed);
            assert!(s.view(|v, _| !v.page().unwrap().can_undo()));
        }
    }
}

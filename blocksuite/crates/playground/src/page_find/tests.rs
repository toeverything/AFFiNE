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

#[cfg(test)]
mod find_scroll {
    use std::time::Duration;

    use super::*;

    #[test]
    fn page_find_scrolls_after_navigation_whole_word_and_skipped_replace() {
        let session = open(800, 420, PlaygroundOptions::default());
        session.view(|view, cx| view.set_document(fixture(64), cx));
        session.frame();
        find_shortcut(&session);
        set_query(&session, "marker");
        session.frame();

        let scroll_y = || session.view(|view, _| view.scroll_offset());
        let check_animation = |start, current: usize| {
            let opening = session.frame().0;
            assert_eq!(scroll_y(), start);
            assert_eq!(
                opening.elements["overlay.page_find.count"].text.as_deref(),
                Some(format!("{current} / 2").as_str())
            );
            let target = session.view(|view, _| {
                view.page_find
                    .as_ref()
                    .unwrap()
                    .scroll
                    .unwrap()
                    .value_at(f64::INFINITY) as f32
            });
            assert_ne!(target, start);

            let mut progress = 0.0;
            for step in [34, 51] {
                session.advance_clock(Duration::from_millis(step));
                session.frame();
                let next = (scroll_y() - start) / (target - start);
                assert!(next > progress && next < 1.0);
                progress = next;
            }
            session.advance_clock(Duration::from_millis(85));
            let settled = session.frame().0;
            assert_eq!(scroll_y(), target);
            session.view(|view, _| assert!(view.page_find.as_ref().unwrap().scroll.is_none()));
            assert!(
                settled
                    .elements
                    .contains_key(&format!("page.find.current.{}.0", current - 1))
            );
            settled
        };

        for (direction, current) in [("down", 2), ("up", 1), ("down", 2)] {
            let start = scroll_y();
            assert!(key(&session, direction, Modifiers::default()));
            check_animation(start, current);
        }
        let start = scroll_y();
        let button = session.frame().0.elements["overlay.page_find.whole_word"].bounds;
        session.headless.simulate_click(ui::point(
            ui::px(button.x + button.width * 0.5),
            ui::px(button.y + button.height * 0.5),
        ));
        check_animation(start, 1);

        open_replace_shortcut(&session);
        set_replacement(&session, "updated");
        session.frame();
        let start = scroll_y();
        assert!(key(&session, "down", Modifiers::default()));
        check_animation(start, 2);
        let table_y = scroll_y();
        let revision = session.view(|view, _| view.doc_rev);
        assert!(key(&session, "enter", Modifiers::default()));
        let skipped = check_animation(table_y, 1);
        assert_eq!(
            skipped.elements["overlay.page_find.replace_status"]
                .text
                .as_deref(),
            Some("Replaced 0, skipped 1 formatted or unsupported match")
        );
        assert_eq!(session.view(|view, _| view.doc_rev), revision);

        session.app.update(|cx| cx.set_reduce_motion(true));
        assert!(key(&session, "down", Modifiers::default()));
        assert_eq!(scroll_y(), table_y);
        session.view(|view, _| assert!(view.page_find.as_ref().unwrap().scroll.is_none()));
    }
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

pub(super) fn find_shortcut(session: &Session) {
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

pub(super) fn set_query(session: &Session, query: &str) {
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

pub(super) fn fixture(line_count: usize) -> DocState {
    fixture_with_table(line_count, vec![vec!["cell marker".into(), "other".into()]])
}

fn fixture_with_table(line_count: usize, rows: Vec<Vec<String>>) -> DocState {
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
        BlockSpec::Table { rows },
        Some("note"),
        None,
        (3 + line_count) as u64,
    )
    .unwrap();
    state
}

#[test]
fn page_find_keeps_the_active_match_after_block_and_text_edits() {
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|view, cx| view.set_document(fixture(4), cx));
    session.frame();
    find_shortcut(&session);
    set_query(&session, "line");
    session.frame();
    assert!(key(&session, "enter", Modifiers::default()));

    let active = || {
        session.view(|view, _| {
            let find = &view.page_find.as_ref().unwrap().matches;
            let layout = view.flow_layout().unwrap();
            let (block, range, _) = find.replacement_hits(&layout, false).next().unwrap();
            (find.count(), block.block_id.clone(), range)
        })
    };
    assert_eq!(active(), ((2, 3), "line-2".into(), 5..9));

    session.view(|view, cx| {
        let page = view.page_mut().unwrap();
        page.add_block(
            "new-first",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "line".into(),
            },
            Some("note"),
            Some(0),
            1000,
        )
        .unwrap();
        view.refresh_document();
        cx.notify();
    });
    session.frame();
    assert_eq!(active(), ((3, 4), "line-2".into(), 5..9));

    session.view(|view, cx| {
        let page = view.page_mut().unwrap();
        page.delete_block_subtree("note", "line-1", 1100).unwrap();
        page.insert_text("line-2", "prop:text", 5, "line 😀 ", 1200)
            .unwrap();
        view.refresh_document();
        cx.notify();
    });
    session.frame();
    assert_eq!(active(), ((3, 4), "line-2".into(), 13..17));

    session.view(|view, cx| {
        view.page_mut()
            .unwrap()
            .delete_block_subtree("note", "line-2", 1300)
            .unwrap();
        view.refresh_document();
        cx.notify();
    });
    session.frame();
    assert_eq!(active(), ((2, 2), "line-3".into(), 5..9));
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
        Some("No matches")
    );
    assert!(!frame.elements.keys().any(|id| id.starts_with("page.find.")));
}

#[cfg(test)]
mod table_highlights {
    use super::*;

    #[test]
    fn table_find_keeps_global_highlight_ids_as_the_viewport_and_matches_change() {
        use y_octo::{Any, TextDeltaOp};

        let rows = (0..40)
            .map(|i| {
                let first = if i == 12 {
                    "marker\nwide row"
                } else {
                    "marker"
                };
                vec![first.into(), "middle".into(), "marker markerish".into()]
            })
            .collect();
        let mut doc = fixture_with_table(1, rows);
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        for column in ["col-0", "col-1", "col-2"] {
            page.set_table_column_width("table", column, 400.0, 100)
                .unwrap();
        }
        page.apply_table_cell_text_delta(
            "table",
            "row-12",
            "col-0",
            &[TextDeltaOp::Retain {
                retain: 6,
                format: Some([("bold".into(), Any::True)].into()),
            }],
            101,
        )
        .unwrap();
        page.add_block(
            "tail",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "last marker".into(),
            },
            Some("note"),
            None,
            102,
        )
        .unwrap();

        let session = open(680, 400, PlaygroundOptions::default());
        session.app.update(|cx| cx.set_reduce_motion(true));
        session.view(|view, cx| view.set_document(doc, cx));
        session.frame();
        find_shortcut(&session);
        set_query(&session, "marker");

        let scroll = |row: usize, dy: f32, sideways: bool| {
            session.view(|view, cx| {
                let layout = view.flow_layout().unwrap();
                let table = layout.block("table").unwrap();
                view.scroll_y = (table.y + table.body.table_cells[row * 3].rect.y + dy).max(0.0);
                let x = if sideways {
                    table.body.code_scroll.unwrap().max_x
                } else {
                    0.0
                };
                view.overlays.set_code_scroll_x("table", x);
                view.cancel_find_scroll();
                cx.notify();
            });
            session.frame().0
        };
        for (row, dy, sideways, shown, hidden) in [
            (
                0,
                -1_000.0,
                false,
                ["current.0.0", "match.1.0"],
                ["match.2.0", "match.121.0"],
            ),
            (
                12,
                9.0,
                false,
                ["match.40.0", "match.43.0"],
                ["match.37.0", "match.118.0"],
            ),
            (
                12,
                9.0,
                true,
                ["match.41.0", "match.42.0"],
                ["match.40.0", "match.119.0"],
            ),
            (
                39,
                -60.0,
                false,
                ["match.118.0", "match.121.0"],
                ["match.1.0", "match.119.0"],
            ),
        ] {
            let frame = scroll(row, dy, sideways);
            assert_eq!(
                frame.elements["overlay.page_find.count"].text.as_deref(),
                Some("1 / 122")
            );
            for (ids, visible) in [(shown, true), (hidden, false)] {
                for id in ids {
                    assert_eq!(
                        frame.elements.contains_key(&format!("page.find.{id}")),
                        visible,
                        "{id}"
                    );
                }
            }
        }

        let whole_word = session.frame().0.elements["overlay.page_find.whole_word"].bounds;
        session.headless.simulate_click(ui::point(
            ui::px(whole_word.x + whole_word.width * 0.5),
            ui::px(whole_word.y + whole_word.height * 0.5),
        ));
        for (shift, current, row) in [(true, 82, 39), (false, 1, 0)] {
            assert!(key(
                &session,
                "enter",
                Modifiers {
                    shift,
                    ..Default::default()
                }
            ));
            let frame = scroll(row, if shift { -60.0 } else { -1_000.0 }, false);
            assert_eq!(
                frame.elements["overlay.page_find.count"].text.as_deref(),
                Some(format!("{current} / 82").as_str())
            );
            assert!(
                frame
                    .elements
                    .contains_key(&format!("page.find.current.{}.0", current - 1))
            );
        }

        session.view(|view, cx| {
            view.page_mut()
                .unwrap()
                .splice_table_cell_text("table", "row-0", "col-0", 0, 0, "marker ", 1000)
                .unwrap();
            view.refresh_document();
            cx.notify();
        });
        let updated = scroll(12, 9.0, false);
        assert_eq!(
            updated.elements["overlay.page_find.count"].text.as_deref(),
            Some("1 / 83")
        );
        assert!(updated.elements.contains_key("page.find.match.28.0"));

        for query in ["missing", ""] {
            set_query(&session, query);
            assert!(
                !session
                    .frame()
                    .0
                    .elements
                    .keys()
                    .any(|id| id.starts_with("page.find."))
            );
        }
    }
}

fn replace_fixture(count: usize) -> DocState {
    use y_octo::{Any, TextAttributes};

    let mut doc = fixture(count);
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    let styled = "Ꭰ😀 marker";
    for i in 0..count {
        let id = format!("line-{i}");
        let key = "prop:text";
        let (old, _) = page.read_editable_text(&id).unwrap();
        page.remove_text(&id, key, 0, old.plain.encode_utf16().count() as u64, 20)
            .unwrap();
        page.insert_text(&id, key, 0, &format!("{styled} · marker"), 20)
            .unwrap();
        page.format_text(
            &id,
            key,
            0,
            styled.encode_utf16().count() as u64,
            TextAttributes::from([
                ("bold".into(), Any::True),
                ("italic".into(), Any::True),
                ("color".into(), Any::String("#cd4b48".into())),
                (
                    "link".into(),
                    Any::String("https://example.com/marker".into()),
                ),
            ]),
            20,
        )
        .unwrap();
        if i == 0 {
            page.format_text(
                &id,
                key,
                styled.encode_utf16().count() as u64 + 3,
                2,
                TextAttributes::from([("italic".into(), Any::True)]),
                20,
            )
            .unwrap();
        }
    }
    doc
}

pub(super) fn open_replace_shortcut(session: &Session) {
    let (key_name, modifiers) = session.app.update(|cx| {
        let command = Modifiers {
            platform: true,
            ..Default::default()
        };
        if command.secondary(cx) {
            (
                "f",
                Modifiers {
                    alt: true,
                    ..command
                },
            )
        } else {
            (
                "h",
                Modifiers {
                    control: true,
                    ..Default::default()
                },
            )
        }
    });
    assert!(key(session, key_name, modifiers));
    assert!(
        session
            .frame()
            .0
            .elements
            .contains_key("overlay.page_find.replacement")
    );
}

pub(super) fn set_replacement(session: &Session, text: &str) {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                let field = view
                    .page_find
                    .as_ref()
                    .unwrap()
                    .replacement
                    .clone()
                    .unwrap();
                field.update(cx, |input, cx| {
                    let end = input.query().encode_utf16().count();
                    input.replace_text_in_range(Some(0..end), text, window, cx);
                });
            })
            .unwrap();
    });
}

fn replace_all_shortcut(session: &Session) {
    let modifiers = session.app.update(|cx| {
        let command = Modifiers {
            platform: true,
            ..Default::default()
        };
        if command.secondary(cx) {
            command
        } else {
            Modifiers {
                control: true,
                ..Default::default()
            }
        }
    });
    assert!(key(session, "enter", modifiers));
}

#[test]
fn page_replace_keeps_utf16_marks_skips_mixed_and_table_hits_and_undoes_once() {
    use y_octo::TextDeltaOp;

    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|view, cx| view.set_document(replace_fixture(2), cx));
    session.frame();
    let original =
        session.view(|view, _| view.page().unwrap().read_editable_text("line-0").unwrap().0);
    find_shortcut(&session);
    set_query(&session, "marker");
    let frame = session.frame().0;
    assert!(!frame.elements.contains_key("overlay.page_find.replacement"));
    assert!(
        frame
            .elements
            .contains_key("overlay.page_find.toggle_replace")
    );
    open_replace_shortcut(&session);
    set_replacement(&session, "tag ✨");
    session.frame();
    let violations: Vec<_> = ui::audit_frame_snapshot(&session.frame().0)
        .into_iter()
        .filter(|violation| violation.element_id.starts_with("overlay.page_find"))
        .collect();
    assert!(violations.is_empty(), "{violations:?}");
    let rev = session.view(|view, _| view.doc_rev());
    replace_all_shortcut(&session);
    let frame = session.frame().0;
    assert_eq!(
        frame.elements["overlay.page_find.replace_status"]
            .text
            .as_deref(),
        Some("Replaced 3, skipped 2 formatted or unsupported matches")
    );
    session.view(|view, _| {
        assert_eq!(view.doc_rev(), rev + 1);
        let rich = view.page().unwrap().read_editable_text("line-0").unwrap().0;
        assert_eq!(rich.plain, "Ꭰ😀 tag ✨ · marker");
        let marks = |op: &TextDeltaOp| match op {
            TextDeltaOp::Insert { format, .. } => format.clone(),
            _ => None,
        };
        assert_eq!(marks(&rich.delta[0]), marks(&original.delta[0]));
        assert_eq!(&rich.delta[1..], &original.delta[1..]);
        let other = view.page().unwrap().read_editable_text("line-1").unwrap().0;
        assert_eq!(other.plain, "Ꭰ😀 tag ✨ · tag ✨");
    });
    assert!(key(&session, "escape", Modifiers::default()));
    let undo = session.app.update(|cx| {
        let command = Modifiers {
            platform: true,
            ..Default::default()
        };
        if command.secondary(cx) {
            command
        } else {
            Modifiers {
                control: true,
                ..Default::default()
            }
        }
    });
    assert!(key(&session, "z", undo));
    session.view(|view, _| {
        let page = view.page().unwrap();
        let rich = page.read_editable_text("line-0").unwrap().0;
        assert_eq!(rich.delta, original.delta);
        assert_eq!(
            page.read_editable_text("line-1").unwrap().0.plain,
            "Ꭰ😀 marker · marker"
        );
    });
}

#[test]
fn page_replace_readonly_transition_closes_row_and_rejects_stale_action() {
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|view, cx| view.set_document(replace_fixture(1), cx));
    session.frame();
    find_shortcut(&session);
    set_query(&session, "marker");
    open_replace_shortcut(&session);
    set_replacement(&session, "tag");
    let rev = session.view(|view, _| view.doc_rev());
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.set_page_readonly(true, cx);
                view.page_find_action(super::FindBarAction::ReplaceAll, window, cx);
            })
            .unwrap();
    });
    let frame = session.frame().0;
    assert!(!frame.elements.contains_key("overlay.page_find.replacement"));
    assert!(
        !frame
            .elements
            .contains_key("overlay.page_find.toggle_replace")
    );
    session.view(|view, _| assert_eq!(view.doc_rev(), rev));
}

#[test]
fn page_replace_enter_edits_only_the_current_match_after_tab() {
    let session = open(1280, 800, PlaygroundOptions::default());
    session.view(|view, cx| view.set_document(replace_fixture(2), cx));
    session.frame();
    open_replace_shortcut(&session);
    set_query(&session, "marker");
    session.frame();
    assert!(key(&session, "tab", Modifiers::default()));
    set_replacement(&session, "tag");
    session.frame();
    assert!(key(&session, "enter", Modifiers::default()));
    assert_eq!(
        session.frame().0.elements["overlay.page_find.replace_status"]
            .text
            .as_deref(),
        Some("Replaced 1")
    );
    session.view(|view, _| {
        let page = view.page().unwrap();
        assert_eq!(
            page.read_editable_text("line-0").unwrap().0.plain,
            "Ꭰ😀 tag · marker"
        );
        assert_eq!(
            page.read_editable_text("line-1").unwrap().0.plain,
            "Ꭰ😀 marker · marker"
        );
    });
}

#[test]
#[ignore = "isolated batch timing"]
fn page_replace_1024_block_batch() {
    let session = open(1280, 800, PlaygroundOptions::default());
    let mut elapsed = Vec::new();
    for _ in 0..11 {
        let mut doc = fixture(1024);
        doc.workspace
            .ensure_page(HOME_PAGE_ID)
            .unwrap()
            .insert_text("line-0", "prop:text", 0, "line ", 3000)
            .unwrap();
        session.view(|view, cx| view.set_document(doc, cx));
        session.frame();
        find_shortcut(&session);
        set_query(&session, "line");
        open_replace_shortcut(&session);
        set_replacement(&session, "row");
        session.frame();
        let start = ui::clock_now();
        replace_all_shortcut(&session);
        elapsed.push(start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(
            session.frame().0.elements["overlay.page_find.replace_status"]
                .text
                .as_deref(),
            Some("Replaced 1024")
        );
    }
    elapsed.sort_by(f64::total_cmp);
    println!(
        "Page Replace all (1024 blocks, 1024 matches): median {:.3} ms",
        elapsed[elapsed.len() / 2]
    );
}

#[cfg(test)]
mod match_identity {
    use super::*;

    #[test]
    fn page_find_tracks_and_replaces_the_original_hit_with_inline_embeds() {
        use y_octo::{Any, TextDeltaOp, TextInsert};

        let session = open(1280, 800, PlaygroundOptions::default());
        for (head_embeds, middle_embeds) in [(0, 0), (1, 0), (6, 0), (0, 1)] {
            let mut doc = fixture(1);
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            let text = |s: &str| TextDeltaOp::Insert {
                insert: TextInsert::Text(s.into()),
                format: None,
            };
            let embeds = |count| TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![Any::True; count]),
                format: None,
            };
            let mut delta = vec![TextDeltaOp::Delete {
                delete: "first marker".len() as u64,
            }];
            if head_embeds > 0 {
                delta.push(embeds(head_embeds));
            }
            delta.push(text("hit "));
            if middle_embeds > 0 {
                delta.push(embeds(middle_embeds));
            }
            delta.push(text("hit"));
            page.apply_text_delta("line-0", "prop:text", &delta, 1000)
                .unwrap();

            session.view(|view, cx| view.set_document(doc, cx));
            session.frame();
            open_replace_shortcut(&session);
            set_query(&session, "hit");
            session.frame();
            assert!(key(&session, "enter", Modifiers::default()));
            session.view(|view, cx| {
                view.page_mut()
                    .unwrap()
                    .insert_text(
                        "line-0",
                        "prop:text",
                        (4 + head_embeds + middle_embeds) as u64,
                        "hit 🐈 ",
                        2000,
                    )
                    .unwrap();
                view.refresh_document();
                cx.notify();
            });
            session.frame();
            session.view(|view, _| {
                assert_eq!(view.block_text("line-0"), Some("hit hit 🐈 hit"));
                let find = &view.page_find.as_ref().unwrap().matches;
                let layout = view.flow_layout().unwrap();
                let (block, range, _) = find.replacement_hits(&layout, false).next().unwrap();
                assert_eq!(find.count(), (3, 3));
                assert_eq!((block.block_id.as_str(), range), ("line-0", 11..14));
                let (_, rect, _) = find.active_rect(&layout).unwrap();
                let text = block.body.text.as_ref().unwrap();
                let embeds = head_embeds + middle_embeds;
                let (_, left, right) = text.layout.selection_spans(11 + embeds, 14 + embeds)[0];
                assert_eq!((rect.x, rect.w), (block.x + text.x + left, right - left));
            });
            assert!(key(&session, "tab", Modifiers::default()));
            set_replacement(&session, "X");
            assert!(key(&session, "enter", Modifiers::default()));
            session.view(|view, _| {
                assert_eq!(view.block_text("line-0"), Some("hit hit 🐈 X"));
            });
            assert!(key(&session, "escape", Modifiers::default()));
        }
    }

    #[test]
    fn page_find_moves_to_the_first_table_hit_when_the_active_block_is_deleted() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let mut doc = fixture(1);
        doc.workspace
            .ensure_page(HOME_PAGE_ID)
            .unwrap()
            .add_block(
                "later",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "later marker".into(),
                },
                Some("note"),
                None,
                1000,
            )
            .unwrap();
        session.view(|view, cx| view.set_document(doc, cx));
        session.frame();
        find_shortcut(&session);
        set_query(&session, "marker");
        session.frame();
        session.view(|view, cx| {
            view.page_mut()
                .unwrap()
                .delete_block_subtree("note", "line-0", 1100)
                .unwrap();
            view.refresh_document();
            cx.notify();
        });
        session.frame();
        session.view(|view, _| {
            let find = &view.page_find.as_ref().unwrap().matches;
            let layout = view.flow_layout().unwrap();
            let (block, range, is_cell) = find.replacement_hits(&layout, false).next().unwrap();
            assert_eq!(find.count(), (1, 2));
            assert_eq!(
                (block.block_id.as_str(), range, is_cell),
                ("table", 5..11, true)
            );
        });
    }

    #[test]
    fn page_find_keeps_the_active_table_match_after_cell_text_edits() {
        let session = open(1280, 800, PlaygroundOptions::default());
        session.view(|view, cx| view.set_document(fixture(1), cx));
        session.frame();
        find_shortcut(&session);
        set_query(&session, "marker");
        session.frame();
        assert!(key(&session, "enter", Modifiers::default()));
        session.view(|view, cx| {
            view.page_mut()
                .unwrap()
                .splice_table_cell_text("table", "row-0", "col-0", 5, 0, "marker 😀 ", 1000)
                .unwrap();
            view.refresh_document();
            cx.notify();
        });
        session.frame();
        session.view(|view, _| {
            let find = &view.page_find.as_ref().unwrap().matches;
            let layout = view.flow_layout().unwrap();
            let (block, range, is_cell) = find.replacement_hits(&layout, false).next().unwrap();
            assert_eq!(find.count(), (3, 3));
            assert_eq!(block.block_id, "table");
            assert_eq!(range, 15..21);
            assert!(is_cell);
        });
    }

    #[test]
    fn page_replace_advances_past_matching_replacement_text_and_skips_mixed_marks() {
        let session = open(1280, 800, PlaygroundOptions::default());
        session.view(|view, cx| view.set_document(replace_fixture(2), cx));
        session.frame();
        open_replace_shortcut(&session);
        set_query(&session, "marker");
        assert!(key(&session, "tab", Modifiers::default()));
        set_replacement(&session, "marker marker");
        session.frame();
        for (count, replaced, block, range) in [
            ((3, 6), "Replaced 1", "line-0", 20..26),
            (
                (4, 6),
                "Replaced 0, skipped 1 formatted or unsupported match",
                "line-1",
                4..10,
            ),
            ((6, 7), "Replaced 1", "line-1", 20..26),
        ] {
            assert!(key(&session, "enter", Modifiers::default()));
            let frame = session.frame().0;
            assert_eq!(
                frame.elements["overlay.page_find.replace_status"]
                    .text
                    .as_deref(),
                Some(replaced)
            );
            session.view(|view, _| {
                let find = &view.page_find.as_ref().unwrap().matches;
                let layout = view.flow_layout().unwrap();
                let (next, actual, _) = find.replacement_hits(&layout, false).next().unwrap();
                assert_eq!(find.count(), count);
                assert_eq!(next.block_id, block);
                assert_eq!(actual, range);
            });
        }
        session.view(|view, _| {
            for block in ["line-0", "line-1"] {
                assert_eq!(view.block_text(block), Some("Ꭰ😀 marker marker · marker"));
            }
        });
    }
}

#[cfg(test)]
mod replacement_batches {
    use super::*;

    thread_local! {
        pub(in super::super) static REPLACE_DELTA_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn page_replace_batches_rich_hits_and_undo_restores_the_original_delta() {
        use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

        let session = open(1280, 800, PlaygroundOptions::default());
        let mut doc = fixture(1);
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let text = |s: &str, format| TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format,
        };
        let embed = TextDeltaOp::Insert {
            insert: TextInsert::Embed(vec![Any::True]),
            format: None,
        };
        let bold = Some(TextAttributes::from([("bold".into(), Any::True)]));
        let italic = Some(TextAttributes::from([("italic".into(), Any::True)]));
        let source = vec![
            embed.clone(),
            text("😀 hit hi", bold.clone()),
            embed.clone(),
            text("t hit ", italic.clone()),
            text("hit", None),
        ];
        let key_name = "prop:text";
        let id = "line-0";
        let mut delta = vec![TextDeltaOp::Delete {
            delete: "first marker".len() as u64,
        }];
        delta.extend(source.clone());
        page.apply_text_delta(id, key_name, &delta, 1000).unwrap();
        page.splice_table_cell_text("table", "row-0", "col-0", 0, 0, "hit ", 1000)
            .unwrap();
        session.view(|view, cx| view.set_document(doc, cx));
        session.frame();
        open_replace_shortcut(&session);
        set_query(&session, "hit");
        set_replacement(&session, "a hit b");
        session.frame();

        let revisions =
            || session.view(|view, _| (view.doc_rev(), view.page().unwrap().revision()));
        let (view_rev, page_rev) = revisions();
        REPLACE_DELTA_CALLS.with(|calls| calls.set(0));
        replace_all_shortcut(&session);
        REPLACE_DELTA_CALLS.with(|calls| assert_eq!(calls.get(), 1));
        assert_eq!(revisions(), (view_rev + 1, page_rev + 1));
        assert_eq!(
            session.frame().0.elements["overlay.page_find.replace_status"]
                .text
                .as_deref(),
            Some("Replaced 3, skipped 2 formatted or unsupported matches")
        );
        let current_delta =
            || session.view(|view, _| view.page().unwrap().read_editable_text(id).unwrap().0.delta);
        assert_eq!(
            current_delta(),
            vec![
                embed.clone(),
                text("😀 a hit b hi", bold),
                embed,
                text("t a hit b ", italic),
                text("a hit b", None),
            ]
        );
        assert!(key(&session, "escape", Modifiers::default()));
        let mut undo = Modifiers {
            platform: true,
            ..Default::default()
        };
        if !session.app.update(|cx| undo.secondary(cx)) {
            undo = Modifiers {
                control: true,
                ..Default::default()
            };
        }
        assert!(key(&session, "z", undo));
        assert_eq!(current_delta(), source);
        assert_eq!(revisions(), (view_rev + 2, page_rev + 2));
    }

    #[test]
    fn page_replace_validates_on_a_copy_after_raw_document_access() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let mut doc = fixture(1);
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let _ = page.inner_mut();
        session.view(|view, cx| view.set_document(doc, cx));
        session.frame();
        open_replace_shortcut(&session);
        set_query(&session, "first");
        set_replacement(&session, "last");
        session.frame();

        REPLACE_DELTA_CALLS.with(|calls| calls.set(0));
        replace_all_shortcut(&session);
        REPLACE_DELTA_CALLS.with(|calls| assert_eq!(calls.get(), 2));
        session.view(|view, _| {
            let page = view.page().unwrap();
            assert_eq!(
                page.read_editable_text("line-0").unwrap().0.plain,
                "last marker"
            );
        });
    }

    #[test]
    fn page_replace_checks_the_full_title_once_and_refreshes_the_only_edited_block() {
        use crate::directory::*;
        use std::{cell::RefCell, rc::Rc};

        struct TitleDirectory {
            calls: Rc<RefCell<Vec<String>>>,
            accepts: bool,
        }

        impl WorkspaceDocDirectory for TitleDirectory {
            fn query_linked_docs(
                &self,
                _: &DocQueryRequest,
            ) -> Result<DocQueryPage, DirectoryError> {
                Ok(DocQueryPage::default())
            }

            fn rename_doc_title(
                &mut self,
                id: &EditorDocId,
                title: &str,
            ) -> Result<EditorDocSummary, DirectoryError> {
                self.calls.borrow_mut().push(title.into());
                if self.accepts {
                    Ok(EditorDocSummary {
                        id: id.clone(),
                        title: title.into(),
                        mode: EditorDocMode::Page,
                        updated_at_ms: 0,
                    })
                } else {
                    Err(DirectoryError::Other("Title is read-only".into()))
                }
            }

            fn create_linked_doc(
                &mut self,
                _: &str,
                _: EditorDocMode,
                _: Option<&str>,
            ) -> Result<EditorDocSummary, DirectoryError> {
                Err(DirectoryError::Other("Creation is disabled".into()))
            }

            fn has_create_intent(&self, _: &str) -> bool {
                false
            }

            fn is_create_intent_linked(&self, _: &str) -> bool {
                false
            }

            fn mark_create_intent_linked(&mut self, _: &str) {}
            fn mark_doc_root_registered(&mut self, _: &EditorDocId) {}
        }

        for accepts in [true, false] {
            let session = open(1280, 800, PlaygroundOptions::default());
            let mut doc = fixture(usize::from(!accepts));
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.remove_text("root", "prop:title", 0, 12, 1000).unwrap();
            page.insert_text("root", "prop:title", 0, "hit hit", 1000)
                .unwrap();
            if !accepts {
                page.insert_text("line-0", "prop:text", 0, "hit hit ", 1000)
                    .unwrap();
            }
            doc.workspace
                .set_page_title(HOME_PAGE_ID, "hit hit")
                .unwrap();
            let calls = Rc::new(RefCell::new(Vec::new()));
            session.view(|view, cx| {
                view.set_document(doc, cx);
                view.set_doc_directory(Box::new(TitleDirectory {
                    calls: calls.clone(),
                    accepts,
                }));
            });
            session.frame();
            open_replace_shortcut(&session);
            set_query(&session, "hit");
            set_replacement(&session, "done");
            session.frame();

            replace_all_shortcut(&session);
            let title = if accepts { "done done" } else { "hit hit" };
            assert_eq!(calls.borrow().as_slice(), ["done done"]);
            session.view(|view, _| {
                assert_eq!(view.page_titles[HOME_PAGE_ID], title);
                let page = view.page().unwrap();
                assert_eq!(page.read_editable_text("root").unwrap().0.plain, title);
                let dirty = if accepts { "\0title" } else { "line-0" };
                assert_eq!(view.dirty_text, Some([dirty.into()].into()));
                if !accepts {
                    assert_eq!(view.block_text("line-0"), Some("done done first marker"));
                }
            });
            assert_eq!(
                session.frame().0.elements["overlay.page_find.replace_status"]
                    .text
                    .as_deref(),
                Some(if accepts {
                    "Replaced 2"
                } else {
                    "Replaced 2, skipped 2 formatted or unsupported matches"
                })
            );
        }
    }
}

pub(super) use replacement_batches::REPLACE_DELTA_CALLS;

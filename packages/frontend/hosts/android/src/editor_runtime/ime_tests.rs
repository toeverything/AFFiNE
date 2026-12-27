use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, DatabaseSpec, ParagraphType},
};
use playground::{
    PlaygroundMode,
    editor_session::{DocPoint, DocumentSelection},
    overlays::{ActiveSelection, OverlayEvent},
};

use super::{AndroidEditorRuntime, FormFactor, KEYCODE_DEL, KEYCODE_ENTER, KEYCODE_NUMPAD_ENTER};

fn runtime() -> AndroidEditorRuntime {
    AndroidEditorRuntime::new(412.0, 915.0, 2.625, FormFactor::Phone, false).expect("runtime")
}

fn commit(rt: &mut AndroidEditorRuntime, text: &str) {
    rt.commit_text_utf16(&text.encode_utf16().collect::<Vec<_>>(), 1);
}

fn paragraphs(rt: &AndroidEditorRuntime) -> Vec<(String, String)> {
    rt.app
        .update(|cx| {
            rt.view().read_with(cx, |view, _| {
                view.page_snapshot()
                    .unwrap()
                    .block("local-note")
                    .unwrap()
                    .children
                    .iter()
                    .filter_map(|block| match &block.content {
                        BlockContent::Paragraph { text, .. } => {
                            Some((block.id.clone(), text.plain.clone()))
                        }
                        _ => None,
                    })
                    .collect()
            })
        })
        .unwrap()
}

fn texts(rt: &AndroidEditorRuntime) -> Vec<String> {
    paragraphs(rt).into_iter().map(|(_, text)| text).collect()
}

fn select(rt: &mut AndroidEditorRuntime, paragraph: usize, start: usize, end: usize) {
    let block_id = paragraphs(rt)[paragraph].0.clone();
    rt.app.update(|cx| {
        rt.view()
            .update(cx, |view, window, cx| {
                view.dispatch_overlay(
                    OverlayEvent::SetSelection(Some(ActiveSelection {
                        block_id,
                        start_utf16: start,
                        end_utf16: end,
                    })),
                    window,
                    cx,
                );
            })
            .unwrap();
    });
    rt.window.request_frame_now();
}

fn seed(rt: &mut AndroidEditorRuntime, blocks: &[&str]) {
    rt.reset_empty_document();
    for (index, text) in blocks.iter().enumerate() {
        if index > 0 {
            assert!(rt.dispatch_key_code(KEYCODE_ENTER, false, false, false));
        }
        if !text.is_empty() {
            commit(rt, text);
        }
    }
    assert_eq!(texts(rt), blocks);
}

fn delete(rt: &mut AndroidEditorRuntime, code_points: bool, before: usize, after: usize) {
    if code_points {
        assert!(rt.delete_surrounding_text_in_code_points(before, after));
    } else {
        rt.delete_surrounding_text(before, after);
    }
}

#[test]
fn surrounding_delete_merges_at_paragraph_boundaries_and_deletes_inside_text() {
    let mut rt = runtime();
    for code_points in [false, true] {
        for (blocks, paragraph, caret, before, after, expected, new_caret) in [
            (["ab", "cd"], 1, 0, 1, 0, &["abcd"][..], 2),
            (["ab", "cd"], 0, 2, 0, 1, &["abcd"][..], 2),
            (["ab", ""], 1, 0, 3, 0, &["ab"][..], 2),
            (["", "cd"], 0, 0, 0, 3, &["cd"][..], 0),
            (["ab", "cd"], 0, 1, 1, 0, &["b", "cd"][..], 0),
            (["ab", "cd"], 0, 1, 0, 1, &["a", "cd"][..], 1),
            (["ab", "cd"], 0, 1, 1, 1, &["", "cd"][..], 0),
            (["a😀b", "cd"], 0, 3, 1, 0, &["ab", "cd"][..], 1),
            (["a😀b", "cd"], 0, 1, 0, 1, &["ab", "cd"][..], 1),
        ] {
            seed(&mut rt, &blocks);
            select(&mut rt, paragraph, caret, caret);
            delete(&mut rt, code_points, before, after);
            let case = (code_points, blocks, paragraph, caret, before, after);
            assert_eq!(texts(&rt), expected, "{case:?}");
            assert_eq!(rt.selection_range(), (new_caret, new_caret), "{case:?}");
            assert_eq!(rt.composing_range(), None, "{case:?}");
        }
    }
}

#[test]
fn surrounding_delete_leaves_boundary_selections_composition_and_two_way_empty_requests_intact() {
    let mut rt = runtime();
    for code_points in [false, true] {
        for (blocks, paragraph, selection, lengths, preedit) in [
            (["ab", "cd"], 1, (0, 1), (1, 0), None),
            (["ab", "cd"], 0, (1, 2), (0, 1), None),
            (["ab", ""], 1, (0, 0), (1, 1), None),
            (["ab", ""], 1, (0, 0), (0, 0), None),
            (["ab", ""], 1, (0, 0), (1, 0), Some("候")),
            (["", "cd"], 0, (0, 0), (0, 1), Some("候")),
        ] {
            seed(&mut rt, &blocks);
            select(&mut rt, paragraph, selection.0, selection.1);
            if let Some(text) = preedit {
                rt.set_composing_text_utf16(&text.encode_utf16().collect::<Vec<_>>(), 1);
                assert_eq!(rt.composing_range(), Some((0, 1)));
            }
            let selection = rt.selection_range();
            let composing = rt.composing_range();
            let shown = rt.utf16_text();
            delete(&mut rt, code_points, lengths.0, lengths.1);
            assert_eq!(texts(&rt), blocks);
            assert_eq!(rt.selection_range(), selection);
            assert_eq!(rt.composing_range(), composing);
            assert_eq!(rt.utf16_text(), shown);
        }
    }
}

#[test]
fn one_direction_surrounding_delete_removes_cross_block_selection_at_each_focus_offset() {
    let mut rt = runtime();
    for code_points in [false, true] {
        for (offset, remaining) in [(0, "d"), (1, "ad"), (2, "abd")] {
            for (before, after) in [(1, 0), (0, 1), (1, 1)] {
                seed(&mut rt, &["ab", "cd"]);
                let blocks = paragraphs(&rt);
                let cross_block = DocumentSelection {
                    anchor: DocPoint::new(blocks[1].0.clone(), 1),
                    focus: DocPoint::new(blocks[0].0.clone(), offset),
                };
                rt.app.update(|cx| {
                    rt.view()
                        .update(cx, |view, window, cx| {
                            view.select_document_range(cross_block.clone(), window, cx);
                        })
                        .unwrap();
                });
                rt.window.request_frame_now();
                assert_eq!(rt.selection_range(), (offset as usize, offset as usize));
                delete(&mut rt, code_points, before, after);
                let case = (code_points, offset, before, after);
                if before > 0 && after > 0 {
                    assert_eq!(texts(&rt), ["ab", "cd"], "{case:?}");
                    rt.app.update(|cx| {
                        rt.view()
                            .read_with(cx, |view, _| {
                                assert_eq!(
                                    view.document_selection(),
                                    Some(&cross_block),
                                    "{case:?}"
                                );
                            })
                            .unwrap();
                    });
                } else {
                    assert_eq!(texts(&rt), [remaining], "{case:?}");
                    assert_eq!(
                        rt.selection_range(),
                        (offset as usize, offset as usize),
                        "{case:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn surrounding_delete_ignores_a_stale_or_missing_handler_and_respects_readonly() {
    let mut rt = runtime();
    for (move_focus, retain_stale_handler, readonly, caret) in [
        (true, true, false, 1),
        (true, true, false, 2),
        (true, false, false, 2),
        (false, false, true, 2),
    ] {
        for code_points in [false, true] {
            seed(&mut rt, &["ab", "cd"]);
            select(&mut rt, 0, caret, caret);
            let stale = retain_stale_handler
                .then(|| rt.window.state.borrow_mut().input_handler.take().unwrap());
            let other_focus = rt.app.update(|cx| {
                let other_focus = cx.focus_handle();
                rt.view()
                    .update(cx, |view, window, cx| {
                        if readonly {
                            view.set_page_readonly(true, cx);
                        }
                        if move_focus {
                            window.focus(&other_focus, cx);
                        }
                    })
                    .unwrap();
                other_focus
            });
            if move_focus {
                rt.window.request_frame_now();
                assert!(rt.window.state.borrow().input_handler.is_none());
            }
            if let Some(stale) = stale {
                let editor_focus = stale.focus_id().unwrap();
                rt.window.state.borrow_mut().input_handler = Some(stale);
                rt.app.update(|cx| {
                    rt.view()
                        .update(cx, |_, window, _| {
                            assert!(other_focus.is_focused(window));
                            assert!(!editor_focus.is_focused(window));
                        })
                        .unwrap();
                });
                assert_eq!(
                    rt.window
                        .state
                        .borrow()
                        .input_handler
                        .as_ref()
                        .unwrap()
                        .focus_id(),
                    Some(editor_focus)
                );
            }
            delete(&mut rt, code_points, 0, 1);
            assert_eq!(
                texts(&rt),
                ["ab", "cd"],
                "move_focus={move_focus} retain_stale_handler={retain_stale_handler} readonly={readonly} caret={caret} code_points={code_points}"
            );
            drop(other_focus);
            rt.app.update(|cx| {
                rt.view()
                    .update(cx, |view, _, cx| view.set_page_readonly(false, cx))
                    .unwrap();
            });
        }
    }
}

#[test]
fn surrounding_delete_selects_and_then_removes_an_adjacent_divider_image_or_database() {
    let mut rt = runtime();
    for code_points in [false, true] {
        for (name, block) in [
            ("divider", BlockSpec::Divider),
            (
                "image",
                BlockSpec::Image {
                    source_id: "fixture-image".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 60.0,
                    xywh: None,
                },
            ),
            (
                "database",
                BlockSpec::Database(DatabaseSpec {
                    title: "Database".into(),
                    columns: vec![],
                    views: vec![],
                    cells: Default::default(),
                }),
            ),
        ] {
            for (paragraph, caret, before, after) in [(0, 2, 0, 1), (1, 0, 1, 0)] {
                seed(&mut rt, &["ab", "cd"]);
                let right_id = paragraphs(&rt)[1].0.clone();
                rt.set_form_factor(FormFactor::Desktop);
                rt.app.update(|cx| {
                    rt.view()
                        .update(cx, |view, _, cx| {
                            view.edit_page(cx, |page| {
                                page.add_block(
                                    name,
                                    block.clone(),
                                    Some("local-note"),
                                    Some(1),
                                    1000,
                                )
                            })
                            .unwrap();
                        })
                        .unwrap();
                });
                rt.set_form_factor(FormFactor::Phone);
                select(&mut rt, paragraph, caret, caret);
                delete(&mut rt, code_points, before, after);
                rt.app.update(|cx| {
                    rt.view()
                        .read_with(cx, |view, _| {
                            assert!(view.page_snapshot().unwrap().block(name).is_some());
                            assert_eq!(view.block_selection(), [name], "{code_points} {name}");
                        })
                        .unwrap();
                });
                delete(&mut rt, code_points, 1, 1);
                rt.app.update(|cx| {
                    rt.view()
                        .read_with(cx, |view, _| assert_eq!(view.block_selection(), [name]))
                        .unwrap();
                });
                delete(&mut rt, code_points, before, after);
                rt.app.update(|cx| {
                    rt.view()
                        .read_with(cx, |view, _| {
                            assert!(view.page_snapshot().unwrap().block(name).is_none());
                            assert!(view.block_selection().is_empty());
                            if before != 0 {
                                let selection = view.document_selection().unwrap();
                                assert_eq!(selection.focus.block_id, right_id);
                                assert_eq!(selection.focus.offset(), 0);
                            }
                        })
                        .unwrap();
                });
                assert_eq!(texts(&rt), ["ab", "cd"]);
            }
        }
    }
}

#[test]
fn surrounding_delete_keeps_a_selected_edgeless_shape_and_backspace_removes_it() {
    const SHAPE: &str = "collect";
    let mut rt = AndroidEditorRuntime::new(412.0, 915.0, 2.625, FormFactor::Desktop, true)
        .expect("showcase runtime");
    rt.set_mode(PlaygroundMode::Edgeless);
    rt.app.update(|cx| {
        rt.view()
            .update(cx, |view, window, cx| {
                view.edgeless_set_selection([SHAPE.into()], cx);
                assert!(view.has_editable_edgeless_selection());
                assert!(view.editor_input_is_focused(window));
            })
            .unwrap();
    });
    rt.window.request_frame_now();
    let snapshot = |rt: &AndroidEditorRuntime| {
        rt.app
            .update(|cx| {
                rt.view().read_with(cx, |view, _| {
                    let surface = view
                        .page_snapshot()
                        .unwrap()
                        .block("showcase-surface")
                        .unwrap();
                    let BlockContent::Surface { elements, .. } = &surface.content else {
                        panic!("showcase surface");
                    };
                    (
                        elements.iter().any(|element| element.id == SHAPE),
                        view.edgeless_selection().clone(),
                        view.local_commits(),
                    )
                })
            })
            .unwrap()
    };
    let before = snapshot(&rt);
    assert!(before.0 && before.1.contains(SHAPE));
    for code_points in [false, true] {
        for (start, end) in [(1, 0), (0, 1)] {
            let focus = rt
                .window
                .state
                .borrow()
                .input_handler
                .as_ref()
                .unwrap()
                .focus_id()
                .unwrap();
            rt.app.update(|cx| {
                rt.view()
                    .update(cx, |_, window, _| assert!(focus.is_focused(window)))
                    .unwrap();
            });
            assert_eq!(
                rt.window
                    .with_input_handler(|h| h.selected_text_range(true).is_none()),
                Some(true)
            );
            delete(&mut rt, code_points, start, end);
            assert_eq!(snapshot(&rt), before, "{code_points} {start} {end}");
        }
    }
    assert!(rt.dispatch_key_code(KEYCODE_DEL, false, false, false));
    let after = snapshot(&rt);
    assert!(!after.0);
    assert!(after.1.is_empty());
    assert_eq!(after.2, before.2 + 1);
}

#[test]
fn surrounding_delete_shifts_the_saved_selection_outside_composing_region() {
    let mut rt = runtime();
    for code_points in [false, true] {
        seed(&mut rt, &["abcdef"]);
        select(&mut rt, 0, 4, 4);
        rt.set_composing_region(1, 3);
        assert_eq!(rt.selection_range(), (4, 4));
        assert_eq!(rt.composing_range(), Some((1, 3)));
        delete(&mut rt, code_points, 1, 0);
        assert_eq!(rt.utf16_text(), "bcdef".encode_utf16().collect::<Vec<_>>());
        assert_eq!(rt.selection_range(), (3, 3));
        assert_eq!(rt.composing_range(), Some((0, 2)));
        delete(&mut rt, code_points, 0, 1);
        assert_eq!(rt.utf16_text(), "bcdf".encode_utf16().collect::<Vec<_>>());
        assert_eq!(rt.selection_range(), (3, 3));
        assert_eq!(rt.composing_range(), Some((0, 2)));
        rt.finish_composing_text();
        assert_eq!(rt.composing_range(), None);
        assert_eq!(rt.selection_range(), (3, 3));
        assert_eq!(texts(&rt), ["bcdf"]);
    }
}

#[test]
fn return_restores_the_saved_selection_before_splitting_the_paragraph() {
    let mut rt = runtime();
    let prepare = |rt: &mut AndroidEditorRuntime| {
        seed(rt, &["abcdef"]);
        select(rt, 0, 4, 4);
        rt.set_composing_region(1, 3);
        assert_eq!(rt.composing_range(), Some((1, 3)));
    };
    let verify = |rt: &mut AndroidEditorRuntime| {
        assert_eq!(texts(rt), ["abcd", "ef"]);
        assert_eq!(rt.selection_range(), (0, 0));
        assert_eq!(rt.composing_range(), None);
    };
    for key in [KEYCODE_ENTER, KEYCODE_NUMPAD_ENTER] {
        prepare(&mut rt);
        assert!(rt.dispatch_key_code(key, false, false, false));
        verify(&mut rt);
    }
    for newline in ["\n", "\r", "\r\n"] {
        prepare(&mut rt);
        commit(&mut rt, newline);
        verify(&mut rt);
    }
}

#[test]
fn commit_return_splits_paragraphs_preserves_preedit_and_keeps_multicharacter_commits_literal() {
    let mut rt = runtime();
    for newline in ["\n", "\r", "\r\n"] {
        for composing in [false, true] {
            seed(&mut rt, &["ab"]);
            if composing {
                rt.set_composing_text_utf16(&[0x5019], 1);
            }
            commit(&mut rt, newline);
            assert_eq!(texts(&rt), [if composing { "ab候" } else { "ab" }, ""]);
            assert_eq!(rt.selection_range(), (0, 0));
            assert_eq!(rt.composing_range(), None);
        }
    }
    for payload in ["abc\n", "abc\r\ndef"] {
        seed(&mut rt, &[""]);
        commit(&mut rt, payload);
        assert_eq!(texts(&rt), [payload]);
        assert_eq!(rt.selection_range(), (payload.len(), payload.len()));
    }
}

#[test]
fn commit_return_keeps_quote_soft_break_and_successive_empty_paragraphs_can_be_removed() {
    let mut rt = runtime();
    for code_points in [false, true] {
        seed(&mut rt, &["ab"]);
        for _ in 0..3 {
            commit(&mut rt, "\n");
        }
        assert_eq!(texts(&rt), ["ab", "", "", ""]);
        for count in (1..=3).rev() {
            delete(&mut rt, code_points, 1, 0);
            assert_eq!(texts(&rt), ["ab", "", ""][..count]);
        }
        assert_eq!(rt.selection_range(), (2, 2));

        seed(&mut rt, &[""]);
        rt.app.update(|cx| {
            rt.view()
                .update(cx, |view, _, cx| {
                    view.edit_page(cx, |page| {
                        page.add_block(
                            "quote",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Quote,
                                text: "ab".into(),
                            },
                            Some("local-note"),
                            Some(1),
                            1000,
                        )
                    })
                    .unwrap();
                })
                .unwrap();
        });
        select(&mut rt, 1, 2, 2);
        commit(&mut rt, "\n");
        assert_eq!(texts(&rt), ["", "ab\n"]);
        assert_eq!(rt.selection_range(), (3, 3));
    }
}

#[test]
fn ime_delete_and_commit_apply_in_order_to_the_current_caret() {
    let mut rt = runtime();
    seed(&mut rt, &["teh"]);
    select(&mut rt, 0, 1, 3);
    assert!(rt.dispatch_key_code(KEYCODE_DEL, false, false, false));
    commit(&mut rt, "he");
    assert_eq!(texts(&rt), ["the"]);
    assert_eq!(rt.selection_range(), (3, 3));

    for code_points in [false, true] {
        for (blocks, caret, before, after, expected, end) in [
            (&["ab"][..], 2, 1, 0, &["abd"][..], 3),
            (&["ab"][..], 1, 0, 1, &["acd"][..], 3),
            (&["ab", ""][..], 0, 1, 0, &["ab", "d"][..], 1),
        ] {
            seed(&mut rt, blocks);
            select(&mut rt, blocks.len() - 1, caret, caret);
            commit(&mut rt, "c");
            delete(&mut rt, code_points, before, after);
            commit(&mut rt, "d");
            assert_eq!(texts(&rt), expected);
            assert_eq!(rt.selection_range(), (end, end));
        }
    }
}

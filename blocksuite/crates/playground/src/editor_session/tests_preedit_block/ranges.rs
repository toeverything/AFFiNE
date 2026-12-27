use blocksuite_playground_doc::awareness::TextSelectionState;

use super::*;

#[test]
fn android_preedit_replaces_text_inside_a_block_in_utf16() {
    use Step::*;

    let session = Headless::open(kinds_doc(0));
    apply(&session, &Caret("plain", 10));

    let checks = [
        (
            Mark("beta", Some(6..10), Some(4..4)),
            "alpha beta gamma",
            Some(6..10),
            10..10,
            "alpha beta gamma",
        ),
        (
            Mark("😀你", None, Some(2..3)),
            "alpha 😀你 gamma",
            Some(6..9),
            8..9,
            "alpha beta gamma",
        ),
        (
            Commit("😀你"),
            "alpha 😀你 gamma",
            None,
            9..9,
            "alpha 😀你 gamma",
        ),
    ];
    for (step, shown, marked, selected, stored) in checks {
        apply(&session, &step);
        session.frame();
        session.run(|view, w, cx| {
            let (text, _) = view.page().unwrap().read_editable_text("plain").unwrap();
            assert_eq!(view.display_text().as_deref(), Some(shown), "{step:?}");
            assert_eq!(view.marked_text_range(w, cx), marked, "{step:?}");
            assert_eq!(
                view.selected_text_range(false, w, cx).unwrap().range,
                selected,
                "{step:?}",
            );
            assert_eq!(
                text.delta,
                [TextDeltaOp::Insert {
                    insert: TextInsert::Text(stored.into()),
                    format: None,
                }],
                "{step:?}",
            );
            let awareness = &view.document().awareness;
            let payload = awareness.get_payload(awareness.local_client_id()).unwrap();
            let offset = if marked.is_some() { 10 } else { 9 };
            let key = format!("{HOME_PAGE_ID}:native");
            assert_eq!(
                payload.selection_v2[&key],
                [json!(TextSelectionState::caret("plain", offset))],
                "{step:?}",
            );
        });
    }
}

#[test]
fn preedit_switches_between_single_block_range_and_page_copy() {
    use Step::*;

    let steps = [
        Caret("plain", 6),
        Mark("ni", None, None),
        Cancel,
        Select(("plain", 6), ("bold", 2)),
        Mark("ni", None, None),
        Cancel,
        Select(("parent", 3), ("leaf", 2)),
        Mark("ni", None, None),
        Cancel,
        Caret("bold", 2),
        Mark("你", None, None),
    ];
    for (end, expected) in [
        (2, ShownPreedit::Block("plain".into())),
        (3, ShownPreedit::None),
        (
            5,
            ShownPreedit::Range {
                block_id: "plain".into(),
                hidden: vec!["wrap".into(), "bidi".into(), "bold".into()],
            },
        ),
        (6, ShownPreedit::None),
        (8, ShownPreedit::Page),
        (9, ShownPreedit::None),
        (11, ShownPreedit::Block("bold".into())),
    ] {
        let steps = &steps[..end];
        let (incremental, cold, shown) = run_both(|| kinds_doc(0), steps);
        assert_eq!(shown, expected, "{steps:?}");
        assert_eq!(incremental, cold, "{steps:?}");
    }
}

#[test]
fn formatted_line_typing_ime_undo_redo_updates_selection() {
    let mut doc = DocState::new("formatted-line-ime", 84).expect("doc");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Formatted Line", 0)
        .expect("page");
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Formatted Line".into(),
        },
        None,
        None,
        0,
    )
    .expect("root");
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        0,
    )
    .expect("note");
    page.add_block("p", paragraph("alpha"), Some("note"), None, 0)
        .expect("p");
    page.apply_text_delta(
        "p",
        "prop:text",
        &[TextDeltaOp::Retain {
            retain: 5,
            format: Some([("bold".to_string(), Any::True)].into_iter().collect()),
        }],
        0,
    )
    .expect("bold");
    page.stop_capturing().expect("stop");

    let view = Headless::open(doc);
    apply(&view, &Step::Caret("p", 2));
    view.frame();

    // Continuous typing inside one 500 ms capture window.
    view.run(|v, w, cx| {
        v.replace_text_in_range(None, "X", w, cx);
        v.replace_text_in_range(None, "Y", w, cx);
    });
    view.frame();
    view.run(|v, _, _| {
        assert_eq!(v.block_text("p"), Some("alXYpha"));
        assert_eq!(
            v.editor.selection,
            Some(DocumentSelection::caret(DocPoint::new("p", 4)))
        );
    });

    // Advance the test clock past the 500 ms capture window for a separate IME undo step.
    view.platform
        .advance_clock(std::time::Duration::from_millis(600));
    apply(&view, &Step::Mark("n", None, None));
    view.frame();
    apply(&view, &Step::Mark("ni", None, None));
    view.frame();
    view.run(|v, w, cx| v.unmark_text(w, cx));
    view.frame();
    view.run(|v, _, _| {
        assert_eq!(v.block_text("p"), Some("alXYnipha"));
        assert_eq!(
            v.editor.selection,
            Some(DocumentSelection::caret(DocPoint::new("p", 6)))
        );
    });

    // Undo IME commit, then undo continuous typing.
    apply(&view, &Step::Undo);
    view.frame();
    view.run(|v, _, _| {
        assert_eq!(v.block_text("p"), Some("alXYpha"));
        assert_eq!(
            v.editor.selection,
            Some(DocumentSelection::caret(DocPoint::new("p", 4)))
        );
    });
    apply(&view, &Step::Undo);
    view.frame();
    view.run(|v, _, _| {
        assert_eq!(v.block_text("p"), Some("alpha"));
        assert_eq!(
            v.editor.selection,
            Some(DocumentSelection::caret(DocPoint::new("p", 2)))
        );
    });

    // Redo both steps and verify selection advances at each step.
    view.run(|v, w, cx| v.history(true, w, cx).expect("redo 1"));
    view.frame();
    view.run(|v, _, _| {
        assert_eq!(v.block_text("p"), Some("alXYpha"));
        assert_eq!(
            v.editor.selection,
            Some(DocumentSelection::caret(DocPoint::new("p", 4)))
        );
    });
    view.run(|v, w, cx| v.history(true, w, cx).expect("redo 2"));
    view.frame();
    view.run(|v, _, _| {
        assert_eq!(v.block_text("p"), Some("alXYnipha"));
        assert_eq!(
            v.editor.selection,
            Some(DocumentSelection::caret(DocPoint::new("p", 6)))
        );
    });
}

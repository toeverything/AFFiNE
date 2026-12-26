//! Cross-block IME composition under remote block reordering (`reparent_block`)
//! and formatted-line typing/IME undo-redo selection checks.

use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use ui::EntityInputHandler as _;
use y_octo::{Any, TextDeltaOp};

use super::*;

#[derive(Clone, Copy, Debug)]
enum Container {
    Page,
    EdgelessNote,
    EdgelessText,
}

#[derive(Clone, Copy, Debug)]
enum Trigger {
    Unmark,
    Blur,
}

fn reparent_doc(container: Container) -> (DocState, &'static str) {
    let mut doc = DocState::new("reparent-order-ime", 83).expect("doc");
    doc.workspace
        .create_page(HOME_PAGE_ID, "Reparent Order", 0)
        .expect("page");
    let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
    let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
        page.add_block(id, spec, parent, None, 0).expect("block");
    };
    add(
        "root",
        BlockSpec::Page {
            title: "Reparent Order".into(),
        },
        None,
    );
    add("surface", BlockSpec::Surface, Some("root"));
    add(
        "note",
        BlockSpec::Note {
            xywh: Some("[40,60,520,420]".into()),
        },
        Some("root"),
    );
    let parent_id = match container {
        Container::Page | Container::EdgelessNote => "note",
        Container::EdgelessText => {
            add(
                "et",
                BlockSpec::EdgelessText {
                    xywh: Some("[40,600,300,200]".into()),
                },
                Some("surface"),
            );
            add("note_filler", paragraph("in note"), Some("note"));
            "et"
        }
    };
    add("p", paragraph("alpha"), Some(parent_id));
    add("q", paragraph("omega"), Some(parent_id));
    add("z", paragraph("last"), Some(parent_id));
    page.stop_capturing().expect("stop");
    (doc, parent_id)
}

fn child_order_and_texts(
    view: &PlaygroundView,
    parent_id: &str,
) -> (Vec<String>, Vec<(String, String)>) {
    let snap = view.page_snapshot().expect("snapshot");
    let parent = snap.block(parent_id).expect("container");
    let ids = parent.children.iter().map(|n| n.id.clone()).collect();
    let texts = parent
        .children
        .iter()
        .map(|n| {
            let text = match &n.content {
                BlockContent::Paragraph { text, .. } => text.plain.clone(),
                other => format!("{other:?}"),
            };
            (n.id.clone(), text)
        })
        .collect();
    (ids, texts)
}

#[test]
fn cross_block_ime_remote_reparent_order_reversal_preserves_middle_block_and_preview() {
    let cases = [
        (Container::Page, "page"),
        (Container::EdgelessNote, "edgeless-note"),
        (Container::EdgelessText, "edgeless-text"),
    ];
    let directions = [
        ("forward", ("p", 2u64), ("q", 2u64)),
        ("backward", ("q", 2u64), ("p", 2u64)),
    ];
    let triggers = [("unmark", Trigger::Unmark), ("blur", Trigger::Blur)];

    for (container, c_name) in cases {
        for (dir_name, from, to) in directions {
            for (trig_name, trigger) in triggers {
                let label = format!("{c_name}/{dir_name}/{trig_name}");
                let (doc, parent_id) = reparent_doc(container);
                let view = Headless::open(doc);
                if !matches!(container, Container::Page) {
                    view.run(|v, _, cx| {
                        v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
                        v.set_edgeless_camera(-100.0, -100.0, 0.8, cx);
                    });
                    view.frame();
                    view.run(|v, w, cx| {
                        assert!(v.edgeless_begin_inline_edit(parent_id, w, cx), "{label}");
                    });
                    view.frame();
                }

                apply(&view, &Step::Select(from, to));
                apply(&view, &Step::Mark("n", None, None));
                view.frame();

                // Remote peer moves `p` after `z`, reversing `p, q, z` -> `q, z, p`.
                remote(&view, |peer| {
                    peer.reparent_block("p", parent_id, parent_id, 2, 6)
                        .expect("reparent");
                });
                view.frame();

                // Capture preview before commit (must stay non-empty and match `p:2`).
                let preview = view.run(|v, _, _| match container {
                    Container::Page => v
                        .body_text_preedit()
                        .map(|pre| (pre.block_id, pre.text.plain, pre.hidden_blocks.is_empty())),
                    Container::EdgelessNote | Container::EdgelessText => {
                        v.preedit_snapshot().map(|snap| {
                            let text_of = |id: &str| match &snap.block(id).expect(id).content {
                                BlockContent::Paragraph { text, .. } => text.plain.clone(),
                                other => format!("{other:?}"),
                            };
                            (
                                "p".into(),
                                format!("{}|{}|{}", text_of("p"), text_of("q"), text_of("z")),
                                true,
                            )
                        })
                    }
                });

                // Trigger commit via `unmark_text` or `release_selection_on_blur`.
                view.run(|v, w, cx| match trigger {
                    Trigger::Unmark => v.unmark_text(w, cx),
                    Trigger::Blur => v.release_selection_on_blur(w, cx),
                });
                view.frame();

                let (ids, texts) = view.run(|v, _, _| child_order_and_texts(v, parent_id));
                let expected_preview = Some((
                    "p".to_string(),
                    if matches!(container, Container::Page) {
                        "alnpha".to_string()
                    } else {
                        "alnpha|omega|last".to_string()
                    },
                    true,
                ));
                let expected_ids = vec!["q".to_string(), "z".to_string(), "p".to_string()];
                let expected_texts = vec![
                    ("q".to_string(), "omega".to_string()),
                    ("z".to_string(), "last".to_string()),
                    ("p".to_string(), "alnpha".to_string()),
                ];
                assert_eq!(
                    (preview, ids, texts),
                    (expected_preview, expected_ids, expected_texts),
                    "{label}: preview and committed blocks"
                );
                let sel = view.run(|v, _, _| v.editor.selection.clone());
                assert_eq!(
                    sel,
                    Some(DocumentSelection::caret(DocPoint::new("p", 3))),
                    "{label}: selection after commit"
                );

                // Single Undo reverts only the local IME commit and keeps peer reorder.
                apply(&view, &Step::Undo);
                view.frame();
                let (undo_ids, undo_texts) =
                    view.run(|v, _, _| child_order_and_texts(v, parent_id));
                assert_eq!(undo_ids, vec!["q", "z", "p"], "{label}: order after undo");
                assert_eq!(
                    undo_texts,
                    vec![
                        ("q".into(), "omega".into()),
                        ("z".into(), "last".into()),
                        ("p".into(), "alpha".into()),
                    ],
                    "{label}: texts after undo"
                );
            }
        }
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
    page.add_block(
        "p",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "alpha".into(),
        },
        Some("note"),
        None,
        0,
    )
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

    // Continuous typing inside one capture window.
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

    // Separate undo step for IME composition and commit.
    view.run(|v, _, _| {
        v.editor.last_typing = None;
    });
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

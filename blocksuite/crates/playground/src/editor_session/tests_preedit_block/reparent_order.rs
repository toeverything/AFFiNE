//! Cross-block IME composition under remote block reordering (`reparent_block`)
//! and explicit single-block composing regions under cross-block selections.

use blocksuite_playground_doc::{read::BlockContent, schema::BlockSpec};
use ui::EntityInputHandler as _;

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
fn explicit_composing_region_under_backward_cross_block_selection_survives_remote_edit() {
    let cases: [(&str, &str, Range<usize>, bool, Option<&str>, &str); 5] = [
        ("insert-z/unmark-prefix", "al", 0..2, false, None, "alpha"),
        ("insert-z/unmark-word", "alpha", 0..5, false, None, "alpha"),
        (
            "insert-z/commit-replace",
            "al",
            0..2,
            false,
            Some("你"),
            "你pha",
        ),
        ("delete-q/unmark-prefix", "al", 0..2, true, None, "alpha"),
        (
            "delete-q/commit-replace",
            "al",
            0..2,
            true,
            Some("你"),
            "你pha",
        ),
    ];
    for (name, mark_text, mark_range, delete_q, commit_text, expected_p) in cases {
        let (doc, parent_id) = reparent_doc(Container::Page);
        let view = Headless::open(doc);

        // Backward cross-block selection (`q:2 -> p:2`), then Android `setComposingRegion`
        // marks an explicit range inside the focus block `p`.
        let expected_range = mark_range.start as u64..mark_range.end as u64;
        apply(&view, &Step::Select(("q", 2), ("p", 2)));
        apply(&view, &Step::Mark(mark_text, Some(mark_range), Some(2..2)));
        view.frame();

        if delete_q {
            // Peer deletes `q`, which is outside `pre.replacement` (`p:0..2`).
            apply(&view, &Step::RemoteDelete("q"));
        } else {
            // Unrelated peer edit in `z` must not collapse `pre.replacement` to a caret.
            apply(&view, &Step::RemoteInsert("z", 0, "!"));
        }
        view.frame();

        assert_eq!(
            view.run(|v, _, _| v.composed_range()),
            Some(("p".into(), expected_range)),
            "{name}: composed_range must remain on the explicit range in p"
        );

        match commit_text {
            None => view.run(|v, w, cx| v.unmark_text(w, cx)),
            Some(text) => apply(&view, &Step::Commit(text)),
        }
        view.frame();

        let (ids, texts) = view.run(|v, _, _| child_order_and_texts(v, parent_id));
        if delete_q {
            assert_eq!(ids, vec!["p", "z"], "{name}: block order");
            assert_eq!(
                texts,
                vec![("p".into(), expected_p.into()), ("z".into(), "last".into())],
                "{name}: committed texts"
            );
        } else {
            assert_eq!(ids, vec!["p", "q", "z"], "{name}: block order");
            assert_eq!(
                texts,
                vec![
                    ("p".into(), expected_p.into()),
                    ("q".into(), "omega".into()),
                    ("z".into(), "!last".into()),
                ],
                "{name}: committed texts"
            );
        }
    }
}

#[test]
fn drag_handle_start_commits_active_preedit() {
    use crate::overlays::OverlayEvent;

    let events: [(&str, OverlayEvent); 2] = [
        ("drag-start", OverlayEvent::DragStart("p".into())),
        (
            "drag-handle-press",
            OverlayEvent::DragHandlePress {
                block_id: "p".into(),
                anchor: (10.0, 10.0),
            },
        ),
    ];
    for (name, event) in events {
        let (doc, parent_id) = reparent_doc(Container::Page);
        let view = Headless::open(doc);

        apply(&view, &Step::Caret("p", 2));
        apply(&view, &Step::Mark("n", None, None));
        view.frame();

        view.run(|v, w, cx| v.dispatch_overlay(event, w, cx));
        view.frame();

        let (preedit_active, dragged_block, texts) = view.run(|v, _, _| {
            (
                v.editor.preedit.is_some(),
                v.overlays.dragged_block().map(str::to_owned),
                child_order_and_texts(v, parent_id).1,
            )
        });
        assert!(
            !preedit_active,
            "{name}: active preedit must commit on drag"
        );
        assert_eq!(
            dragged_block.as_deref(),
            Some("p"),
            "{name}: surviving block starts drag"
        );
        assert_eq!(
            texts,
            vec![
                ("p".into(), "alnpha".into()),
                ("q".into(), "omega".into()),
                ("z".into(), "last".into()),
            ],
            "{name}: committed text before drag"
        );
    }

    let cross_block_events: [(&str, OverlayEvent); 2] = [
        (
            "cross-block/drag-start",
            OverlayEvent::DragStart("q".into()),
        ),
        (
            "cross-block/drag-handle-press",
            OverlayEvent::DragHandlePress {
                block_id: "q".into(),
                anchor: (10.0, 10.0),
            },
        ),
    ];
    for (name, event) in cross_block_events {
        let (doc, parent_id) = reparent_doc(Container::Page);
        let view = Headless::open(doc);

        apply(&view, &Step::Select(("p", 2), ("q", 2)));
        apply(&view, &Step::Mark("n", None, None));
        view.frame();

        view.run(|v, w, cx| v.dispatch_overlay(event, w, cx));
        view.frame();

        let (preedit_active, dragged_block, (ids, texts)) = view.run(|v, _, _| {
            (
                v.editor.preedit.is_some(),
                v.overlays.dragged_block().map(str::to_owned),
                child_order_and_texts(v, parent_id),
            )
        });
        assert!(
            !preedit_active,
            "{name}: cross-block preedit must commit on drag"
        );
        assert_eq!(
            dragged_block, None,
            "{name}: merged-away block must not start a ghost drag"
        );
        assert_eq!(ids, vec!["p", "z"], "{name}: merged block order");
        assert_eq!(
            texts,
            vec![("p".into(), "alnega".into()), ("z".into(), "last".into())],
            "{name}: committed cross-block text"
        );
    }
}

#[test]
fn add_block_below_commits_active_preedit() {
    use crate::overlays::OverlayEvent;

    // Single-block active preedit commits before inserting the new paragraph below.
    {
        let (doc, parent_id) = reparent_doc(Container::Page);
        let view = Headless::open(doc);

        apply(&view, &Step::Caret("p", 2));
        apply(&view, &Step::Mark("n", None, None));
        view.frame();

        view.run(|v, w, cx| v.dispatch_overlay(OverlayEvent::AddBlockBelow("p".into()), w, cx));
        view.frame();

        let (preedit_active, sel, (ids, texts)) = view.run(|v, _, _| {
            (
                v.editor.preedit.is_some(),
                v.editor.selection.clone(),
                child_order_and_texts(v, parent_id),
            )
        });
        assert!(
            !preedit_active,
            "single-block: active preedit must commit on AddBlockBelow"
        );
        assert_eq!(ids.len(), 4, "single-block: new paragraph inserted");
        assert_eq!(ids[0], "p");
        assert_eq!(ids[2], "q");
        assert_eq!(ids[3], "z");
        let new_id = ids[1].clone();
        assert_eq!(
            texts,
            vec![
                ("p".into(), "alnpha".into()),
                (new_id.clone(), String::new()),
                ("q".into(), "omega".into()),
                ("z".into(), "last".into()),
            ],
            "single-block: committed text and inserted empty paragraph"
        );
        assert_eq!(
            sel,
            Some(DocumentSelection::caret(DocPoint::new(&new_id, 0))),
            "single-block: caret moves into the new paragraph"
        );

        // One Undo reverts only the inserted empty paragraph while keeping the committed preedit.
        apply(&view, &Step::Undo);
        view.frame();
        let (undo_ids, undo_texts) = view.run(|v, _, _| child_order_and_texts(v, parent_id));
        assert_eq!(
            undo_ids,
            vec!["p", "q", "z"],
            "single-block undo: must remove only the inserted paragraph"
        );
        assert_eq!(
            undo_texts,
            vec![
                ("p".into(), "alnpha".into()),
                ("q".into(), "omega".into()),
                ("z".into(), "last".into()),
            ],
            "single-block undo: preedit committed before AddBlockBelow must remain"
        );
    }

    // Cross-block active preedit merges away `q`; AddBlockBelow("q") commits and aborts insert
    // in both Page and Edgeless Active Note containers.
    for (container, name) in [
        (Container::Page, "page"),
        (Container::EdgelessNote, "active-note"),
    ] {
        let (doc, parent_id) = reparent_doc(container);
        let view = Headless::open(doc);
        if matches!(container, Container::EdgelessNote) {
            view.run(|v, _, cx| {
                v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
                v.set_edgeless_camera(-100.0, -100.0, 0.8, cx);
            });
            view.frame();
            view.run(|v, w, cx| {
                assert!(v.edgeless_begin_inline_edit(parent_id, w, cx), "{name}");
            });
            view.frame();
        }

        apply(&view, &Step::Select(("p", 2), ("q", 2)));
        apply(&view, &Step::Mark("n", None, None));
        view.frame();

        view.run(|v, w, cx| v.dispatch_overlay(OverlayEvent::AddBlockBelow("q".into()), w, cx));
        view.frame();

        let (preedit_active, (ids, texts)) = view.run(|v, _, _| {
            (
                v.editor.preedit.is_some(),
                child_order_and_texts(v, parent_id),
            )
        });
        assert!(
            !preedit_active,
            "{name} cross-block: active preedit must commit on AddBlockBelow"
        );
        assert_eq!(
            ids,
            vec!["p", "z"],
            "{name} cross-block: merged-away target must not insert a ghost block"
        );
        assert_eq!(
            texts,
            vec![("p".into(), "alnega".into()), ("z".into(), "last".into())],
            "{name} cross-block: committed text preserved"
        );
    }
}

#[test]
fn collapsed_preedit_after_remote_reorder_continues_marking_and_commits_or_cancels() {
    for (name, commit) in [("unmark", true), ("cancel", false)] {
        let (doc, parent_id) = reparent_doc(Container::Page);
        let view = Headless::open(doc);

        apply(&view, &Step::Select(("q", 2), ("p", 2)));
        apply(&view, &Step::Mark("n", None, None));
        view.frame();

        remote(&view, |peer| {
            peer.reparent_block("p", parent_id, parent_id, 2, 6)
                .expect("reparent");
        });
        view.frame();

        // Continue composing after collapse to `p:2`: `pre.backward` must stay false.
        apply(&view, &Step::Mark("ni", None, None));
        view.frame();
        view.run(|v, _, _| {
            let pre = v.editor.preedit.as_ref().expect("preedit");
            assert!(!pre.backward, "{name}: pre.backward must stay false");
            let shown = v.body_text_preedit().expect("preview");
            assert_eq!(shown.block_id, "p", "{name}: preview block");
            assert_eq!(shown.text.plain, "alnipha", "{name}: preview text");
            assert!(shown.hidden_blocks.is_empty(), "{name}: hidden blocks");
        });

        if commit {
            view.run(|v, w, cx| v.unmark_text(w, cx));
        } else {
            apply(&view, &Step::Cancel);
        }
        view.frame();

        let (ids, texts) = view.run(|v, _, _| child_order_and_texts(v, parent_id));
        assert_eq!(ids, vec!["q", "z", "p"], "{name}: order");
        assert_eq!(
            texts,
            vec![
                ("q".into(), "omega".into()),
                ("z".into(), "last".into()),
                ("p".into(), if commit { "alnipha" } else { "alpha" }.into()),
            ],
            "{name}: final texts"
        );
        let expected_offset = if commit { 4 } else { 2 };
        let sel = view.run(|v, _, _| v.editor.selection.clone());
        assert_eq!(
            sel,
            Some(DocumentSelection::caret(DocPoint::new(
                "p",
                expected_offset
            ))),
            "{name}: selection"
        );
    }
}

use blocksuite_playground_doc::{
    read::TextAlign as BlockAlign,
    schema::{BlockSpec, ListType, ParagraphType},
};
use ui::Direction;
use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

use super::{MarkState, tests::with_view};
use crate::{
    DocState, PlaygroundView,
    block_flow::{FlowKind, FlowLayout, FlowRect},
    editor_session::{DocPoint, DocumentSelection},
};

fn reference_block_selection_format(
    view: &PlaygroundView,
    layout: &FlowLayout,
) -> Option<(FlowRect, MarkState, Option<BlockAlign>)> {
    let page = view.page()?;
    let mut selected: std::collections::HashSet<&str> = view
        .editor
        .block_selection
        .iter()
        .map(String::as_str)
        .collect();
    let fallback_align = if layout.direction == Direction::Rtl {
        BlockAlign::Right
    } else {
        BlockAlign::Left
    };
    let mut bounds: Option<(f32, f32, f32, f32)> = None;
    let mut shared_align: Option<Option<BlockAlign>> = None;
    let mut marks: Option<MarkState> = None;
    let mut marks_absorbed = false;

    for block in &layout.blocks {
        if !selected.remove(block.block_id.as_str()) {
            continue;
        }
        if matches!(block.body.kind, FlowKind::Paragraph(_) | FlowKind::List(_)) {
            let r = block.rect();
            bounds = Some(match bounds {
                None => (r.x, r.y, r.right(), r.bottom()),
                Some((l, t, rb, b)) => {
                    (l.min(r.x), t.min(r.y), rb.max(r.right()), b.max(r.bottom()))
                }
            });
            let own = block
                .body
                .text
                .as_ref()
                .map_or(fallback_align, |t| t.layout.block_align());
            super::merge_shared_alignment(&mut shared_align, own);

            if !marks_absorbed && !block.body.plain.is_empty() {
                let len = block.body.plain.encode_utf16().count();
                if len > 0
                    && let Ok((text, _)) = page.read_editable_text(&block.block_id)
                {
                    let slice = super::marks_in_range(&text, 0, len);
                    let next = super::intersect_marks(marks, slice);
                    if next.is_all_cleared() {
                        marks_absorbed = true;
                    }
                    marks = Some(next);
                }
            }
        }
        if selected.is_empty() {
            break;
        }
    }
    let (left, top, right, bottom) = bounds?;
    let anchor_world = FlowRect::new(left, top, right - left, bottom - top);
    Some((
        anchor_world,
        marks.unwrap_or_default(),
        shared_align.flatten(),
    ))
}

#[test]
fn block_selection_format_indexed_fast_path_matches_linear_oracle_across_edge_cases() {
    with_view(Direction::Ltr, |app, window, headless_win| {
        const TOTAL_BLOCKS: usize = 10_000;
        let mut doc = DocState::new("bulk-10k", 93).expect("doc");
        doc.workspace
            .create_page("bulk-10k", "Bulk 10k", 1)
            .expect("create page");
        let page = doc.workspace.page_mut("bulk-10k").expect("page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Bulk 10k".into(),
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

        let mut specs = Vec::with_capacity(TOTAL_BLOCKS);
        let mut bold_ids = Vec::new();
        for i in 0..TOTAL_BLOCKS {
            let id = format!("b{i}");
            let spec = if i == 9520 {
                BlockSpec::Divider
            } else if i == 9521 {
                BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: format!("List item {i}"),
                    checked: false,
                    order: None,
                }
            } else {
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Paragraph {i}"),
                }
            };
            if (9600..9650).contains(&i) {
                bold_ids.push(id.clone());
            }
            specs.push((id, spec));
        }
        for (idx, (id, spec)) in specs.into_iter().enumerate() {
            page.add_block(&id, spec, Some("note"), None, 10 + idx as u64)
                .expect("add block");
        }
        let bold_attrs = TextAttributes::from([("bold".to_string(), Any::True)]);
        for (idx, id) in bold_ids.iter().enumerate() {
            let len = format!("Paragraph {}", 9600 + idx).encode_utf16().count() as u64;
            page.apply_text_delta(
                id,
                "prop:text",
                &[TextDeltaOp::Retain {
                    retain: len,
                    format: Some(bold_attrs.clone()),
                }],
                20_000 + idx as u64,
            )
            .expect("bold");
        }
        page.set_block_prop(
            "b9525",
            "prop:textAlign",
            SessionValue::Any(Any::String("center".into())),
            30_000,
        )
        .expect("align");
        page.apply_text_delta(
            "b9521",
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: 4,
                    format: Some(TextAttributes::from([(
                        "link".to_string(),
                        Any::String("https://affine.pro".into()),
                    )])),
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("中文".into()),
                    format: None,
                },
            ],
            30_001,
        )
        .expect("link");

        app.update(|cx| {
            window
                .update(cx, |view, _w, cx| {
                    view.set_document(doc, cx);
                })
                .expect("setup");
        });
        headless_win.request_frame();

        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    let layout = view.flow_layout().expect("layout");
                    assert!(layout.blocks.len() >= TOTAL_BLOCKS);
                    assert!(view.page_snapshot().expect("snap").ensure_indexed());

                    let cases: Vec<(&str, Vec<String>)> = vec![
                        ("single_tail", vec!["b9999".into()]),
                        (
                            "plain_50_tail",
                            (9500..9550).map(|i| format!("b{i}")).collect(),
                        ),
                        (
                            "all_bold_50",
                            (9600..9650).map(|i| format!("b{i}")).collect(),
                        ),
                        (
                            "duplicate_ids",
                            vec![
                                "b9600".into(),
                                "b9601".into(),
                                "b9600".into(),
                                "b9601".into(),
                            ],
                        ),
                        (
                            "mixed_missing_ids",
                            vec![
                                "missing-a".into(),
                                "b9600".into(),
                                "missing-b".into(),
                                "b9601".into(),
                            ],
                        ),
                        (
                            "all_missing_ids",
                            vec!["missing-a".into(), "missing-b".into()],
                        ),
                        (
                            "mixed_paragraph_list_divider",
                            vec!["b9519".into(), "b9520".into(), "b9521".into()],
                        ),
                        (
                            "marks_absorbed_mixed_align",
                            vec!["b9500".into(), "b9600".into(), "b9525".into()],
                        ),
                        (
                            "linear_fallback_select_all",
                            (0..TOTAL_BLOCKS).map(|i| format!("b{i}")).collect(),
                        ),
                    ];

                    for (label, ids) in cases {
                        view.set_block_selection(ids, false, w, cx);
                        let actual = view.compute_block_selection_format(&layout);
                        let expected = reference_block_selection_format(view, &layout);
                        assert_eq!(actual, expected, "case={label}");
                        if label == "all_bold_50" {
                            assert!(actual.as_ref().expect("bold").1.bold);
                        }
                        if label == "marks_absorbed_mixed_align" {
                            assert_eq!(actual.as_ref().expect("mixed").2, None);
                        }
                    }

                    // Cross-block text selection over paragraph, list, and link matches baseline.
                    view.change_selection(
                        DocumentSelection {
                            anchor: DocPoint::new("b9519", 2),
                            focus: DocPoint::new("b9521", 6),
                        },
                        w,
                        cx,
                    );
                    let sel = view.editor.selection.clone().expect("sel");
                    let (marks, align) = view
                        .read_selection_format(&sel, &layout)
                        .expect("read selection format");
                    assert!(!marks.bold);
                    assert_eq!(align, Some(BlockAlign::Left));
                    let page_text = view
                        .selected_page_text(&sel, &layout)
                        .expect("selected page text");
                    assert_eq!(page_text.len(), 2);
                    assert_eq!(page_text[1].links.len(), 1);
                    assert_eq!(page_text[1].links[0].2, "https://affine.pro");
                })
                .expect("verify");
        });
    });
}

#[test]
fn snapshot_editable_rich_text_guard_rejects_non_text_prop_and_stops_after_miss() {
    with_view(Direction::Ltr, |app, window, headless_win| {
        let mut doc = DocState::new("guard-doc", 94).expect("doc");
        doc.workspace
            .create_page("guard-doc", "Guard", 1)
            .expect("create page");
        let page = doc.workspace.page_mut("guard-doc").expect("page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Guard".into(),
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
        // Add >= 64 blocks so `PageSnapshot::ensure_indexed()` returns true.
        for i in 0..80 {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Line {i}"),
                },
                Some("note"),
                None,
                10 + i as u64,
            )
            .expect("p");
        }
        // Replace `p10`'s `prop:text` Y.Text with a plain string so `read_editable_rich_text`
        // returns an error while `PageSnapshot` still decodes `BlockContent::Paragraph { text }`.
        page.set_block_prop(
            "p10",
            "prop:text",
            SessionValue::Any(Any::String("Non-YText string".into())),
            200,
        )
        .expect("set string prop:text");

        app.update(|cx| {
            window
                .update(cx, |view, _w, cx| {
                    view.set_document(doc, cx);
                })
                .expect("setup");
        });
        headless_win.request_frame();

        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    let layout = view.flow_layout().expect("layout");
                    let snap = view.page_snapshot().expect("snap");
                    assert!(snap.ensure_indexed());
                    assert!(!snap.has_trimmed_text("p10"));
                    assert!(snap.has_trimmed_text("p11"));

                    // Non-Y.Text `prop:text` skips snapshot reuse and matches
                    // `page.read_editable_rich_text("p10")` returning an error.
                    let mut snap_opt = Some(snap);
                    assert!(
                        super::editable_rich_text_from_snapshot(&mut snap_opt, "p10").is_none()
                    );
                    assert!(
                        snap_opt.is_some(),
                        "present block without Y.Text keeps snapshot active"
                    );
                    assert!(
                        super::editable_rich_text_from_snapshot(&mut snap_opt, "p11").is_some()
                    );

                    // A missing block ID disables snapshot probing to prevent repeated linear walks.
                    assert!(
                        super::editable_rich_text_from_snapshot(&mut snap_opt, "missing-id")
                            .is_none()
                    );
                    assert!(
                        snap_opt.is_none(),
                        "miss must disable further snapshot probes"
                    );

                    view.change_selection(
                        DocumentSelection {
                            anchor: DocPoint::new("p10", 0),
                            focus: DocPoint::new("p10", 4),
                        },
                        w,
                        cx,
                    );
                    let sel = view.editor.selection.clone().expect("sel");
                    assert!(view.read_selection_format(&sel, &layout).is_none());
                    assert!(view.selected_page_text(&sel, &layout).is_none());
                })
                .expect("verify");
        });
    });
}

#[test]
fn stale_view_snapshot_reads_live_page_snapshot_in_format_readers() {
    with_view(Direction::Ltr, |app, window, headless_win| {
        let mut doc = DocState::new("stale-snap-doc", 95).expect("doc");
        doc.workspace
            .create_page("stale-snap-doc", "Stale", 1)
            .expect("create page");
        let page = doc.workspace.page_mut("stale-snap-doc").expect("page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Stale".into(),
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
        // Add 80 blocks so `PageSnapshot::ensure_indexed()` returns true.
        for i in 0..80 {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Line {i}"),
                },
                Some("note"),
                None,
                10 + i as u64,
            )
            .expect("p");
        }

        app.update(|cx| {
            window
                .update(cx, |view, _w, cx| {
                    view.set_document(doc, cx);
                })
                .expect("setup");
        });
        headless_win.request_frame();

        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    let layout = view.flow_layout().expect("layout");
                    assert!(view.page_snapshot().expect("snap").ensure_indexed());

                    // Mutate `p10` directly in `page` without refreshing `view.snapshot`.
                    let bold_attrs = TextAttributes::from([("bold".to_string(), Any::True)]);
                    view.page_mut()
                        .expect("page")
                        .apply_text_delta(
                            "p10",
                            "prop:text",
                            &[
                                TextDeltaOp::Delete { delete: 7 },
                                TextDeltaOp::Insert {
                                    insert: TextInsert::Text("Live 10".into()),
                                    format: Some(bold_attrs),
                                },
                            ],
                            500,
                        )
                        .expect("mutate p10");

                    // Confirm `view.page_snapshot()` still holds the stale text and marks.
                    let stale_snap = view.page_snapshot().expect("stale snap");
                    let mut stale_opt = Some(stale_snap);
                    let stale_text = super::editable_rich_text_from_snapshot(&mut stale_opt, "p10")
                        .expect("stale p10");
                    assert_eq!(stale_text.plain, "Line 10");
                    assert!(!super::marks_in_range(stale_text, 0, 7).bold);

                    let live_text = view
                        .page()
                        .expect("page")
                        .read_editable_rich_text("p10")
                        .expect("live p10");
                    assert_eq!(live_text.plain, "Live 10");
                    let expected_marks = super::marks_in_range(&live_text, 0, 7);
                    assert!(expected_marks.bold);

                    view.change_selection(
                        DocumentSelection {
                            anchor: DocPoint::new("p10", 0),
                            focus: DocPoint::new("p10", 7),
                        },
                        w,
                        cx,
                    );
                    let sel = view.editor.selection.clone().expect("sel");
                    let (marks, _) = view
                        .read_selection_format(&sel, &layout)
                        .expect("read selection format");
                    assert_eq!(marks, expected_marks);

                    let page_text = view
                        .selected_page_text(&sel, &layout)
                        .expect("selected page text");
                    assert_eq!(page_text.len(), 1);
                    assert_eq!(page_text[0].text, live_text.plain);

                    view.set_block_selection(vec!["p10".into()], false, w, cx);
                    let (_, block_marks, _) = view
                        .compute_block_selection_format(&layout)
                        .expect("compute block selection format");
                    assert_eq!(block_marks, expected_marks);
                })
                .expect("verify");
        });
    });
}

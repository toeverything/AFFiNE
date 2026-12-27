use blocksuite_playground_doc::{
    DocError, DocResult,
    comment::{comment_spans, inline_comment_key, inline_comments},
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use y_octo::{Any, SessionOriginKind, SessionTxOrigin, TextAttributes, TextDeltaOp};

fn seed_page_with_paragraph(text: &str) -> DocResult<PageDocSession> {
    let mut seed = PageDocSession::new("doc-1", 99)?;
    seed.add_block(
        "root",
        BlockSpec::Page {
            title: "Title".into(),
        },
        None,
        None,
        1,
    )?;
    seed.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )?;
    seed.add_block(
        "p1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        },
        Some("note"),
        None,
        3,
    )?;
    let mut page = PageDocSession::new("doc-1", 1)?;
    page.apply_remote_update_v1(&seed.encode_update_v1()?)?;
    Ok(page)
}

fn collect_comments(page: &PageDocSession, block_id: &str) -> DocResult<Vec<(String, bool)>> {
    let (rich, _) = page.read_editable_text(block_id)?;
    Ok(rich
        .delta
        .iter()
        .filter_map(|op| match op {
            TextDeltaOp::Insert {
                format: Some(attrs),
                ..
            } => Some(
                inline_comments(attrs)
                    .map(|(id, open)| (id.to_owned(), open))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect())
}

#[test]
fn undo_reverts_text_and_preserves_untracked_comment_then_redo_restores_text() -> DocResult {
    for (initial_comment, updated_value, expected_after) in [
        (None, Any::True, vec![("c1".to_owned(), true)]),
        (Some(Any::True), Any::False, vec![("c1".to_owned(), false)]),
        (Some(Any::True), Any::Null, vec![]),
    ] {
        let mut page = seed_page_with_paragraph("hello ")?;
        if let Some(seed_val) = initial_comment {
            page.format_text(
                "p1",
                "prop:text",
                0,
                5,
                TextAttributes::from([(inline_comment_key("c1"), seed_val)]),
                5,
            )?;
            page.stop_capturing()?;
        }

        page.insert_text("p1", "prop:text", 6, "world", 100)?;
        let commit = page
            .untracked_edit(|page| {
                page.format_text_untracked(
                    "p1",
                    "prop:text",
                    0,
                    5,
                    TextAttributes::from([(inline_comment_key("c1"), updated_value.clone())]),
                )?;
                Ok(())
            })?
            .expect("untracked commit");
        assert_eq!(commit.origin_kind, SessionOriginKind::LocalUntracked);

        assert!(page.undo()?.is_some());
        let (after_undo, _) = page.read_editable_text("p1")?;
        assert_eq!(after_undo.plain, "hello ");
        assert_eq!(collect_comments(&page, "p1")?, expected_after);

        assert!(page.redo()?.is_some());
        let (after_redo, _) = page.read_editable_text("p1")?;
        assert_eq!(after_redo.plain, "hello world");
        assert_eq!(collect_comments(&page, "p1")?, expected_after);
    }

    // Deleting commented text (0..5) then undoing restores both the text and the comment mark.
    let mut page = seed_page_with_paragraph("hello world")?;
    let commit = page
        .format_text_untracked(
            "p1",
            "prop:text",
            0,
            5,
            TextAttributes::from([(inline_comment_key("c1"), Any::True)]),
        )?
        .expect("untracked attach");
    assert_eq!(commit.origin_kind, SessionOriginKind::LocalUntracked);
    page.remove_text("p1", "prop:text", 0, 5, 100)?;
    assert_eq!(page.read_editable_text("p1")?.0.plain, " world");
    assert!(page.undo()?.is_some());
    assert_eq!(page.read_editable_text("p1")?.0.plain, "hello world");
    assert_eq!(
        collect_comments(&page, "p1")?,
        vec![("c1".to_owned(), true)]
    );
    assert!(page.redo()?.is_some());
    assert_eq!(page.read_editable_text("p1")?.0.plain, " world");
    Ok(())
}

#[test]
fn untracked_comment_edit_preserves_non_empty_redo_stack() -> DocResult {
    for (seed, target, expected) in [
        (None, Any::True, vec![("c1".to_owned(), true)]),
        (Some(Any::True), Any::False, vec![("c1".to_owned(), false)]),
        (Some(Any::True), Any::Null, vec![]),
    ] {
        let mut page = seed_page_with_paragraph("hello")?;
        if let Some(seed_val) = seed {
            page.format_text_untracked(
                "p1",
                "prop:text",
                0,
                5,
                TextAttributes::from([(inline_comment_key("c1"), seed_val)]),
            )?;
        }
        page.insert_text("p1", "prop:text", 5, "!", 100)?;
        assert!(page.undo()?.is_some());
        assert!(page.can_redo());

        page.untracked_edit(|page| {
            page.format_text_untracked(
                "p1",
                "prop:text",
                0,
                5,
                TextAttributes::from([(inline_comment_key("c1"), target.clone())]),
            )?;
            Ok(())
        })?;

        assert!(page.can_redo(), "untracked edit must not clear redo stack");
        assert!(page.redo()?.is_some());
        let (rich, _) = page.read_editable_text("p1")?;
        assert_eq!(rich.plain, "hello!");
        assert_eq!(collect_comments(&page, "p1")?, expected);
    }
    Ok(())
}

#[test]
fn untracked_edit_preserves_typing_coalesce_window_and_deletion_capture() -> DocResult {
    for comment_value in [Any::True, Any::False, Any::Null] {
        let mut page = seed_page_with_paragraph("base")?;
        if comment_value != Any::True {
            page.format_text_untracked(
                "p1",
                "prop:text",
                0,
                4,
                TextAttributes::from([(inline_comment_key("c1"), Any::True)]),
            )?;
        }

        page.insert_text("p1", "prop:text", 4, "a", 1_000)?;
        page.untracked_edit(|page| {
            page.format_text_untracked(
                "p1",
                "prop:text",
                0,
                4,
                TextAttributes::from([(inline_comment_key("c1"), comment_value.clone())]),
            )?;
            Ok(())
        })?;
        page.insert_text("p1", "prop:text", 5, "b", 1_150)?;
        page.untracked_edit(|page| {
            page.format_text_untracked(
                "p1",
                "prop:text",
                0,
                4,
                TextAttributes::from([(inline_comment_key("c2"), Any::True)]),
            )?;
            Ok(())
        })?;
        page.insert_text("p1", "prop:text", 6, "c", 1_300)?;

        assert!(page.undo()?.is_some());
        let (rich, _) = page.read_editable_text("p1")?;
        assert_eq!(rich.plain, "base");
        assert!(
            !page.can_undo(),
            "typing within 500ms must stay coalesced across untracked edits"
        );
    }

    // Verify untracked_edit does not clear `last_text_deletion` for empty edgeless-text cleanup.
    let mut page = seed_page_with_paragraph("keep")?;
    page.add_block(
        "et",
        BlockSpec::EdgelessText { xywh: None },
        Some("root"),
        None,
        10,
    )?;
    page.add_block(
        "et_p",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "x".into(),
        },
        Some("et"),
        None,
        11,
    )?;
    page.stop_capturing()?;

    page.remove_text("et_p", "prop:text", 0, 1, 2_000)?;
    page.untracked_edit(|page| {
        page.format_text_untracked(
            "p1",
            "prop:text",
            0,
            4,
            TextAttributes::from([(inline_comment_key("c3"), Any::True)]),
        )?;
        Ok(())
    })?;
    let snap = page.read_page_snapshot()?;
    let et_node = snap.block("et").expect("edgeless text node");
    assert_eq!(page.text_deletion_time(et_node), Some(2_000));
    page.remove_empty_edgeless_text("et", 2_100)?;
    assert!(page.undo()?.is_some());
    let (et_text, _) = page.read_editable_text("et_p")?;
    assert_eq!(et_text.plain, "x");
    Ok(())
}

#[test]
fn untracked_edit_rejects_nested_transactions_without_side_effects() -> DocResult {
    enum Case {
        StructuralEdit,
        NestedUntracked,
        TrackedInsideUntracked,
        RawTrackedTx,
        FormatUnTrackedInsideRawTracked,
    }

    for case in [
        Case::StructuralEdit,
        Case::NestedUntracked,
        Case::TrackedInsideUntracked,
        Case::RawTrackedTx,
        Case::FormatUnTrackedInsideRawTracked,
    ] {
        let mut page = seed_page_with_paragraph("hello")?;
        let before_v1 = page.encode_update_v1()?;
        let before_rev = page.revision();
        let before_undo = (page.can_undo(), page.can_redo());

        let result = match case {
            Case::StructuralEdit => page
                .structural_edit(100, |p| {
                    p.untracked_edit(|inner| {
                        inner.format_text_untracked(
                            "p1",
                            "prop:text",
                            0,
                            5,
                            TextAttributes::from([(inline_comment_key("c1"), Any::True)]),
                        )?;
                        Ok(())
                    })?;
                    Ok(())
                })
                .map(|_| ()),
            Case::NestedUntracked => page
                .untracked_edit(|p| {
                    p.untracked_edit(|inner| {
                        inner.format_text_untracked(
                            "p1",
                            "prop:text",
                            0,
                            5,
                            TextAttributes::from([(inline_comment_key("c1"), Any::True)]),
                        )?;
                        Ok(())
                    })?;
                    Ok(())
                })
                .map(|_| ()),
            Case::TrackedInsideUntracked => page
                .untracked_edit(|p| {
                    p.structural_edit(100, |s| {
                        s.insert_text("p1", "prop:text", 0, "X", 100)?;
                        Ok(())
                    })?;
                    Ok(())
                })
                .map(|_| ()),
            Case::RawTrackedTx => {
                page.inner_mut().begin_tx(SessionTxOrigin::Tracked)?;
                let err = page.untracked_edit(|inner| {
                    inner.format_text_untracked(
                        "p1",
                        "prop:text",
                        0,
                        5,
                        TextAttributes::from([(inline_comment_key("c1"), Any::True)]),
                    )?;
                    Ok(())
                });
                let _ = page.inner_mut().commit_tx()?;
                err.map(|_| ())
            }
            Case::FormatUnTrackedInsideRawTracked => {
                page.inner_mut().begin_tx(SessionTxOrigin::Tracked)?;
                let err = page.format_text_untracked(
                    "p1",
                    "prop:text",
                    0,
                    5,
                    TextAttributes::from([(inline_comment_key("c1"), Any::True)]),
                );
                let _ = page.inner_mut().commit_tx()?;
                err.map(|_| ())
            }
        };

        assert!(matches!(result, Err(DocError::InvalidState(_))));
        assert_eq!(page.tx_depth(), 0);
        assert_eq!(page.encode_update_v1()?, before_v1);
        assert_eq!(
            (page.can_undo(), page.can_redo()),
            before_undo,
            "failed nested call must not alter undo/redo state"
        );
        if matches!(
            case,
            Case::StructuralEdit | Case::NestedUntracked | Case::TrackedInsideUntracked
        ) {
            assert_eq!(page.revision(), before_rev);
        }
    }
    Ok(())
}

#[test]
fn untracked_edit_diffs_and_updates_sync_to_remote_peers() -> DocResult {
    let cases = [
        (None, Any::True, vec![("c1".to_owned(), true)]),
        (Some(Any::True), Any::False, vec![("c1".to_owned(), false)]),
        (Some(Any::True), Any::Null, vec![]),
    ];

    for (seed, target, expected) in cases {
        let mut peer_a = seed_page_with_paragraph("hello world")?;
        if let Some(seed_val) = seed {
            peer_a.format_text_untracked(
                "p1",
                "prop:text",
                0,
                5,
                TextAttributes::from([(inline_comment_key("c1"), seed_val)]),
            )?;
        }

        let mut peer_b = PageDocSession::new("doc-1", 2)?;
        peer_b.apply_remote_update_v1(&peer_a.encode_update_v1()?)?;
        let mut peer_c = PageDocSession::new("doc-1", 3)?;
        peer_c.apply_remote_update_v1(&peer_a.encode_update_v1()?)?;

        let sv_before = peer_a.encode_state_vector_v1()?;
        let commit = peer_a
            .untracked_edit(|page| {
                page.format_text_untracked(
                    "p1",
                    "prop:text",
                    0,
                    5,
                    TextAttributes::from([(inline_comment_key("c1"), target.clone())]),
                )?;
                Ok(())
            })?
            .expect("untracked commit");
        assert_eq!(commit.origin_kind, SessionOriginKind::LocalUntracked);
        assert!(!commit.update.is_empty());

        let diff = peer_a.encode_diff_v1(&sv_before)?;
        assert!(!diff.is_empty());
        peer_b.apply_remote_update_v1(&commit.update)?;
        peer_c.apply_remote_update_v1(&diff)?;

        for peer in [&peer_a, &peer_b, &peer_c] {
            assert_eq!(collect_comments(peer, "p1")?, expected);
            assert!(!peer.can_undo());
            assert!(!peer.can_redo());
        }
    }
    Ok(())
}

#[test]
fn comment_spans_and_untracked_updates_preserve_existing_attrs_and_skip_null_or_matching()
-> DocResult {
    let mut page = seed_page_with_paragraph("hello world")?;
    page.format_text(
        "p1",
        "prop:text",
        0,
        5,
        TextAttributes::from([
            ("bold".into(), Any::True),
            (inline_comment_key("c1"), Any::True),
            (inline_comment_key("other"), Any::True),
        ]),
        10,
    )?;
    // Write an explicit Any::Null attribute on "world" so the delta contains a Null entry.
    page.format_text(
        "p1",
        "prop:text",
        6,
        5,
        TextAttributes::from([
            ("italic".into(), Any::True),
            (inline_comment_key("c1"), Any::True),
        ]),
        11,
    )?;
    page.format_text(
        "p1",
        "prop:text",
        6,
        5,
        TextAttributes::from([(inline_comment_key("c1"), Any::Null)]),
        12,
    )?;
    page.stop_capturing()?;

    let key = inline_comment_key("c1");
    let snap = page.read_page_snapshot()?;
    let root = snap.root.as_ref().expect("root");

    // Same value (Any::True) and Null span ("world") must both be skipped.
    assert!(comment_spans(root, &key, &Any::True).is_empty());

    // Resolving c1 only touches "hello" (0..5), skipping Null "world" and preserving bold/other.
    let resolve_spans = comment_spans(root, &key, &Any::False);
    assert_eq!(resolve_spans, vec![("p1".to_owned(), 0, 5)]);

    let commit = page.untracked_edit(|page| {
        for (block, start, len) in &resolve_spans {
            page.format_text_untracked(
                block,
                "prop:text",
                *start,
                *len,
                TextAttributes::from([(key.clone(), Any::False)]),
            )?;
        }
        Ok(())
    })?;
    assert!(commit.is_some());

    let (rich, _) = page.read_editable_text("p1")?;
    let hello_attrs = match &rich.delta[0] {
        TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } => attrs,
        other => panic!("unexpected op: {other:?}"),
    };
    assert_eq!(hello_attrs.get("bold"), Some(&Any::True));
    assert_eq!(
        hello_attrs.get(&inline_comment_key("other")),
        Some(&Any::True)
    );
    assert_eq!(hello_attrs.get(&key), Some(&Any::False));
    Ok(())
}

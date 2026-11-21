use y_octo::{Any, SessionValue, TextAttributes};

use crate::{
    DocResult,
    schema::{BlockSpec, ListType, ParagraphType},
    session::{PageDocSession, block_target, children_target, history_origin::HistorySpliceOrigin},
};

fn para(text: &str) -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: text.into(),
    }
}

fn note_page(paragraphs: &[(&str, &str)]) -> DocResult<PageDocSession> {
    let mut page = PageDocSession::new("direct-page", 1)?;
    page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        1,
    )?;
    for (id, text) in paragraphs {
        page.add_block(*id, para(text), Some("note"), None, 1)?;
    }
    page.session
        .clear_stack_history(page.undo_stack_id, true, true)?;
    Ok(page)
}

#[test]
fn direct_split_and_merge_error_paths_leave_doc_and_history_untouched() -> DocResult {
    // 1. Out-of-bounds UTF-16, surrogate pair split, duplicate ID, non-text spec, missing parent.
    let mut page = note_page(&[("p1", "a😀b"), ("p2", "tail")])?;
    page.add_block("orphan", para("alone"), None, None, 2)?;
    page.session
        .clear_stack_history(page.undo_stack_id, true, true)?;

    // Warm clean_topology before error checks.
    assert!(
        page.split_text_block("p2", "p3", 2, para(""), 10)?
            .is_some()
    );
    assert!(!page.has_validation_shadow());
    page.session
        .clear_stack_history(page.undo_stack_id, true, true)?;

    let before_bytes = page.encode_update_v1()?;
    let before_commits = page.local_commits();

    let bad_splits: Vec<(&str, &str, u64, BlockSpec)> = vec![
        ("p1", "dup-oob", 99, para("")),
        ("p1", "dup-surrogate", 2, para("")),
        ("p1", "p2", 1, para("")),
        ("p1", "non-text", 1, BlockSpec::Divider),
        ("orphan", "orphan-new", 1, para("")),
        ("missing", "missing-new", 0, para("")),
    ];
    for (block_id, new_id, offset, spec) in bad_splits {
        assert!(
            page.split_text_block(block_id, new_id, offset, spec, 20)
                .is_err(),
            "expected split({block_id}, {new_id}, {offset}) to fail"
        );
        assert_eq!(page.encode_update_v1()?, before_bytes);
        assert_eq!(page.local_commits(), before_commits);
        assert!(!page.can_undo());
    }

    // Bad merges: missing parent/child, non-text block.
    page.add_block("div", BlockSpec::Divider, Some("note"), None, 25)?;
    page.session
        .clear_stack_history(page.undo_stack_id, true, true)?;
    let before_merge_bytes = page.encode_update_v1()?;
    let before_merge_commits = page.local_commits();
    for (target, source, parent) in [
        ("p1", "div", "note"),
        ("div", "p1", "note"),
        ("p1", "p2", "wrong-parent"),
        ("p1", "missing", "note"),
    ] {
        assert!(
            page.merge_with_previous_text_block(target, source, parent, 30)
                .is_err(),
            "expected merge({target}, {source}, {parent}) to fail"
        );
        assert_eq!(page.encode_update_v1()?, before_merge_bytes);
        assert_eq!(page.local_commits(), before_merge_commits);
        assert!(!page.can_undo());
    }
    Ok(())
}

#[test]
fn direct_split_and_merge_fallback_on_multi_parent_and_duplicate_children() -> DocResult {
    // Duplicate child entry in parent's sys:children must fall back and deduplicate safely.
    let mut dup_page = note_page(&[("p1", "hello"), ("p2", "world")])?;
    dup_page.inner_mut().array_push(
        &children_target("note"),
        vec![SessionValue::Any(Any::String("p1".into()))],
    )?;
    dup_page.split_text_block("p1", "p1b", 2, para(""), 10)?;
    let snap = dup_page.read_page_snapshot()?;
    let note = snap.block("note").unwrap();
    let ids: Vec<&str> = note.children.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["p1", "p1b", "p2"]);
    assert_eq!(snap, dup_page.read_page_snapshot_uncached()?);

    // Multi-parent block must fall back to slow path (no clean single-parent shortcut).
    let mut mp_page = note_page(&[("p1", "first"), ("p2", "second")])?;
    mp_page.add_block(
        "note-a",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )?;
    // Warm cache on clean state first, then inject multi-parent via inner_mut.
    mp_page.split_text_block("p1", "p1x", 2, para(""), 3)?;
    mp_page.inner_mut().array_push(
        &children_target("note-a"),
        vec![SessionValue::Any(Any::String("p2".into()))],
    )?;
    mp_page.merge_with_previous_text_block("p1x", "p2", "note", 4)?;
    let mp_snap = mp_page.read_page_snapshot()?;
    assert_eq!(mp_snap, mp_page.read_page_snapshot_uncached()?);
    Ok(())
}

#[test]
fn direct_same_ms_enter_and_backspace_isolate_undo_redo_and_restore_selection() -> DocResult {
    let mut page = note_page(&[("p1", "hello world")])?;
    // Type into p1 at t=100, then Enter at same t=100, then Backspace at same t=100.
    page.splice_editable_text("p1", &[(5..5, "!")], 100)?;
    let before_enter = page.capture_selection_snapshot("p1", 6, "p1", 6)?;
    assert!(
        page.split_text_block("p1", "p2", 6, para(""), 100)?
            .is_some()
    );
    assert!(!page.has_validation_shadow());
    assert!(page.set_undo_selection_snapshot(before_enter.clone())?);

    let before_bs = page.capture_selection_snapshot("p2", 0, "p2", 0)?;
    let (join, commit) = page.merge_with_previous_text_block("p1", "p2", "note", 100)?;
    assert_eq!(join, 6);
    assert!(commit.is_some());
    assert!(!page.has_validation_shadow());
    assert!(page.set_undo_selection_snapshot(before_bs.clone())?);
    assert_eq!(page.read_editable_text("p1")?.0.plain, "hello! world");
    assert_eq!(
        page.read_page_snapshot()?,
        page.read_page_snapshot_uncached()?
    );

    // Undo 1: undoes Backspace only -> restores p2 and selection at (p2, 0).
    let u1 = page.undo()?.expect("undo backspace");
    assert_eq!(
        u1.selection_meta
            .as_ref()
            .and_then(|s| page.resolve_selection_snapshot(s).ok().flatten())
            .map(|r| (r.anchor, r.focus)),
        Some((("p2".into(), 0), ("p2".into(), 0)))
    );
    assert_eq!(page.read_editable_text("p1")?.0.plain, "hello!");
    assert_eq!(page.read_editable_text("p2")?.0.plain, " world");

    // Undo 2: undoes Enter only -> restores p1="hello! world" and selection at (p1, 6).
    let u2 = page.undo()?.expect("undo enter");
    assert_eq!(
        u2.selection_meta
            .as_ref()
            .and_then(|s| page.resolve_selection_snapshot(s).ok().flatten())
            .map(|r| (r.anchor, r.focus)),
        Some((("p1".into(), 6), ("p1".into(), 6)))
    );
    assert_eq!(page.read_editable_text("p1")?.0.plain, "hello! world");
    assert!(page.read_page_snapshot()?.block("p2").is_none());

    // Undo 3: undoes typing "!" -> restores "hello world".
    assert!(page.undo()?.is_some());
    assert_eq!(page.read_editable_text("p1")?.0.plain, "hello world");
    assert!(!page.can_undo());

    // Redo all three steps.
    assert!(page.redo()?.is_some());
    assert_eq!(page.read_editable_text("p1")?.0.plain, "hello! world");
    assert!(page.redo()?.is_some());
    assert_eq!(page.read_editable_text("p1")?.0.plain, "hello!");
    assert_eq!(page.read_editable_text("p2")?.0.plain, " world");
    assert!(page.redo()?.is_some());
    assert_eq!(page.read_editable_text("p1")?.0.plain, "hello! world");
    assert!(page.read_page_snapshot()?.block("p2").is_none());
    assert!(!page.can_redo());
    Ok(())
}

#[test]
fn direct_split_and_merge_converge_across_two_replicas() -> DocResult {
    let mut a = note_page(&[("p1", "alpha beta"), ("p2", "gamma delta")])?;
    let mut b = PageDocSession::new(a.guid(), 2)?;
    b.apply_remote_update_v1(&a.encode_update_v1()?)?;
    // Warm both caches.
    let _ = a.read_page_snapshot()?;
    let _ = b.read_page_snapshot()?;

    let c1 = a.split_text_block("p1", "a-new", 6, para(""), 10)?.unwrap();
    let c2 = b.split_text_block("p2", "b-new", 6, para(""), 11)?.unwrap();
    let (_, c3) = a.merge_with_previous_text_block("p1", "a-new", "note", 12)?;
    let c3 = c3.unwrap();

    b.apply_remote_update_v1(&c1.update)?;
    b.apply_remote_update_v1(&c3.update)?;
    a.apply_remote_update_v1(&c2.update)?;

    assert_eq!(a.read_page_snapshot()?, b.read_page_snapshot()?);
    assert_eq!(a.read_page_snapshot()?, a.read_page_snapshot_uncached()?);
    assert_eq!(b.read_page_snapshot()?, b.read_page_snapshot_uncached()?);
    Ok(())
}

#[test]
fn direct_ops_interleaved_with_structural_edit_keep_validation_shadow_synced() -> DocResult {
    let run = |drop_shadow: bool| -> DocResult<_> {
        let mut page = note_page(&[("p1", "one two"), ("p2", "three")])?;
        // Prime cached ValidationShadow (< 2 MiB doc).
        page.structural_edit(5, |p| {
            p.splice_editable_text("p1", &[(7..7, "!")], 5).map(drop)
        })?;
        assert!(page.has_validation_shadow());
        if drop_shadow {
            *page.validation_shadow.get_mut() = None;
        }
        // Direct fast-path split and merge must feed queue_validation_delta.
        page.split_text_block("p1", "p1b", 4, para(""), 10)?;
        page.merge_with_previous_text_block("p1b", "p2", "note", 20)?;
        // Subsequent structural_edit_checked replays queued deltas on cached shadow.
        page.structural_edit_checked(
            30,
            None,
            |p| {
                p.add_block("div", BlockSpec::Divider, Some("note"), None, 30)
                    .map(drop)
            },
            |validated, _| {
                let snap = validated.read_page_snapshot()?;
                assert_eq!(validated.read_editable_text("p1")?.0.plain, "one ");
                assert_eq!(validated.read_editable_text("p1b")?.0.plain, "two!three");
                assert!(snap.block("p2").is_none());
                assert!(snap.block("div").is_some());
                Ok(())
            },
        )?;
        Ok((page.encode_update_v1()?, page.read_page_snapshot()?))
    };
    assert_eq!(run(false)?, run(true)?);
    Ok(())
}

#[test]
fn nested_structural_edit_and_edgeless_text_backspace_use_slow_path_without_regression() -> DocResult
{
    // 1. Nested structural_edit (bare URL auto-link + Enter split).
    let mut page = note_page(&[("p1", "https://affine.pro next")])?;
    let mut attrs = TextAttributes::new();
    attrs.insert("link".into(), Any::String("https://affine.pro".into()));
    let commit = page.structural_edit(10, move |p| {
        p.format_text("p1", "prop:text", 0, 18, attrs.clone(), 10)?;
        assert!(p.split_text_block("p1", "p2", 18, para(""), 10)?.is_none());
        Ok(())
    })?;
    assert!(commit.is_some());
    assert_eq!(page.read_editable_text("p1")?.0.plain, "https://affine.pro");
    assert_eq!(page.read_editable_text("p2")?.0.plain, " next");
    assert!(page.undo()?.is_some());
    assert!(page.read_page_snapshot()?.block("p2").is_none());

    // 2. Edgeless-text Backspace preserves last_text_deletion capture window semantics.
    let mut ed = PageDocSession::new("ed-direct", 1)?;
    ed.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
    ed.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)?;
    ed.add_block(
        "et",
        BlockSpec::EdgelessText {
            xywh: Some("[0,0,200,80]".into()),
        },
        Some("surf"),
        None,
        1,
    )?;
    ed.add_block("ep1", para("a"), Some("et"), None, 1)?;
    ed.add_block("ep2", para(""), Some("et"), None, 1)?;
    ed.session
        .clear_stack_history(ed.undo_stack_id, true, true)?;

    // Delete last char of ep1, then Backspace ep2 into ep1 -> should coalesce into 1 undo step
    // via join_paragraphs_with_capture, and then remove_empty_edgeless_text joins same step.
    ed.remove_text("ep1", "prop:text", 0, 1, 100)?;
    let (join, commit) = ed.merge_with_previous_text_block("ep1", "ep2", "et", 120)?;
    assert_eq!(join, 0);
    assert!(commit.is_some());
    ed.remove_empty_edgeless_text("et", 140)?;
    assert!(ed.read_page_snapshot()?.block("et").is_none());
    // One undo restores the entire edgeless-text frame with "a".
    assert!(ed.undo()?.is_some());
    assert_eq!(ed.read_editable_text("ep1")?.0.plain, "a");
    assert!(ed.read_page_snapshot()?.block("ep2").is_some());
    assert!(!ed.can_undo());

    // 3. Numbered list sibling falls back and renumbers properly.
    let mut list_page = note_page(&[])?;
    let num = |text: &str, order: i32| BlockSpec::List {
        list_type: ListType::Numbered,
        text: text.into(),
        checked: false,
        order: Some(order),
    };
    list_page.add_block("l1", num("one", 1), Some("note"), None, 1)?;
    list_page.add_block("l2", num("two", 2), Some("note"), None, 1)?;
    list_page.split_text_block("l1", "l1b", 1, num("", 2), 10)?;
    assert_eq!(
        list_page
            .session
            .get_map_value(&block_target("l2"), "prop:order")?,
        Some(y_octo::SessionReadValue::Any(Any::Integer(3)))
    );
    Ok(())
}

#[test]
fn dangling_adjacent_sibling_falls_back_cleanly_on_split_and_merge() -> DocResult {
    // 1. [p1, ghost]: split p1 -> p2 must fall back without ParentNotFound and match uncached.
    let mut split_page = note_page(&[("p1", "hello world")])?;
    split_page.inner_mut().array_push(
        &children_target("note"),
        vec![SessionValue::Any(Any::String("ghost".into()))],
    )?;
    assert!(
        split_page
            .split_text_block("p1", "p2", 5, para(""), 10)?
            .is_some()
    );
    let split_snap = split_page.read_page_snapshot()?;
    assert_eq!(split_snap, split_page.read_page_snapshot_uncached()?);
    let split_ids: Vec<&str> = split_snap
        .block("note")
        .unwrap()
        .children
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(split_ids, vec!["p1", "p2"]);
    assert_eq!(split_page.read_editable_text("p1")?.0.plain, "hello");
    assert_eq!(split_page.read_editable_text("p2")?.0.plain, " world");
    // Raw sys:children preserves the trailing dangling id as the slow path does.
    assert_eq!(
        split_page.unique_children("note")?,
        vec!["p1", "p2", "ghost"]
    );

    // 2. [p1, p2, ghost]: merge p2 into p1 must fall back without ParentNotFound.
    let mut merge_page = note_page(&[("p1", "hello"), ("p2", " world")])?;
    merge_page.inner_mut().array_push(
        &children_target("note"),
        vec![SessionValue::Any(Any::String("ghost".into()))],
    )?;
    let (join, commit) = merge_page.merge_with_previous_text_block("p1", "p2", "note", 20)?;
    assert_eq!(join, 5);
    assert!(commit.is_some());
    let merge_snap = merge_page.read_page_snapshot()?;
    assert_eq!(merge_snap, merge_page.read_page_snapshot_uncached()?);
    let merge_ids: Vec<&str> = merge_snap
        .block("note")
        .unwrap()
        .children
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(merge_ids, vec!["p1"]);
    assert_eq!(merge_page.read_editable_text("p1")?.0.plain, "hello world");
    assert_eq!(merge_page.unique_children("note")?, vec!["p1", "ghost"]);
    Ok(())
}

#[test]
fn warm_clean_topology_clears_after_remote_reparent_and_undo() -> DocResult {
    // 1. Remote reparent clears warm clean_topology before next split and merge.
    let mut a = note_page(&[("p1", "alpha"), ("p2", "beta")])?;
    a.add_block(
        "note-b",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )?;
    let mut b = PageDocSession::new(a.guid(), 2)?;
    b.apply_remote_update_v1(&a.encode_update_v1()?)?;

    // Warm clean_topology on a via direct split + merge.
    a.split_text_block("p1", "p1w", 2, para(""), 10)?;
    a.merge_with_previous_text_block("p1", "p1w", "note", 11)?;

    // Peer b reparents p2 from note to note-b.
    let reparent_commit = b.reparent_block("p2", "note", "note-b", 0, 12)?.unwrap();
    a.apply_remote_update_v1(&reparent_commit.update)?;

    // Subsequent split and merge on a must operate on p2's new parent (note-b).
    a.split_text_block("p2", "p3", 2, para(""), 20)?;
    assert_eq!(a.unique_children("note")?, vec!["p1"]);
    assert_eq!(a.unique_children("note-b")?, vec!["p2", "p3"]);
    a.merge_with_previous_text_block("p2", "p3", "note-b", 21)?;
    assert_eq!(a.unique_children("note-b")?, vec!["p2"]);
    assert_eq!(a.read_editable_text("p2")?.0.plain, "beta");
    assert_eq!(a.read_page_snapshot()?, a.read_page_snapshot_uncached()?);

    // 2. Undo clears warm clean_topology before next split and merge.
    let mut u = note_page(&[("p1", "one two")])?;
    u.split_text_block("p1", "p2", 4, para(""), 30)?;
    assert!(u.undo()?.is_some());
    assert_eq!(u.unique_children("note")?, vec!["p1"]);
    u.split_text_block("p1", "p3", 3, para(""), 40)?;
    assert_eq!(u.unique_children("note")?, vec!["p1", "p3"]);
    assert_eq!(u.read_editable_text("p1")?.0.plain, "one");
    assert_eq!(u.read_editable_text("p3")?.0.plain, " two");
    u.merge_with_previous_text_block("p1", "p3", "note", 41)?;
    assert_eq!(u.unique_children("note")?, vec!["p1"]);
    assert_eq!(u.read_editable_text("p1")?.0.plain, "one two");
    assert_eq!(u.read_page_snapshot()?, u.read_page_snapshot_uncached()?);
    Ok(())
}

#[test]
fn reorder_history_checks_live_children_when_origin_is_stale() -> DocResult {
    let ids: Vec<String> = (0..8).map(|i| format!("p{i}")).collect();
    let seed: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), "text")).collect();
    // The block moves from slot 6 to slot 2. A wrong slot or a peer edit must stop the splice.
    for (case, slots, matched) in [
        ("exact origin", (6, 2), true),
        ("wrong target slot", (5, 2), false),
        ("wrong source slot", (6, 3), false),
        ("target slot out of range", (99, 2), false),
        ("equal slots", (2, 2), false),
        ("peer insert in range", (6, 2), false),
        ("peer delete in range", (6, 2), false),
        ("peer insert before range", (6, 2), false),
    ] {
        let mut page = note_page(&seed)?;
        page.read_page_snapshot()?;
        page.reparent_block("p6", "note", "note", 2, 10)?.unwrap();
        page.read_page_snapshot()?;
        let mut peer = PageDocSession::new(page.guid(), 2)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let edit = match case {
            "peer insert in range" => {
                peer.add_block("new", para("new"), Some("note"), Some(4), 20)?
            }
            "peer delete in range" => peer.delete_block_subtree("note", "p3", 20)?,
            "peer insert before range" => {
                peer.add_block("new", para("new"), Some("note"), Some(0), 20)?
            }
            _ => None,
        };
        if let Some(edit) = edit {
            page.apply_remote_update_v1(&edit.update)?;
            page.read_page_snapshot()?;
        }
        let origins = page.history_splice_origins.get_mut();
        origins.clear();
        origins.push_direct(HistorySpliceOrigin::Reorder {
            parent_id: "note".into(),
            block_id: "p6".into(),
            before_slot: slots.0,
            after_slot: slots.1,
        });
        assert!(page.undo()?.is_some());
        assert_eq!(
            page.take_last_history_topology_patch().is_some(),
            matched,
            "{case}"
        );
        assert_eq!(
            page.read_page_snapshot()?,
            page.read_page_snapshot_uncached()?,
            "{case}"
        );
    }
    Ok(())
}

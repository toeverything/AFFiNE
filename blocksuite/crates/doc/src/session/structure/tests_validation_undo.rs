use y_octo::{
    Any, JwstCodecError, SessionOriginKind, SessionTxOrigin, SessionValue, TextAttributes,
    TextDeltaOp, TextInsert,
};

use crate::{
    DocError, DocResult,
    schema::{BlockSpec, ParagraphType},
    session::{
        PageDocSession, block_target,
        structure::LeafPaste,
        validation_tests::{insert, page},
    },
};

fn shadow_id(page: &PageDocSession) -> Option<u64> {
    page.validation_shadow
        .borrow()
        .as_ref()
        .map(|s| s.page.instance_id())
}

fn replay_shadow_copy(page: &PageDocSession, label: &str) -> DocResult<PageDocSession> {
    let sh = page.validation_shadow.borrow();
    let shadow = sh
        .as_ref()
        .unwrap_or_else(|| panic!("{label}: missing shadow"));
    let mut replayed = page.from_validation_update_v1(&shadow.page.encode_update_v1()?)?;
    for delta in &shadow.pending_deltas {
        let commits = replayed.session.apply_update_v1(delta)?;
        assert!(
            commits
                .iter()
                .all(|c| c.origin_kind != SessionOriginKind::FormattingCleanup),
            "{label}: unexpected FormattingCleanup"
        );
    }
    Ok(replayed)
}

/// Compare the replayed shadow, the live session, and a cold shadow on SV, snapshot, and delete set.
fn assert_shadow_matches_live(page: &PageDocSession, label: &str) -> DocResult {
    let replayed = replay_shadow_copy(page, label)?;
    let cold = page.from_validation_update_v1(&page.encode_update_v1()?)?;

    let live_sv = page.encode_state_vector_v1()?;
    let rep_sv = replayed.encode_state_vector_v1()?;
    let cold_sv = cold.encode_state_vector_v1()?;
    assert_eq!(rep_sv, live_sv, "{label}: shadow vs live SV");
    assert_eq!(cold_sv, live_sv, "{label}: cold vs live SV");

    let live_snap = page.read_page_snapshot_uncached()?;
    assert_eq!(
        replayed.read_page_snapshot_uncached()?,
        live_snap,
        "{label}: snap"
    );
    assert_eq!(
        cold.read_page_snapshot_uncached()?,
        live_snap,
        "{label}: cold snap"
    );

    let live_ds = page.encode_diff_v1(&live_sv)?;
    assert_eq!(replayed.encode_diff_v1(&rep_sv)?, live_ds, "{label}: ds");
    assert_eq!(cold.encode_diff_v1(&cold_sv)?, live_ds, "{label}: cold ds");
    Ok(())
}

fn note_page(count: usize) -> DocResult<PageDocSession> {
    note_page_from(page()?, count)
}

fn note_page_from(mut page: PageDocSession, count: usize) -> DocResult<PageDocSession> {
    page.untracked_edit(|p| {
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        for i in 0..count {
            add_p(
                p,
                &format!("p{i}"),
                &format!("Line {i} text"),
                "note",
                None,
                1,
            )?;
        }
        Ok(())
    })?;
    page.clear_undo_history()?;
    // Warm the shadow with one empty structural edit.
    page.structural_edit(2, |_| Ok(()))?;
    assert!(page.has_validation_shadow());
    Ok(page)
}

fn assert_same_shadow(page: &PageDocSession, expected: u64, label: &str) -> DocResult {
    assert!(page.has_validation_shadow(), "{label}: missing shadow");
    assert_eq!(shadow_id(page), Some(expected), "{label}: id");
    assert_shadow_matches_live(page, label)
}

fn para_spec(text: &str) -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: text.into(),
    }
}

fn add_p(
    p: &mut PageDocSession,
    id: &str,
    text: &str,
    parent: &str,
    slot: Option<u64>,
    t: u64,
) -> DocResult {
    p.add_block(id, para_spec(text), Some(parent), slot, t)
        .map(drop)
}

fn attr(key: &str, val: Any) -> TextAttributes {
    let mut a = TextAttributes::new();
    a.insert(key.into(), val);
    a
}

fn run_both(
    warm: &mut PageDocSession,
    cold: &mut PageDocSession,
    mut f: impl FnMut(&mut PageDocSession) -> DocResult<super::PageCommit>,
) -> DocResult<(Option<Vec<u8>>, Option<Vec<u8>>)> {
    Ok((f(warm)?.map(|x| x.update), f(cold)?.map(|x| x.update)))
}

/// 1. All 6 target paths keep the same shadow across op, undo, redo, and the next structural edit.
#[test]
fn target_undo_scenarios_reuse_validation_shadow_without_rebuilding() -> DocResult {
    for scenario in [
        "move_up",
        "md_divider",
        "split",
        "delete_50",
        "paste_50_middle",
        "structural_edit",
    ] {
        let mut page = note_page(70)?;
        let sid = shadow_id(&page).expect("warm shadow");
        match scenario {
            "move_up" => assert!(
                page.reparent_block("p30", "note", "note", 29, 10)?
                    .is_some()
            ),
            "md_divider" => assert!(
                page.remove_prefix_and_convert_markdown_block(
                    "p20",
                    0,
                    "div-1",
                    BlockSpec::Divider,
                    10,
                )?
                .is_some()
            ),
            "split" => assert!(
                page.split_text_block("p25", "p25-tail", 4, para_spec(""), 10)?
                    .is_some()
            ),
            "delete_50" => {
                let sel: Vec<_> = (10..60).map(|i| ("note".into(), format!("p{i}"))).collect();
                assert!(page.delete_selected_blocks(&sel, None, 10)?.is_some());
            }
            "paste_50_middle" => {
                let ids: Vec<_> = (0..50).map(|i| format!("paste-{i}")).collect();
                let mk = |s: String| TextDeltaOp::Insert {
                    insert: TextInsert::Text(s),
                    format: None,
                };
                let props: Vec<_> = (0..50)
                    .map(|i| {
                        vec![(
                            "prop:text".into(),
                            SessionValue::Text(vec![mk(format!("Pasted {i}"))]),
                        )]
                    })
                    .collect();
                let leaves: Vec<_> = ids
                    .iter()
                    .zip(&props)
                    .map(|(id, p)| (id.as_str(), "affine:paragraph", 3, p.as_slice()))
                    .collect();
                let paste = LeafPaste {
                    block_id: "p35",
                    parent_id: "note",
                    slot: 36,
                    from: 4,
                    end: 4,
                    head: vec![mk("HEAD ".into())],
                    leaves,
                };
                assert!(page.paste_leaves_direct(&paste, 10)?.flatten().is_some());
            }
            "structural_edit" => assert!(
                page.structural_edit(10, |p| {
                    p.add_block("extra", para_spec("extra"), Some("note"), Some(5), 10)
                        .map(drop)
                })?
                .is_some()
            ),
            _ => unreachable!(),
        }
        assert_same_shadow(&page, sid, &format!("{scenario} after op"))?;
        assert!(page.undo()?.is_some(), "{scenario}: undo");
        assert_same_shadow(&page, sid, &format!("{scenario} after undo"))?;
        assert!(page.redo()?.is_some(), "{scenario}: redo");
        assert_same_shadow(&page, sid, &format!("{scenario} after redo"))?;
        assert!(
            page.structural_edit(20, |p| {
                p.add_block("after-hist", para_spec("after"), Some("note"), Some(0), 20)
                    .map(drop)
            })?
            .is_some(),
            "{scenario}: follow-up structural_edit"
        );
        assert_same_shadow(&page, sid, &format!("{scenario} after follow-up"))?;
    }
    Ok(())
}

/// 2. Case A: live GC merges adjacent tombstones while the shadow keeps unmerged deleted items.
#[test]
fn gc_and_tombstone_merge_divergence_preserves_shadow_and_exact_parity() -> DocResult {
    // Use explicit auto_gc(true) while default PageDocSession::new disables auto_gc on y-octo
    // 0.5.1. Switch back to note_page(6) once y-octo 0.5.2 restores `.auto_gc(enable_undo)`.
    let mut gc_page = PageDocSession::new_with_auto_gc("val-page", 1)?;
    gc_page.add_block("root", BlockSpec::Page { title: "A".into() }, None, None, 1)?;
    let mut page = note_page_from(gc_page, 6)?;
    let sid = shadow_id(&page).expect("warm shadow");

    // Seed p1 with 60 ASCII bytes so deleting [4..44] then [0..4] triggers tombstone merge on GC.
    let long_text = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    page.structural_edit(10, |p| {
        p.insert_text("p1", "prop:text", 0, long_text, 10).map(drop)
    })?;
    assert_eq!(shadow_id(&page), Some(sid));

    // Delete 40 bytes (> 32) then 4 adjacent bytes in one structural edit, then undo.
    page.structural_edit(20, |p| {
        p.remove_text("p1", "prop:text", 4, 40, 20)?;
        p.remove_text("p1", "prop:text", 0, 4, 20)?;
        Ok(())
    })?;
    assert_eq!(shadow_id(&page), Some(sid));
    assert!(page.undo()?.is_some());
    assert_eq!(shadow_id(&page), Some(sid));

    // Confirm raw V1 bytes diverge between live (auto_gc) and shadow (auto_gc=false).
    let replayed = replay_shadow_copy(&page, "case A divergence check")?;
    assert_ne!(
        replayed.encode_update_v1()?,
        page.encode_update_v1()?,
        "live GC must merge tombstones so raw V1 bytes differ from shadow"
    );

    // Edit at merge boundaries 0, 4, and 44 and verify shadow reuse and state parity.
    page.structural_edit(30, |p| {
        p.insert_text("p1", "prop:text", 44, "Z", 30)?;
        p.insert_text("p1", "prop:text", 4, "M", 30)?;
        p.insert_text("p1", "prop:text", 0, "A", 30)?;
        Ok(())
    })?;
    assert_same_shadow(&page, sid, "case A after boundary edits")?;

    // Also test subtree deletion followed by undo and a new tracked edit clearing redo.
    page.structural_edit(40, |p| {
        add_p(p, "sub-root", "sub root", "note", Some(2), 40)?;
        add_p(p, "sub-child", "sub child", "sub-root", Some(0), 40)
    })?;
    page.delete_block_subtree("note", "sub-root", 50)?;
    assert!(page.undo()?.is_some());
    page.splice_editable_text("p2", &[(0..0, "GC ")], 60)?;
    assert!(!page.can_redo());
    page.structural_edit(70, |p| add_p(p, "after-gc", "after", "note", Some(3), 70))?;
    assert_same_shadow(&page, sid, "case A after subtree GC")?;

    let before = page.encode_update_v1()?;
    let rejected = page.structural_edit_checked(
        80,
        None,
        |p| add_p(p, "tmp", "tmp", "note", Some(2), 80),
        |_, _| Err(DocError::InvalidState("reject".into())),
    );
    assert!(rejected.is_err());
    assert_eq!(page.encode_update_v1()?, before);
    Ok(())
}

/// 3. Case B: rich text reuses the shadow across history, and FormattingCleanup rebuilds it.
#[test]
fn rich_text_format_reuses_shadow_and_formatting_cleanup_rebuilds_cleanly() -> DocResult {
    let mut page = note_page(3)?;
    let sid = shadow_id(&page).expect("warm shadow");

    let bold = attr("bold", Any::True);
    let unbold = attr("bold", Any::Null);
    let italic = attr("italic", Any::True);
    let link = attr("link", Any::String("https://example.com".into()));

    page.structural_edit(10, |p| {
        p.format_text("p0", "prop:text", 0, 5, bold.clone(), 10)?;
        p.format_text("p0", "prop:text", 3, 5, italic.clone(), 10)?;
        p.format_text("p0", "prop:text", 4, 4, link.clone(), 10)?;
        Ok(())
    })?;
    page.split_text_block("p0", "p0-split", 5, para_spec(""), 20)?;
    assert_eq!(shadow_id(&page), Some(sid));
    assert!(page.undo()?.is_some());
    assert_eq!(shadow_id(&page), Some(sid));
    assert!(page.redo()?.is_some());
    assert_eq!(shadow_id(&page), Some(sid));
    page.structural_edit(30, |p| {
        p.insert_text("p0", "prop:text", 2, "X", 30).map(drop)
    })?;
    assert_same_shadow(&page, sid, "case B rich text")?;

    // Cross-peer overlapping marks trigger FormattingCleanup and drop the shadow.
    let mut a = note_page(1)?;
    let mut b = PageDocSession::new(a.guid(), 2)?;
    b.apply_remote_update_v1(&a.encode_update_v1()?)?;
    a.structural_edit(10, |p| {
        p.format_text("p0", "prop:text", 0, 6, bold.clone(), 10)
            .map(drop)
    })?;
    let b_commit = b
        .structural_edit(10, |p| {
            p.format_text("p0", "prop:text", 0, 6, bold.clone(), 10)
                .map(drop)
        })?
        .unwrap();
    let res = a.apply_remote_update_v1(&b_commit.update)?;
    assert!(
        !res.outbound_updates.is_empty(),
        "expected FormattingCleanup"
    );
    assert!(!a.has_validation_shadow(), "cleanup must drop shadow");
    a.structural_edit(20, |p| {
        p.insert_text("p0", "prop:text", 1, "Y", 20).map(drop)
    })?;
    assert!(a.has_validation_shadow());
    assert_shadow_matches_live(&a, "case B after cross-peer cleanup")?;

    // Deterministic 5-step replay path: undo queues a delta that hits FormattingCleanup in replay.
    let mut rep = note_page(1)?;
    let old_id = shadow_id(&rep).expect("warm shadow");
    rep.structural_edit(10, |p| {
        p.format_text("p0", "prop:text", 0, 2, bold.clone(), 10)
            .map(drop)
    })?;
    rep.structural_edit(20, |p| {
        p.format_text("p0", "prop:text", 0, 1, unbold, 20).map(drop)
    })?;
    rep.format_text_untracked("p0", "prop:text", 0, 1, bold)?;
    assert_eq!(shadow_id(&rep), Some(old_id));
    assert!(rep.undo()?.is_some());
    assert_eq!(shadow_id(&rep), Some(old_id));
    rep.structural_edit(30, |p| {
        p.insert_text("p0", "prop:text", 0, "Z", 30).map(drop)
    })?;
    let new_id = shadow_id(&rep).expect("rebuilt shadow");
    assert_ne!(
        new_id, old_id,
        "replay FormattingCleanup must rebuild shadow"
    );
    assert_shadow_matches_live(&rep, "case B after replay cleanup rebuild")?;
    Ok(())
}

/// 4. Case C and D: remote update after history and checked rollback preserve live bytes.
#[test]
fn remote_update_after_history_and_checked_rollback_preserve_live_bytes() -> DocResult {
    let mut live = note_page(4)?;
    let mut peer = PageDocSession::new(live.guid(), 2)?;
    peer.apply_remote_update_v1(&live.encode_update_v1()?)?;

    live.delete_block_subtree("note", "p2", 10)?;
    assert!(live.undo()?.is_some());
    assert!(live.redo()?.is_some());
    assert!(live.undo()?.is_some());
    assert!(live.has_validation_shadow());

    let peer_update = peer
        .structural_edit(15, |p| {
            p.insert_text("p2", "prop:text", 0, "remote-", 15)?;
            p.add_block("peer-p", para_spec("from peer"), Some("note"), Some(3), 15)?;
            Ok(())
        })?
        .unwrap()
        .update;
    live.apply_remote_update_v1(&peer_update)?;
    assert_shadow_matches_live(&live, "case C after remote update")?;

    let before_bytes = live.encode_update_v1()?;
    let before_snap = live.read_page_snapshot_uncached()?;
    let err = live.structural_edit_checked(
        20,
        None,
        |p| {
            p.insert_text("p2", "prop:text", 0, "local-", 20)?;
            p.add_block("bad", para_spec("bad"), Some("note"), Some(0), 20)?;
            Ok(())
        },
        |p, _| {
            assert!(p.read_page_snapshot()?.block("bad").is_some());
            Err(DocError::InvalidState("check rejected".into()))
        },
    );
    assert!(err.is_err());
    assert!(!live.has_validation_shadow());
    assert_eq!(live.encode_update_v1()?, before_bytes);
    assert_eq!(live.read_page_snapshot_uncached()?, before_snap);
    Ok(())
}

/// 5. Case E: shadow drops at 32 deltas, 64 KiB single delta, and 2 MiB shadow size.
#[test]
fn capacity_thresholds_evict_shadow_at_exact_boundaries() -> DocResult {
    // 5a: 32 pending deltas stay warm and step 33 drops the shadow.
    let mut page = note_page(1)?;
    let sid = shadow_id(&page).expect("warm shadow");
    page.splice_editable_text("p0", &[(0..0, "X")], 10)?;
    page.structural_edit(20, |p| {
        p.insert_text("p0", "prop:text", 0, "0", 20).map(drop)
    })?;
    assert_eq!(shadow_id(&page), Some(sid));
    assert_eq!(
        page.validation_shadow
            .borrow()
            .as_ref()
            .unwrap()
            .pending_deltas
            .len(),
        0
    );

    for step in 1..=32 {
        let res = if step % 2 == 1 {
            page.undo()?
        } else {
            page.redo()?
        };
        assert!(res.is_some(), "step {step}");
        assert_eq!(shadow_id(&page), Some(sid), "step {step} must keep shadow");
    }
    assert!(page.undo()?.is_some(), "step 33");
    assert!(!page.has_validation_shadow(), "step 33 must drop shadow");

    // 5b: one undo delta larger than 64 KiB drops the shadow.
    let mut big_page = note_page(1)?;
    let big_text = "A".repeat(70 * 1024);
    let len = big_text.len() as u64;
    big_page.structural_edit(10, |p| {
        p.insert_text("p0", "prop:text", 0, &big_text, 10).map(drop)
    })?;
    big_page.structural_edit(20, |p| {
        p.remove_text("p0", "prop:text", 0, len, 20).map(drop)
    })?;
    assert!(big_page.has_validation_shadow());
    assert!(big_page.undo()?.unwrap().update.len() > 64 * 1024);
    assert!(
        !big_page.has_validation_shadow(),
        "> 64 KiB undo must drop shadow"
    );

    // 5c: shadow drops once approx_doc_bytes exceeds 2 MiB.
    let mut grow_page = note_page(1)?;
    let chunk = "B".repeat(56 * 1024);
    let mut now = 100u64;
    let mut evicted = false;
    for step in 0..100 {
        if step % 2 == 1 {
            assert!(grow_page.undo()?.is_some());
        }
        grow_page.structural_edit(now, |p| {
            p.insert_text("p0", "prop:text", 0, &chunk, now).map(drop)
        })?;
        now += 1000;
        if !grow_page.has_validation_shadow() {
            evicted = true;
            break;
        }
    }
    assert!(evicted, "shadow must evict past 2 MiB");
    Ok(())
}

/// 6. Case F: self-client replay across undo and redo advances clocks cleanly.
#[test]
fn self_client_replay_after_history_advances_clocks_cleanly() -> DocResult {
    let mut page = note_page(2)?;
    let sid = shadow_id(&page).expect("warm shadow");
    page.structural_edit(10, |p| {
        p.insert_text("p0", "prop:text", 0, "abc", 10).map(drop)
    })?;
    assert!(page.undo()?.is_some());
    assert!(page.redo()?.is_some());
    assert_eq!(shadow_id(&page), Some(sid));
    page.structural_edit(20, |p| {
        p.insert_text("p0", "prop:text", 3, "def", 20).map(drop)
    })?;
    assert_same_shadow(&page, sid, "case F self-client replay")?;
    Ok(())
}

/// 7. Guardrails: history errors and foreign undo stacks never leave a stale shadow.
#[test]
fn history_error_and_foreign_undo_stack_never_leave_stale_shadow() -> DocResult {
    // Error with tx_depth > 0: OpenTransactionFrame must drop the shadow.
    for redo in [false, true] {
        let mut page = note_page(2)?;
        page.structural_edit(10, |p| insert(p, 1, "B", 10))?;
        if redo {
            assert!(page.undo()?.is_some());
        }
        assert!(page.has_validation_shadow());
        page.session.begin_tx(SessionTxOrigin::Untracked)?;
        let res = if redo { page.redo() } else { page.undo() };
        assert!(matches!(
            res,
            Err(DocError::Codec(JwstCodecError::OpenTransactionFrame))
        ));
        assert!(
            !page.has_validation_shadow(),
            "error must drop shadow (redo={redo})"
        );
        assert!(page.session.commit_tx()?.is_none());
    }

    // Error with tx_depth == 0: ClientIdRequired must drop shadow and mark raw_mutation.
    let mut page = note_page(2)?;
    page.structural_edit(10, |p| insert(p, 1, "B", 10))?;
    let mut same = PageDocSession::new(page.guid(), 99)?;
    same.apply_remote_update_v1(&page.encode_update_v1()?)?;
    same.session.set_client(page.client_id());
    let collide = same
        .add_block("collide", para_spec("c"), None, None, 1)?
        .unwrap()
        .update;
    page.apply_remote_update_v1(&collide)?;
    assert!(page.session.client_required() && page.has_validation_shadow() && page.tx_depth() == 0);
    assert!(matches!(
        page.undo(),
        Err(DocError::Codec(JwstCodecError::ClientIdRequired))
    ));
    assert!(!page.has_validation_shadow() && page.registration_order.borrow().raw_mutation);

    // Foreign stack Undo and Redo commits must drop the shadow.
    let mut page = note_page(2)?;
    page.structural_edit(10, |p| insert(p, 1, "B", 10))?;
    let foreign = page.session.create_undo_stack(
        &[block_target("root")],
        500,
        &[SessionTxOrigin::Tracked],
    )?;
    assert_ne!(foreign.0, page.undo_stack_id().0);
    page.session.begin_tx(SessionTxOrigin::Tracked)?;
    page.session.map_set(
        &block_target("root"),
        "prop:custom".into(),
        SessionValue::Any(Any::String("v1".into())),
    )?;
    let _ = page.session.commit_tx()?;
    let foreign_undo = page.session.undo_stack(foreign)?;
    assert!(foreign_undo.is_some() && page.has_validation_shadow());
    let _ = page.record_commit(foreign_undo);
    assert!(
        !page.has_validation_shadow(),
        "foreign Undo must drop shadow"
    );

    // Warm the shadow via p0 so foreign keeps its redo item.
    page.structural_edit(20, |p| {
        p.insert_text("p0", "prop:text", 0, "C", 20).map(drop)
    })?;
    let foreign_redo = page.session.redo_stack(foreign)?;
    assert!(foreign_redo.is_some() && page.has_validation_shadow());
    let _ = page.record_commit(foreign_redo);
    assert!(
        !page.has_validation_shadow(),
        "foreign Redo must drop shadow"
    );
    Ok(())
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, max: usize) -> usize {
        if max == 0 {
            0
        } else {
            (self.next() as usize) % max
        }
    }
}

/// 8. Twin-session differential check across 200 seeds against a cold-shadow baseline.
#[test]
fn twin_session_differential_matches_cold_baseline_across_200_seeds() -> DocResult {
    let mut kept_after_history = 0usize;
    for seed in 0..200u64 {
        let mut rng = SplitMix64(seed.wrapping_mul(0x517cc1b727220a95) ^ 0xdeadbeefcafe);
        let mut warm = note_page(4)?;
        let mut cold = note_page(4)?;
        let mut peer = PageDocSession::new(warm.guid(), 2)?;
        peer.apply_remote_update_v1(&warm.encode_update_v1()?)?;
        let mut pending_remote: Vec<Vec<u8>> = Vec::new();
        let mut now_ms = 100u64;
        let mut next_id = 0usize;

        for step in 0..18 {
            *cold.validation_shadow.get_mut() = None;
            now_ms += 600;
            let op = rng.range(10);
            let children = warm.unique_children("note")?;

            let (w_upd, c_upd) = match op {
                0 => {
                    let (id, slot) = (
                        format!("s{seed}-{next_id}"),
                        rng.range(children.len() + 1) as u64,
                    );
                    next_id += 1;
                    run_both(&mut warm, &mut cold, |p| {
                        p.structural_edit(now_ms, |q| {
                            add_p(q, &id, "added", "note", Some(slot), now_ms)
                        })
                    })?
                }
                1 => {
                    let (reject, id) = (rng.range(2) == 0, format!("chk{seed}-{next_id}"));
                    next_id += 1;
                    let run = |p: &mut PageDocSession| {
                        p.structural_edit_checked(
                            now_ms,
                            None,
                            |q| add_p(q, &id, "chk", "note", Some(0), now_ms),
                            |_, _| {
                                if reject {
                                    Err(DocError::InvalidState("reject".into()))
                                } else {
                                    Ok(())
                                }
                            },
                        )
                    };
                    let (w, c) = (run(&mut warm), run(&mut cold));
                    assert_eq!(w.is_err(), c.is_err(), "seed={seed} step={step}");
                    (
                        w.ok().flatten().map(|x| x.update),
                        c.ok().flatten().map(|x| x.update),
                    )
                }
                2 if !children.is_empty() => {
                    let (target, text) = (
                        children[rng.range(children.len())].clone(),
                        format!("t{step}"),
                    );
                    run_both(&mut warm, &mut cold, |p| {
                        p.splice_editable_text(&target, &[(0..0, &text)], now_ms)
                    })?
                }
                3 if children.len() >= 2 => {
                    let (moved, dst) = (
                        children[rng.range(children.len())].clone(),
                        rng.range(children.len()) as u64,
                    );
                    run_both(&mut warm, &mut cold, |p| {
                        p.reparent_block(&moved, "note", "note", dst, now_ms)
                    })?
                }
                4 if children.len() >= 2 => {
                    let target = children[rng.range(children.len())].clone();
                    let len = warm
                        .read_editable_rich_text(&target)?
                        .plain
                        .encode_utf16()
                        .count();
                    let (split_at, new_id) =
                        (rng.range(len + 1) as u64, format!("sp{seed}-{next_id}"));
                    next_id += 1;
                    run_both(&mut warm, &mut cold, |p| {
                        p.split_text_block(&target, &new_id, split_at, para_spec(""), now_ms)
                    })?
                }
                5 if children.len() >= 3 => {
                    let sel = vec![("note".into(), children[rng.range(children.len())].clone())];
                    run_both(&mut warm, &mut cold, |p| {
                        p.delete_selected_blocks(&sel, None, now_ms)
                    })?
                }
                6 => {
                    let id = format!("u{seed}-{next_id}");
                    next_id += 1;
                    run_both(&mut warm, &mut cold, |p| {
                        p.untracked_edit(|q| add_p(q, &id, "untracked", "note", Some(0), 0))
                    })?
                }
                7 => {
                    if pending_remote.is_empty() {
                        let (id1, id2) = (
                            format!("r{seed}-{next_id}-a"),
                            format!("r{seed}-{next_id}-b"),
                        );
                        next_id += 1;
                        for (id, txt, dt) in [(id1, "r1", 0), (id2, "r2", 1)] {
                            if let Some(c) = peer.add_block(
                                &id,
                                para_spec(txt),
                                Some("note"),
                                Some(0),
                                now_ms + dt,
                            )? {
                                pending_remote.push(c.update);
                            }
                        }
                    }
                    if let Some(upd) = pending_remote.pop() {
                        warm.apply_remote_update_v1(&upd)?;
                        cold.apply_remote_update_v1(&upd)?;
                    }
                    (None, None)
                }
                8 => {
                    let pair = run_both(&mut warm, &mut cold, PageDocSession::undo)?;
                    if pair.0.is_some() && warm.has_validation_shadow() {
                        kept_after_history += 1;
                    }
                    pair
                }
                _ if rng.range(5) == 0 => {
                    warm.clear_undo_history()?;
                    cold.clear_undo_history()?;
                    (None, None)
                }
                _ => {
                    let pair = run_both(&mut warm, &mut cold, PageDocSession::redo)?;
                    if pair.0.is_some() && warm.has_validation_shadow() {
                        kept_after_history += 1;
                    }
                    pair
                }
            };

            assert_eq!(w_upd, c_upd, "seed={seed} step={step} op={op} update");
            assert_eq!(
                warm.encode_update_v1()?,
                cold.encode_update_v1()?,
                "seed={seed} step={step} v1"
            );
            assert_eq!(
                warm.read_page_snapshot_uncached()?,
                cold.read_page_snapshot_uncached()?,
                "seed={seed} step={step} snap"
            );
            assert_eq!(
                (warm.can_undo(), warm.can_redo()),
                (cold.can_undo(), cold.can_redo()),
                "seed={seed} step={step} flags"
            );
            if let Some(upd) = &w_upd {
                let _ = peer.apply_remote_update_v1(upd);
            }
        }
    }
    assert!(
        kept_after_history > 0,
        "warm session must keep shadow across history steps"
    );
    Ok(())
}

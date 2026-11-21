use affine_store::workspace_db::{PageIdSource, WorkspaceDb};
use affine_store::{CommitReceipt, LocalSeq, PeerSyncEvent};

use super::{
    catalog::LoadOwner,
    catalog_web_tests::broadcast_behind_disk_barrier,
    realtime_tests::{
        ScriptedPeer, catalog_inventory, catalog_loaded, catalog_session, catalog_system_ready,
    },
};
use crate::WorkspaceSession;

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_barrier_release_requeues_root_gap_during_spent_repair() {
    let (mut session, peer, before) = root_repair_in_flight();
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();
    let mut remote = WorkspaceDb::from_root_update_v1(&root, "alice", 18, &before, &[]).unwrap();
    let update = remote
        .create_page(PageIdSource::Explicit("missed-page"), "Remote", 5)
        .unwrap()
        .update
        .unwrap();
    session.drain_persist_updates();
    broadcast_behind_disk_barrier(&mut session, &peer, &[(&root, &update)]);
    session.poll_web_reconciliation([root.as_str()], 6);
    session.process_sync_events(6).unwrap();
    assert_eq!(peer.with(|s| s.loads.len()), 2);
    catalog_loaded(&peer, address.clone(), &before, 4);
    session.poll_web_reconciliation([root.as_str()], 7);
    session.process_sync_events(7).unwrap();
    assert_eq!(peer.with(|s| s.pushes.len()), 1);
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Committed {
            receipt: CommitReceipt {
                address: address.clone(),
                seq: LocalSeq(1),
            },
            timestamp_ms: 8,
        })
    });
    session.poll_web_reconciliation([root.as_str()], 8);
    session.process_sync_events(8).unwrap();
    assert!(session.doc_sync.is_push_acked(&root, 1));
    session.process_sync_events(60003).unwrap();
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Inventory {
            timestamps: [(address.clone(), 8)].into_iter().collect(),
        })
    });
    session.process_sync_events(60004).unwrap();
    assert!(
        session
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page("missed-page")
            .unwrap()
            .is_none()
    );
    assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (3, 2));
    catalog_loaded(&peer, address, &update, 8);
    session.process_sync_events(60005).unwrap();
    for page in ["local-page", "missed-page"] {
        assert!(
            session
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(page)
                .unwrap()
                .is_some()
        );
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_receives_a_valid_root_repair_before_the_disk_read_finishes() {
    let (mut session, peer, before) = root_repair_in_flight();
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();

    // A new local read starts before the full answer comes in.
    session.set_web_local_read_barrier([root.clone()].into_iter().collect());
    catalog_loaded(&peer, address.clone(), &before, 3);
    session.process_sync_events(5).unwrap();
    assert!(peer.with(|s| s.pushes.is_empty()));
    assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (2, 1));

    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation([root.as_str()], 6);
    session.process_sync_events(6).unwrap();
    // The server still holds version 3. Only this replica has a new page.
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Inventory {
            timestamps: [(address.clone(), 3)].into_iter().collect(),
        })
    });
    session.process_sync_events(60004).unwrap();
    session.poll_web_reconciliation([root.as_str()], 60005);
    session.process_sync_events(60005).unwrap();
    let (loads, diffs, pushes) = peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len()));
    assert_eq!(loads - diffs, 1, "only one full repair");
    if pushes == 0 {
        assert_eq!((loads, diffs), (3, 2), "the dirty root must resume");
        catalog_loaded(&peer, address, &before, 3);
        session.process_sync_events(60006).unwrap();
    }
    assert_eq!(peer.with(|s| s.pushes.len()), 1);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_keeps_repair_spent_for_rejected_replies_behind_the_disk_barrier() {
    use affine_store::{DocDiff, PeerFailureReason};

    for (case, blocked, owned) in [
        ("malformed update", false, true),
        ("protocol failure", false, true),
        ("permission blocked", true, true),
        ("unowned late reply", false, false),
    ] {
        let (mut session, peer) = catalog_session(1, None);
        catalog_system_ready(&mut session);
        catalog_inventory(&mut session, &peer, 0, 2);
        let root = session.space_id().to_owned();
        let valid = session.local_doc_state_v1(&root).unwrap();
        session.restore_web_replica_mutations([root.clone()], []);
        assert!(session.doc_sync.take_load_repair(&root));
        session.doc_sync.spend_due_load_repair(&root);
        if owned {
            session.doc_sync.mark_load_in_flight(&root);
            session
                .doc_sync
                .catalog
                .loads
                .insert(root.clone(), LoadOwner::Foreground { full: true });
        }
        if blocked {
            session
                .doc_sync
                .catalog
                .permission_blocked
                .insert(root.clone());
        }
        session.set_web_local_read_barrier([root.clone()].into_iter().collect());

        let diff = DocDiff {
            update_v1: if case == "malformed update" {
                vec![0xff]
            } else {
                valid
            },
            state_vector_v1: vec![0],
        };
        let (response, failure) = if case == "protocol failure" {
            (None, Some(&PeerFailureReason::Protocol))
        } else {
            (Some((&diff, 3)), None)
        };
        assert!(
            session.catalog_terminal(&root, response, failure, 4),
            "{case}"
        );
        assert!(session.doc_sync.is_load_repair_spent(&root), "{case}");
        assert!(peer.with(|s| s.pushes.is_empty()), "{case}");

        session.set_web_local_read_barrier(Default::default());
        session.poll_web_reconciliation([root.as_str()], 5);
        session.process_sync_events(5).unwrap();
        assert!(session.doc_sync.is_load_repair_spent(&root), "{case}");
        assert_eq!(
            peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len())),
            (0, 0, 0),
            "{case}"
        );
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_bad_vector_full_repair_keeps_repair_spent() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 0, 2);
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();
    let before = session.local_doc_state_v1(&root).unwrap();
    session
        .directory()
        .lock_directory()
        .db_mut()
        .create_page(PageIdSource::Explicit("local-page"), "Local", 3)
        .unwrap();
    session.restore_web_replica_mutations([root.clone()], []);
    session.poll_web_reconciliation([root.as_str()], 3);
    let damaged = || {
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Loaded {
                address: address.clone(),
                diff: affine_store::DocDiff {
                    update_v1: before.clone(),
                    state_vector_v1: vec![0xff; 12],
                },
                timestamp_ms: 3,
            })
        })
    };
    damaged();
    assert!(session.process_sync_events(4).is_err());
    assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (2, 1));
    assert!(session.doc_sync.is_load_repair_spent(&root));
    session.set_web_local_read_barrier([root.clone()].into_iter().collect());
    damaged();
    session.process_sync_events(5).unwrap();
    let spent = session.doc_sync.is_load_repair_spent(&root);
    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation([root.as_str()], 6);
    session.process_sync_events(6).unwrap();
    if session.doc_sync.is_load_in_flight(&root) {
        damaged();
        assert!(session.process_sync_events(7).is_err());
    }
    let counts = peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len()));
    assert_eq!(counts, (2, 1, 0));
    assert!(spent);
}

#[cfg(not(target_family = "wasm"))]
fn root_repair_in_flight() -> (WorkspaceSession, ScriptedPeer, Vec<u8>) {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 0, 2);
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();
    let before = session.local_doc_state_v1(&root).unwrap();
    session
        .directory()
        .lock_directory()
        .db_mut()
        .create_page(PageIdSource::Explicit("local-page"), "Local", 3)
        .unwrap();
    session.restore_web_replica_mutations([root.clone()], []);
    session.poll_web_reconciliation([root.as_str()], 3);
    peer.with(|s| {
        s.events.push(PeerSyncEvent::RequestFailed {
            operation: affine_store::PeerOperation::Load,
            address: Some(address.clone()),
            reason: affine_store::PeerFailureReason::Protocol,
        })
    });
    session.poll_web_reconciliation([root.as_str()], 4);
    session.process_sync_events(4).unwrap();
    assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (2, 1));
    assert!(matches!(
        session.doc_sync.catalog.loads.get(&root),
        Some(LoadOwner::Foreground { full: true })
    ));
    assert!(session.doc_sync.is_load_repair_spent(&root));
    (session, peer, before)
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_a_bad_vector_behind_the_disk_barrier_cannot_buy_another_full_load() {
    let (mut session, peer, before) = root_repair_in_flight();
    let root = session.space_id().to_owned();
    let address = session.doc_address(&root).unwrap();
    let answer = |update: Vec<u8>| {
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Loaded {
                address: address.clone(),
                diff: affine_store::DocDiff {
                    state_vector_v1: vec![0xff; 12],
                    update_v1: update,
                },
                timestamp_ms: 3,
            })
        });
    };
    session.set_web_local_read_barrier([root.clone()].into_iter().collect());
    answer(before);
    let _ = session.process_sync_events(5);
    assert!(peer.with(|s| s.pushes.is_empty()));
    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation([root.as_str()], 6);
    session.process_sync_events(6).unwrap();
    if session.doc_sync.is_load_in_flight(&root) {
        answer(vec![0, 0]);
        let _ = session.process_sync_events(7);
    }
    assert_eq!(
        peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len())),
        (2, 1, 0)
    );
    assert!(session.doc_sync.has_pending_push(&root));
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_barrier_diff_failure_keeps_full_repair_spent() {
    for transient in [false, true] {
        let (mut session, peer, before) = root_repair_in_flight();
        let root = session.space_id().to_owned();
        let address = session.doc_address(&root).unwrap();
        session.set_web_local_read_barrier([root.clone()].into_iter().collect());
        catalog_loaded(&peer, address.clone(), &before, 3);
        session.process_sync_events(5).unwrap();
        assert!(peer.with(|s| s.pushes.is_empty()));

        session.set_web_local_read_barrier(Default::default());
        session.poll_web_reconciliation([root.as_str()], 6);
        session.process_sync_events(6).unwrap();
        assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (3, 2));

        let event = if transient {
            PeerSyncEvent::RequestFailed {
                operation: affine_store::PeerOperation::Load,
                address: Some(address),
                reason: affine_store::PeerFailureReason::TransientNetwork,
            }
        } else {
            PeerSyncEvent::Loaded {
                address,
                diff: affine_store::DocDiff {
                    update_v1: vec![0, 0],
                    state_vector_v1: vec![0xff; 12],
                },
                timestamp_ms: 3,
            }
        };
        peer.with(|s| s.events.push(event));
        assert_eq!(session.process_sync_events(7).is_ok(), transient);
        session.poll_web_reconciliation([root.as_str()], 8);
        session.process_sync_events(8).unwrap();
        assert_eq!(
            peer.with(|s| (s.loads.len(), s.diffs, s.pushes.len())),
            (3, 2, 0)
        );
        assert!(session.doc_sync.is_load_repair_spent(&root));
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_a_second_disk_scan_does_not_strand_a_dirty_root() {
    use affine_store::DocDiff;
    use blocksuite_playground_doc::crdt_v1::validate_crdt_snapshot_v1;

    for case in ["empty diff", "incremental diff", "bad update", "bad vector"] {
        let (mut session, peer, before) = root_repair_in_flight();
        let root = session.space_id().to_owned();
        let address = session.doc_address(&root).unwrap();
        let mut remote =
            WorkspaceDb::from_root_update_v1(&root, "alice", 18, &before, &[]).unwrap();
        let baseline = remote
            .create_page(PageIdSource::Explicit("first-remote-page"), "Remote", 3)
            .unwrap()
            .update
            .unwrap();
        session
            .directory()
            .lock_directory()
            .db_mut()
            .apply_remote_root_update(&baseline)
            .unwrap();
        let update = remote
            .create_page(PageIdSource::Explicit("next-remote-page"), "Remote", 3)
            .unwrap()
            .update
            .unwrap();
        assert!(validate_crdt_snapshot_v1(&update).is_err());
        session.set_web_local_read_barrier([root.clone()].into_iter().collect());
        catalog_loaded(&peer, address.clone(), &before, 3);
        session.process_sync_events(5).unwrap();
        session.set_web_local_read_barrier(Default::default());
        session.poll_web_reconciliation([root.as_str()], 6);
        session.process_sync_events(6).unwrap();
        assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), (3, 2));

        let mut diff = DocDiff {
            update_v1: match case {
                "empty diff" => vec![0, 0],
                "bad update" => vec![0xff],
                _ => update,
            },
            state_vector_v1: remote.root().encode_state_vector_v1().unwrap(),
        };
        if case == "bad vector" {
            diff.state_vector_v1 = vec![0xff; 12];
        }
        let reply = PeerSyncEvent::Loaded {
            address,
            diff,
            timestamp_ms: 3,
        };
        session.set_web_local_read_barrier([root.clone()].into_iter().collect());
        peer.with(|s| s.events.push(reply.clone()));
        session.process_sync_events(7).unwrap();
        assert!(peer.with(|s| s.pushes.is_empty()));
        session.set_web_local_read_barrier(Default::default());
        session.poll_web_reconciliation([root.as_str()], 8);
        session.process_sync_events(8).unwrap();

        let accepted = matches!(case, "empty diff" | "incremental diff");
        let expected = if accepted { (4, 3) } else { (3, 2) };
        assert_eq!(peer.with(|s| (s.loads.len(), s.diffs)), expected, "{case}");
        assert!(session.doc_sync.is_load_repair_spent(&root), "{case}");
        if accepted {
            peer.with(|s| s.events.push(reply));
            session.process_sync_events(9).unwrap();
        }
        assert_eq!(
            peer.with(|s| s.pushes.len()),
            usize::from(accepted),
            "{case}"
        );
    }
}

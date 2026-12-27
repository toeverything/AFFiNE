//! Loads of a shown page: what one visit asks of the server after a bad answer, an empty answer,
//! or a time without a subscription.

use affine_store::{DocAddress, PeerSyncEvent};
use blocksuite_playground_doc::session::PageDocSession;

use super::realtime_tests::{DOC, ScriptedPeer, connected, state_vector, typed_states};
use crate::{ClientError, WorkspaceSession};

/// A session with one unpushed page whose load went out as a diff.
fn loading_page() -> (WorkspaceSession, ScriptedPeer, DocAddress, Vec<u8>) {
    loading_page_with(false)
}

fn loading_page_with(catalog: bool) -> (WorkspaceSession, ScriptedPeer, DocAddress, Vec<u8>) {
    let (mut session, _, peer) = connected();
    if catalog {
        session.enable_catalog_sync([]);
    }
    let state = typed_states(&["local"]).remove(0);
    let mut page = PageDocSession::new(DOC, 7).unwrap();
    page.apply_remote_update_v1(&state).unwrap();
    session.register_loaded_doc(DOC, page);
    session.doc_sync.seed_unpushed_docs([DOC.to_owned()]);
    let address = session.doc_address(DOC).unwrap();
    peer.with(|s| (s.loads.clear(), s.pushes.clear(), s.diffs = 0));
    session.set_catalog_foreground(std::slice::from_ref(&address));
    session.request_foreground_doc(&address, 11);
    assert_eq!(load_counts(&peer), (1, 0));
    (session, peer, address, state)
}

/// How many diffs and full loads the peer got.
fn load_counts(peer: &ScriptedPeer) -> (usize, usize) {
    peer.with(|s| (s.diffs, s.loads.len() - s.diffs))
}

fn answer(peer: &ScriptedPeer, address: &DocAddress, update: &[u8], vector: &[u8]) {
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Loaded {
            address: address.clone(),
            diff: affine_store::DocDiff {
                state_vector_v1: vector.to_vec(),
                update_v1: update.to_vec(),
            },
            timestamp_ms: 12,
        })
    });
}

fn fail(
    peer: &ScriptedPeer,
    address: &DocAddress,
    operation: affine_store::PeerOperation,
    reason: affine_store::PeerFailureReason,
) {
    peer.with(|s| {
        s.events.push(PeerSyncEvent::RequestFailed {
            operation,
            address: Some(address.clone()),
            reason,
        })
    });
}

/// The adapter could not decode the answer of a load.
fn fail_load(peer: &ScriptedPeer, address: &DocAddress) {
    fail(
        peer,
        address,
        affine_store::PeerOperation::Load,
        affine_store::PeerFailureReason::Protocol,
    );
}

#[test]
fn a_damaged_answer_gets_one_full_load_and_keeps_the_local_changes_for_the_next_visit() {
    let vector = state_vector(&typed_states(&["local"])[0]);
    type Answer<'a> = Option<(&'a [u8], &'a [u8])>;
    let cases: [(&str, Answer<'_>); 4] = [
        ("damaged update", Some((&[1, 2, 3], &[0]))),
        (
            "truncated vector",
            Some((&[0, 0], &vector[..vector.len() - 1])),
        ),
        ("damaged vector", Some((&[0, 0], &[0xff; 12]))),
        ("undecodable answer", None),
    ];
    for (case, damaged) in cases {
        let (mut session, peer, address, state) = loading_page();
        for now in [12, 13] {
            match damaged {
                Some((update, vector)) => answer(&peer, &address, update, vector),
                None => fail_load(&peer, &address),
            }
            let result = session.process_sync_events(now);
            assert_eq!(result.is_err(), damaged.is_some(), "{case}");
            assert_eq!(load_counts(&peer), (1, 1), "{case} at {now}");
        }
        assert!(session.doc_sync.progress_load_failed(DOC), "{case}");
        assert!(session.doc_sync.has_pending_push(DOC), "{case}");
        session.request_foreground_doc(&address, 14);
        assert_eq!(load_counts(&peer), (1, 1), "{case}: the same visit");

        session.set_catalog_foreground(&[]);
        session.set_catalog_foreground(std::slice::from_ref(&address));
        session.request_foreground_doc(&address, 15);
        assert_eq!(load_counts(&peer), (2, 1), "{case}: the next visit");
        // The encoded empty vector says that the server holds nothing.
        answer(&peer, &address, &[0, 0], &[0]);
        session.process_sync_events(16).unwrap();
        let pushed = peer.with(|s| s.pushes.last().unwrap().1.clone());
        assert_eq!(state_vector(&pushed), state_vector(&state), "{case}");
        assert_eq!(load_counts(&peer), (2, 1), "{case}");
    }
}

#[test]
fn empty_and_late_answers_ask_for_no_further_load() {
    #[derive(Debug, PartialEq)]
    enum Case {
        SameContent,
        SameContentOnWeb,
        NoVector,
        Deleted,
        Revoked,
    }
    for case in [
        Case::SameContent,
        Case::SameContentOnWeb,
        Case::NoVector,
        Case::Deleted,
        Case::Revoked,
    ] {
        let (mut session, peer, address, state) = loading_page();
        let vector = state_vector(&state);
        let (update, vector): (&[u8], &[u8]) = match case {
            Case::SameContent => (&[0, 0], &vector),
            Case::SameContentOnWeb => {
                session.web_replica = true;
                (&[0, 0], &vector)
            }
            Case::NoVector => (&[0, 0], &[]),
            Case::Deleted => {
                session.doc_sync.mark_permanently_deleted(DOC);
                (&[1, 2, 3], &[0])
            }
            Case::Revoked => {
                peer.with(|s| {
                    s.events.push(PeerSyncEvent::PermissionRevoked {
                        address: Some(address.clone()),
                    })
                });
                session.process_sync_events(12).unwrap();
                (&[1, 2, 3], &[0])
            }
        };
        answer(&peer, &address, update, vector);
        let _ = session.process_sync_events(13);
        fail_load(&peer, &address);
        session.process_sync_events(14).unwrap();
        assert_eq!(load_counts(&peer), (1, 0), "{case:?}");
        // A Web replica still needs the receipt of a push that carries its state.
        let pushes = peer.with(|s| s.pushes.len());
        assert_eq!(
            pushes,
            usize::from(case == Case::SameContentOnWeb),
            "{case:?}"
        );
        assert_eq!(
            session.doc_sync.has_pending_push(DOC),
            matches!(case, Case::SameContentOnWeb | Case::NoVector),
            "{case:?}"
        );
    }
}

#[test]
fn a_page_that_lost_its_subscription_asks_once_for_the_missed_edits() {
    // The page leaves the view after its load, or while its load is out.
    for in_flight in [false, true] {
        let (mut session, peer, address, state) = loading_page();
        let vector = state_vector(&state);
        let other = session.doc_address("doc-b").unwrap();
        if !in_flight {
            answer(&peer, &address, &[0, 0], &vector);
            session.process_sync_events(12).unwrap();
            assert!(session.doc_sync.is_synced(DOC));
            session.request_foreground_doc(&address, 13);
            assert_eq!(load_counts(&peer), (1, 0), "a subscribed page is current");
        }

        session.set_catalog_foreground(std::slice::from_ref(&other));
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Unsubscribed {
                addresses: vec![address.clone()],
            })
        });
        session.process_sync_events(14).unwrap();
        assert_eq!(load_counts(&peer), (1, 0), "{in_flight}: a hidden page");

        session.set_catalog_foreground(std::slice::from_ref(&address));
        for now in [15, 16] {
            session.request_foreground_doc(&address, now);
        }
        if in_flight {
            assert_eq!(load_counts(&peer), (1, 0), "the request that is out serves");
            answer(&peer, &address, &[0, 0], &vector);
            session.process_sync_events(17).unwrap();
        }
        assert_eq!(load_counts(&peer), (2, 0), "{in_flight}: one diff");

        let newer = typed_states(&["local", "remote"]).remove(1);
        answer(&peer, &address, &newer, &state_vector(&newer));
        session.process_sync_events(18).unwrap();
        assert_eq!(
            session.local_state_vector_for_doc(DOC),
            Some(state_vector(&newer)),
            "{in_flight}"
        );
        session.request_foreground_doc(&address, 19);
        assert_eq!(load_counts(&peer), (2, 0), "{in_flight}: the gap is closed");
    }
}

#[test]
fn valid_updates_with_damaged_vectors_get_one_full_load_and_a_cold_page_gets_no_more() {
    let states = typed_states(&["local", "new", "newer", "still"]);
    for catalog in [false, true] {
        let (mut session, peer, address, _) = loading_page_with(catalog);
        for (state, now) in states.iter().zip(12..) {
            if session.doc_sync.is_load_in_flight(DOC) {
                answer(&peer, &address, state, &[0xff; 12]);
                assert!(session.process_sync_events(now).is_err());
            }
        }
        assert_eq!(load_counts(&peer), (1, 1), "{catalog}");
        assert!(session.doc_sync.progress_load_failed(DOC), "{catalog}");
        assert!(session.doc_sync.has_pending_push(DOC), "{catalog}");
    }

    // A page that is not on this device asks for its full state at once.
    for undecodable in [false, true] {
        let (mut session, _, peer) = connected();
        let address = session.doc_address(DOC).unwrap();
        peer.with(|s| (s.loads.clear(), s.diffs = 0));
        session.set_catalog_foreground(std::slice::from_ref(&address));
        let open = |session: &mut WorkspaceSession, now| {
            session.request_remote_doc_load::<()>(DOC, now).unwrap_err()
        };
        assert!(matches!(
            open(&mut session, 11),
            ClientError::DocumentLoading(_)
        ));
        for now in 12..20 {
            if session.doc_sync.is_load_in_flight(DOC) {
                if undecodable {
                    fail_load(&peer, &address);
                } else {
                    answer(&peer, &address, &[1, 2, 3], &[0]);
                }
                let _ = session.process_sync_events(now);
            }
            let _ = open(&mut session, now);
        }
        assert_eq!(load_counts(&peer), (0, 2 - usize::from(undecodable)));
        assert!(matches!(open(&mut session, 20), ClientError::Store(_)));

        session.set_catalog_foreground(&[]);
        session.set_catalog_foreground(std::slice::from_ref(&address));
        open(&mut session, 21);
        assert_eq!(load_counts(&peer), (0, 3 - usize::from(undecodable)));
    }
}

#[test]
fn only_a_full_load_that_the_network_lost_goes_out_again_in_the_same_visit() {
    use affine_store::{
        PeerFailureReason::{self, QuotaExceeded, RateLimited, ReadOnly, TransientNetwork},
        PeerOperation::{self, Load, Subscribe},
    };
    let limited = RateLimited {
        retry_after_ms: Some(60_000),
    };
    let cases: [(PeerOperation, PeerFailureReason, usize); 6] = [
        (Load, TransientNetwork, 2),
        (Load, limited.clone(), 1),
        (Load, ReadOnly, 1),
        (Load, QuotaExceeded, 1),
        (Subscribe, TransientNetwork, 1),
        (Subscribe, ReadOnly, 1),
    ];
    for (operation, reason, full_loads) in cases {
        let case = format!("{operation:?} {reason:?}");
        let (mut session, peer, address, _) = loading_page();
        answer(&peer, &address, &[1, 2, 3], &[0]);
        assert!(session.process_sync_events(12).is_err());
        assert_eq!(load_counts(&peer), (1, 1), "{case}");
        fail(&peer, &address, operation, reason.clone());
        session.process_sync_events(13).unwrap();
        for now in [14, 15] {
            session.request_foreground_doc(&address, now);
            session.process_sync_events(now).unwrap();
        }
        assert_eq!(load_counts(&peer), (1, full_loads), "{case}");
        if full_loads == 2 {
            continue;
        }
        // The next visit can ask again, but not before the wait of a rate limit ends.
        session.set_catalog_foreground(&[]);
        session.set_catalog_foreground(std::slice::from_ref(&address));
        session.request_foreground_doc(&address, 16);
        let diffs = if reason == limited { 1 } else { 2 };
        assert_eq!(load_counts(&peer), (diffs, 1), "{case}: the next visit");
        session.process_sync_events(60_012).unwrap();
        assert_eq!(load_counts(&peer), (diffs, 1), "{case}: before the end");
        session.process_sync_events(60_013).unwrap();
        assert_eq!(load_counts(&peer), (2, 1), "{case}: after the end");
    }

    // No repair is out: a late failure changes nothing, and a limited diff goes out once more.
    for catalog in [false, true] {
        let (mut session, peer, address, _) = loading_page_with(catalog);
        fail(&peer, &address, Load, limited.clone());
        fail(&peer, &address, Load, TransientNetwork);
        session.process_sync_events(12).unwrap();
        for now in [13, 60_011] {
            session.request_foreground_doc(&address, now);
            session.process_sync_events(now).unwrap();
        }
        assert_eq!(load_counts(&peer), (1, 0), "{catalog}");
        session.process_sync_events(60_012).unwrap();
        session.process_sync_events(60_013).unwrap();
        assert_eq!(load_counts(&peer), (2, 0), "{catalog}");
    }
}

#[test]
fn a_revoked_page_loads_and_changes_nothing_until_the_next_connection() {
    for case in 0..8 {
        let [catalog, loaded, lost] = [1, 2, 4].map(|bit| case & bit != 0);
        let case = format!("catalog {catalog}, loaded {loaded}, lost at once {lost}");
        let (mut session, peer, address, state) = loading_page_with(catalog);
        if loaded {
            answer(&peer, &address, &[0, 0], &state_vector(&state));
            session.process_sync_events(12).unwrap();
            assert!(session.doc_sync.is_synced(DOC), "{case}");
        }
        let send = |event| peer.with(|s| s.events.push(event));
        let disconnect = || {
            peer.with(|s| s.ready = false);
            send(PeerSyncEvent::Disconnected);
        };
        send(PeerSyncEvent::PermissionRevoked {
            address: Some(address.clone()),
        });
        if lost {
            disconnect();
        }
        session.process_sync_events(13).unwrap();
        let before = session.doc_update_v1(DOC);
        let pushes = peer.with(|s| s.pushes.len());
        let states = typed_states(&["local", "late", "later"]);
        // The connection that ends keeps the page revoked, and so does the time without one.
        for start in [14, 24] {
            for (now, late) in (start..).step_by(3).zip(&states[1..]) {
                session.set_catalog_foreground(&[]);
                session.set_catalog_foreground(std::slice::from_ref(&address));
                session.request_foreground_doc(&address, now);
                answer(&peer, &address, late, &state_vector(late));
                session.process_sync_events(now + 1).unwrap();
                send(PeerSyncEvent::Updated {
                    address: address.clone(),
                    updates_v1: vec![late.clone()],
                    timestamp_ms: 20,
                });
                session.process_sync_events(now + 2).unwrap();
            }
            assert_eq!(session.doc_update_v1(DOC), before, "{case} {start}");
            assert_eq!(load_counts(&peer), (1, 0), "{case} {start}");
            assert_eq!(peer.with(|s| s.pushes.len()), pushes, "{case} {start}");
            disconnect();
            session.process_sync_events(start + 9).unwrap();
        }
        if catalog {
            // The catalog waits for an inventory that lists the page.
            continue;
        }
        peer.with(|s| (s.ready = true, s.loads.clear()));
        send(PeerSyncEvent::Ready);
        session.process_sync_events(40).unwrap();
        assert!(peer.with(|s| s.loads.contains(&address)), "{case}");
        answer(&peer, &address, &states[1], &state_vector(&states[1]));
        session.process_sync_events(41).unwrap();
        assert_ne!(session.doc_update_v1(DOC), before, "{case}");
    }
}

#[test]
fn a_late_valid_answer_changes_no_page_after_a_revoked_permission_or_a_delete() {
    for (catalog, deleted) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut session, peer, address, _) = loading_page_with(catalog);
        if deleted {
            session.doc_sync.mark_permanently_deleted(DOC);
        } else {
            peer.with(|s| {
                s.events.push(PeerSyncEvent::PermissionRevoked {
                    address: Some(address.clone()),
                })
            });
            session.process_sync_events(12).unwrap();
        }
        let before = session.doc_update_v1(DOC);
        let late = typed_states(&["local", "late"]).remove(1);
        answer(&peer, &address, &late, &state_vector(&late));
        session.process_sync_events(13).unwrap();
        let case = format!("catalog {catalog}, deleted {deleted}");
        assert_eq!(session.doc_update_v1(DOC), before, "{case}");
        assert_eq!(load_counts(&peer), (1, 0), "{case}");
        assert!(peer.with(|s| s.pushes.is_empty()), "{case}");
    }
}

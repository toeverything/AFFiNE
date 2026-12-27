use affine_store::{DocAddress, PeerSyncEvent};
use blocksuite_playground_doc::session::PageDocSession;

use crate::{WorkspaceSession, WorkspaceSyncProgress, WorkspaceSyncStatus, remote::RemoteError};

#[cfg(not(target_family = "wasm"))]
use super::realtime_tests::{catalog_peer, catalog_root};

use super::{
    catalog::{LoadOwner, MAX_COLD_UPDATE_BYTES},
    realtime_tests::{
        ScriptedPeer, catalog_inventory, catalog_loaded, catalog_session, catalog_system_ready,
        typed_states,
    },
};

const PAGE: &str = "doc-00000";

fn send_inventory(
    session: &mut WorkspaceSession,
    peer: &ScriptedPeer,
    address: DocAddress,
    remote_clock: i64,
    now_ms: i64,
) {
    peer.with(|s| {
        s.events.push(PeerSyncEvent::Inventory {
            timestamps: [(address, remote_clock)].into_iter().collect(),
        });
    });
    session.process_sync_events(now_ms).unwrap();
}

#[test]
fn web_status_waits_for_inventory_only_after_enabling_catalog() {
    let (mut session, _) = catalog_session(1, None);
    session.doc_sync.catalog = Default::default();
    session.restore_web_replica_mutations([], []);
    assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);
    session.enable_catalog_sync([]);
    assert_eq!(
        session.sync_status(),
        WorkspaceSyncStatus::Syncing { pending_updates: 0 }
    );
}

#[test]
fn ready_web_replica_sends_restored_deletes_once_until_the_server_answers() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    let address = session.doc_address(PAGE).unwrap();
    session.restore_web_replica_mutations([], [PAGE.to_owned()]);
    let deletes = || peer.with(|s| std::mem::take(&mut s.deletes));
    assert!(deletes().is_empty());
    session.poll_web_reconciliation([], 5);
    assert_eq!(deletes(), std::slice::from_ref(&address));
    session.poll_web_reconciliation([], 6);
    assert!(deletes().is_empty(), "the delete is in flight");

    peer.with(|s| {
        s.events.push(PeerSyncEvent::RequestFailed {
            operation: affine_store::PeerOperation::Delete,
            address: Some(address),
            reason: affine_store::PeerFailureReason::QuotaExceeded,
        });
    });
    session.process_sync_events(7).unwrap();
    session.poll_web_reconciliation([], 8);
    assert!(
        deletes().is_empty(),
        "a refused delete waits for a new connection"
    );
}

#[test]
fn failed_and_offline_status_keep_pending_deletes_and_blobs() {
    let (mut session, peer) = catalog_session(2, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 2, 5);
    let failed = session.doc_address(PAGE).unwrap();
    peer.with(|s| s.events.push(PeerSyncEvent::Missing { address: failed }));
    session.process_sync_events(6).unwrap();
    session.doc_sync.mark_permanently_deleted("doc-00001");
    let bytes = std::sync::Arc::new(vec![1, 2, 3]);
    let key = affine_store::blob::compute_blob_key(&bytes);
    assert!(
        session
            .queue_editor_blob(&key, bytes, "image/png", 7)
            .unwrap()
    );
    let failed = session.sync_status();
    assert!(matches!(
        failed,
        WorkspaceSyncStatus::Failed { pending_updates: 2 }
    ));
    assert_eq!(failed.pending_count(), 2);
    session.sync = None;
    let offline = session.sync_status();
    assert!(matches!(
        offline,
        WorkspaceSyncStatus::OfflineWithPending { pending_updates: 2 }
    ));
    assert_eq!(offline.pending_count(), 2);
}

#[test]
fn cancelled_cold_load_of_an_evicted_page_does_not_leave_a_failure() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    let address = session.doc_address(PAGE).unwrap();
    let payload = typed_states(&["before and after eviction"]).remove(0);
    let mut page = PageDocSession::new(PAGE, 12).unwrap();
    page.apply_remote_update_v1(&payload).unwrap();
    session.register_loaded_doc(PAGE, page);
    session.doc_sync.on_doc_loaded(PAGE, 1);
    let page = session.open_docs.remove(PAGE).unwrap();
    catalog_inventory(&mut session, &peer, 1, 5);
    session.set_background_paused(true);
    catalog_loaded(&peer, address.clone(), &payload, 10);
    session.process_sync_events(6).unwrap();
    session.set_background_paused(false);
    session.poll_catalog(7).unwrap();
    catalog_loaded(&peer, address.clone(), &payload, 10);
    session.process_sync_events(8).unwrap();
    let write = session.pending_catalog_writes().pop().unwrap();
    session.confirm_cold_doc_persisted(&write);
    assert_eq!(
        session.workspace_sync_progress(&[]),
        Some(WorkspaceSyncProgress::Synced),
        "closed"
    );
    session.register_loaded_doc(PAGE, page);
    session.ensure_loaded_doc_synced(PAGE, 9);
    catalog_loaded(&peer, address, &[0, 0], 10);
    session.process_sync_events(10).unwrap();
    assert_eq!(
        session.workspace_sync_progress(&[]),
        Some(WorkspaceSyncProgress::Synced),
        "open again"
    );
}

#[test]
fn held_pages_do_not_use_cold_slots_and_are_requeued_when_released() {
    let (mut session, peer) = catalog_session(7, None);
    catalog_system_ready(&mut session);
    let held: Vec<_> = (0..4)
        .map(|i| session.doc_address(&format!("doc-{i:05}")).unwrap())
        .collect();
    session.set_catalog_foreground(&held);
    catalog_inventory(&mut session, &peer, 7, 5);
    let loads = peer.with(|s| std::mem::take(&mut s.loads));
    assert_eq!(loads.len(), 3);
    assert!(loads.iter().all(|id| !held.contains(id)));
    session.set_catalog_foreground(&[]);
    for address in loads {
        peer.with(|s| s.events.push(PeerSyncEvent::Missing { address }));
    }
    session.process_sync_events(6).unwrap();
    assert_eq!(peer.with(|s| s.loads.clone()), held[..3]);

    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    let address = session.doc_address(PAGE).unwrap();
    session.set_catalog_foreground(std::slice::from_ref(&address));
    catalog_inventory(&mut session, &peer, 1, 5);
    assert!(peer.with(|s| s.loads.is_empty()));
    session.set_catalog_foreground(&[]);
    session.poll_catalog(6).unwrap();
    peer.with(|s| assert_eq!(s.loads.as_slice(), std::slice::from_ref(&address)));
}

#[test]
fn late_full_foreground_loads_persist_without_reopening_the_page() {
    for promoted in [false, true] {
        let (mut session, peer) = catalog_session(1, None);
        catalog_system_ready(&mut session);
        let address = session.doc_address(PAGE).unwrap();
        if !promoted {
            session.set_catalog_foreground(std::slice::from_ref(&address));
        }
        catalog_inventory(&mut session, &peer, 1, 5);
        session.set_catalog_foreground(std::slice::from_ref(&address));
        session.request_foreground_doc(&address, 6);
        session.set_catalog_foreground(&[]);
        catalog_loaded(&peer, address.clone(), &typed_states(&["late"])[0], 10);
        session.process_sync_events(7).unwrap();
        assert!(!session.is_doc_loaded(PAGE), "{promoted}");
        assert!(!peer.with(|s| s.subscriptions.contains(&address)));
        let write = session.pending_catalog_writes().pop().unwrap();
        assert!(!write.foreground);
        assert!(!write.update_v1.is_empty());
    }
}

#[test]
fn late_foreground_delta_is_replaced_by_a_full_cold_load() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    let address = session.doc_address(PAGE).unwrap();
    let payload = typed_states(&["baseline"]).remove(0);
    let mut page = PageDocSession::new(PAGE, 12).unwrap();
    page.apply_remote_update_v1(&payload).unwrap();
    session.register_loaded_doc(PAGE, page);
    session.set_catalog_foreground(std::slice::from_ref(&address));
    catalog_inventory(&mut session, &peer, 1, 5);
    peer.with(|s| s.loads.clear());
    session.open_docs.remove(PAGE);
    session.set_catalog_foreground(&[]);
    catalog_loaded(&peer, address.clone(), &[0, 0], 10);
    session.process_sync_events(6).unwrap();
    assert!(!session.is_doc_loaded(PAGE));
    assert!(session.pending_catalog_writes().is_empty());
    peer.with(|s| {
        assert_eq!(s.releases.as_slice(), std::slice::from_ref(&address));
        assert_eq!(s.loads.as_slice(), std::slice::from_ref(&address));
    });
    assert!(matches!(
        session.doc_sync.catalog.loads.get(PAGE),
        Some(LoadOwner::Cold)
    ));
}

#[test]
fn disconnect_drops_queued_foreground_interest() {
    let (mut session, _) = catalog_session(1, None);
    let address = session.doc_address(PAGE).unwrap();
    session.sync = None;
    session.request_foreground_doc(&address, 1);
    assert!(!session.doc_sync.catalog.foreground.is_empty());
    session.catalog_end_connection(None);
    assert!(session.doc_sync.catalog.foreground.is_empty());
}

#[test]
fn large_cold_payload_fails_without_blocking_foreground_load() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    catalog_inventory(&mut session, &peer, 1, 5);
    let address = session.doc_address(PAGE).unwrap();
    let payload = typed_states(&[&"x".repeat(MAX_COLD_UPDATE_BYTES)]).remove(0);
    assert!(payload.len() > MAX_COLD_UPDATE_BYTES);
    catalog_loaded(&peer, address.clone(), &payload, 10);
    session.process_sync_events(6).unwrap();
    assert_eq!(
        session.workspace_sync_progress(&[]),
        Some(WorkspaceSyncProgress::Failed)
    );
    assert!(session.pending_catalog_writes().is_empty());
    session.request_foreground_doc(&address, 7);
    catalog_loaded(&peer, address, &payload, 10);
    session.process_sync_events(8).unwrap();
    assert!(session.is_doc_loaded(PAGE));
    assert!(session.pending_catalog_writes()[0].foreground);
}

#[cfg(not(target_family = "wasm"))]
mod sqlite {
    use affine_store::{
        AccountScope, CanonicalOrigin, CommitReceipt, LocalSeq,
        sqlite::{millis_to_naive_utc, naive_utc_to_millis, scoped_peer_key},
    };
    use blocksuite_editor::EditorDocMode;
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    use super::*;
    use crate::{HostKind, SqliteWorkspaceStore};

    async fn fixture(page_count: usize) -> SqliteWorkspaceStore {
        let store = SqliteWorkspaceStore::open_in_memory("ws-1").await.unwrap();
        store
            .persist_doc_update("ws-1", &catalog_root(page_count, None), 1)
            .await
            .unwrap();
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".to_owned(),
        };
        store
            .storage()
            .set_peer_pushed_clock(&scoped_peer_key(&scope), "ws-1", millis_to_naive_utc(1))
            .await
            .unwrap();
        store
    }

    async fn open(store: &SqliteWorkspaceStore, now_ms: i64) -> (WorkspaceSession, ScriptedPeer) {
        let mut session = store
            .load_workspace_session(
                "alice",
                7,
                HostKind::Native,
                "affine-cloud",
                "https://app.affine.pro",
                now_ms,
            )
            .await
            .unwrap();
        let peer = catalog_peer(&mut session);
        catalog_system_ready(&mut session);
        (session, peer)
    }

    async fn pulled(store: &SqliteWorkspaceStore, key: &str, id: &str) -> Option<i64> {
        store
            .storage()
            .get_peer_pulled_remote_clock(key, id)
            .await
            .unwrap()
            .map(|clock| naive_utc_to_millis(clock.timestamp))
    }

    #[tokio::test]
    async fn a_foreground_receipt_cannot_recreate_a_permanently_deleted_page_clock() {
        let store = fixture(1).await;
        let (mut session, peer) = open(&store, 2).await;
        let key = scoped_peer_key(session.account_scope().unwrap());
        let address = session.doc_address(PAGE).unwrap();
        session.set_catalog_foreground(std::slice::from_ref(&address));
        let payload = typed_states(&["first load"]).remove(0);
        session.request_foreground_doc(&address, 3);
        catalog_loaded(&peer, address.clone(), &payload, 10);
        session.process_sync_events(4).unwrap();
        store
            .flush_session_mutations(&mut session, None, 5)
            .await
            .unwrap();
        assert_eq!(pulled(&store, &key, PAGE).await, Some(10));

        peer.with(|s| {
            s.events.push(PeerSyncEvent::Updated {
                address,
                updates_v1: vec![payload],
                timestamp_ms: 20,
            })
        });
        session.process_sync_events(6).unwrap();
        assert_eq!(session.pending_catalog_writes().len(), 1);
        session.delete_document_permanently(PAGE, 7).unwrap();
        store
            .flush_session_mutations(&mut session, None, 8)
            .await
            .unwrap();
        assert_eq!(
            store
                .flush_session_mutations(&mut session, None, 9)
                .await
                .unwrap(),
            0
        );
        assert!(session.pending_catalog_writes().is_empty());
        assert!(pulled(&store, &key, PAGE).await.unwrap_or(0) == 0);
    }

    #[tokio::test]
    async fn a_late_foreground_receipt_cannot_override_another_sessions_delete() {
        let store = fixture(1).await;
        let (mut a, peer) = open(&store, 2).await;
        let key = scoped_peer_key(a.account_scope().unwrap());
        let address = a.doc_address(PAGE).unwrap();
        let bytes = typed_states(&["live"]).remove(0);
        a.request_foreground_doc(&address, 3);
        catalog_loaded(&peer, address.clone(), &bytes, 10);
        a.process_sync_events(4).unwrap();
        store
            .flush_session_mutations(&mut a, None, 5)
            .await
            .unwrap();
        assert_eq!(pulled(&store, &key, PAGE).await, Some(10));

        let (mut b, _) = open(&store, 6).await;
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Updated {
                address,
                updates_v1: vec![bytes],
                timestamp_ms: 20,
            });
        });
        a.process_sync_events(7).unwrap();
        assert_eq!(a.pending_catalog_writes()[0].timestamp_ms, 20);
        b.delete_document_permanently(PAGE, 8).unwrap();
        store
            .flush_session_mutations(&mut b, None, 9)
            .await
            .unwrap();
        assert_eq!(pulled(&store, &key, PAGE).await.unwrap_or(0), 0);

        store
            .flush_session_mutations(&mut a, None, 10)
            .await
            .unwrap();
        assert_eq!(pulled(&store, &key, PAGE).await.unwrap_or(0), 0);
        assert!(
            store
                .storage()
                .get_doc_readonly(PAGE)
                .await
                .unwrap()
                .is_none()
        );
        assert!(a.pending_catalog_writes().is_empty());
        assert!(a.is_permanently_deleted(PAGE));
        assert_eq!(
            store
                .flush_session_mutations(&mut a, None, 11)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn three_denied_loads_release_slots_and_can_retry_after_permission_returns() {
        use affine_store::{PeerFailureReason, PeerOperation};

        let store = fixture(4).await;
        let (mut session, peer) = open(&store, 2).await;
        for index in 0..3 {
            let id = format!("doc-{index:05}");
            let address = session.doc_address(&id).unwrap();
            assert!(
                store
                    .open_or_hydrate_document(&mut session, &id, 3)
                    .await
                    .is_err()
            );
            peer.with(|s| {
                s.events.push(PeerSyncEvent::PermissionRevoked {
                    address: Some(address.clone()),
                });
            });
            session.process_sync_events(4).unwrap();
            // Permission can first fail a write while this load still has a response outstanding.
            assert_eq!(
                session.doc_sync.catalog.loads.get(&id),
                Some(&LoadOwner::Cancelling)
            );
            peer.with(|s| {
                s.events.push(PeerSyncEvent::RequestFailed {
                    operation: PeerOperation::Load,
                    address: Some(address),
                    reason: PeerFailureReason::Protocol,
                });
            });
            session.process_sync_events(5).unwrap();
            assert!(!session.doc_sync.catalog.loads.contains_key(&id));
        }
        store
            .flush_session_mutations(&mut session, None, 6)
            .await
            .unwrap();
        let other = session.doc_address("doc-00003").unwrap();
        send_inventory(&mut session, &peer, other.clone(), 10, 7);
        assert!(peer.with(|s| s.loads.contains(&other)));
        catalog_loaded(&peer, other, &typed_states(&["readable"])[0], 10);
        session.process_sync_events(8).unwrap();

        let restored = session.doc_address(PAGE).unwrap();
        send_inventory(&mut session, &peer, restored.clone(), 20, 9);
        session.request_foreground_doc(&restored, 10);
        assert_eq!(
            peer.with(|s| s.loads.iter().filter(|id| **id == restored).count()),
            2
        );
        catalog_loaded(&peer, restored, &typed_states(&["access restored"])[0], 20);
        session.process_sync_events(11).unwrap();
        assert!(session.is_doc_loaded(PAGE));
    }

    #[tokio::test]
    async fn create_receipts_and_broadcasts_advance_the_durable_clock_until_reopen() {
        let store = fixture(0).await;
        let (mut session, peer) = open(&store, 2).await;
        let key = scoped_peer_key(session.account_scope().unwrap());
        let (doc, _) = session
            .create_document("Page", EditorDocMode::Page, Some("new-page"), 3)
            .unwrap();
        let id = doc.id.0;
        let address = session.doc_address(&id).unwrap();
        let initial = session.local_doc_update_v1(&id).unwrap();
        catalog_loaded(&peer, address.clone(), &[0, 0], 10);
        for name in ["ws-1", id.as_str()] {
            let addr = session.doc_address(name).unwrap();
            let pending: Vec<_> = session
                .doc_sync
                .entry(name)
                .unwrap()
                .in_flight_pushes
                .iter()
                .copied()
                .collect();
            peer.with(|s| {
                s.events
                    .extend(pending.into_iter().map(|seq| PeerSyncEvent::Committed {
                        receipt: CommitReceipt {
                            address: addr.clone(),
                            seq: LocalSeq(seq),
                        },
                        timestamp_ms: 20,
                    }))
            });
        }
        session.process_sync_events(4).unwrap();
        assert_eq!(session.pending_catalog_writes()[0].timestamp_ms, 20);
        store
            .flush_session_mutations(&mut session, None, 5)
            .await
            .unwrap();
        assert_eq!(pulled(&store, &key, &id).await, Some(20));
        send_inventory(&mut session, &peer, address.clone(), 20, 6);
        assert_eq!(
            session.workspace_sync_progress(&[]),
            Some(WorkspaceSyncProgress::Synced)
        );
        peer.with(|s| s.loads.clear());

        let mut remote = PageDocSession::new(&id, 99).unwrap();
        remote.apply_remote_update_v1(&initial).unwrap();
        remote
            .add_block(
                "remote-paragraph",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Remote edit".into(),
                },
                Some("note-1"),
                None,
                7,
            )
            .unwrap();
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Updated {
                address: address.clone(),
                updates_v1: vec![remote.encode_update_v1().unwrap()],
                timestamp_ms: 30,
            })
        });
        session.process_sync_events(7).unwrap();
        assert_eq!(pulled(&store, &key, &id).await, Some(20));
        store
            .flush_session_mutations(&mut session, None, 8)
            .await
            .unwrap();
        session.open_docs.remove(&id);
        assert_eq!(pulled(&store, &key, &id).await, Some(30));
        session.poll_invalidation_repair(60_006);
        assert_eq!(
            session.workspace_sync_progress(&[]),
            Some(WorkspaceSyncProgress::Synced)
        );
        send_inventory(&mut session, &peer, address.clone(), 30, 60_007);
        assert_eq!(
            session.workspace_sync_progress(&[]),
            Some(WorkspaceSyncProgress::Synced)
        );
        assert!(peer.with(|s| s.loads.is_empty()));

        let (mut reopened, peer) = open(&store, 60_008).await;
        send_inventory(&mut reopened, &peer, address, 30, 60_009);
        assert_eq!(
            reopened.workspace_sync_progress(&[]),
            Some(WorkspaceSyncProgress::Synced)
        );
        assert!(peer.with(|s| s.loads.is_empty()));
    }

    #[tokio::test]
    async fn zero_timestamp_saves_remote_body_without_a_durable_pull_receipt() {
        let store = fixture(1).await;
        let (mut session, peer) = open(&store, 2).await;
        let address = session.doc_address(PAGE).unwrap();
        let key = scoped_peer_key(session.account_scope().unwrap());
        send_inventory(&mut session, &peer, address.clone(), 0, 3);
        catalog_loaded(&peer, address.clone(), &typed_states(&["zero"])[0], 0);
        session.process_sync_events(4).unwrap();
        store
            .flush_session_mutations(&mut session, None, 5)
            .await
            .unwrap();
        assert!(
            store
                .storage()
                .get_doc_readonly(PAGE)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(pulled(&store, &key, PAGE).await, Some(0));
        assert_eq!(
            session.workspace_sync_progress(&[]),
            Some(WorkspaceSyncProgress::Synced)
        );

        let (mut reopened, peer) = open(&store, 6).await;
        send_inventory(&mut reopened, &peer, address.clone(), 0, 7);
        peer.with(|s| assert_eq!(s.loads.as_slice(), std::slice::from_ref(&address)));
    }
}

#[test]
fn a_rate_limit_of_a_page_holds_its_foreground_and_its_background_load() {
    // The page starts in one of the two and goes on in one of them.
    let paths = [(true, false), (false, true), (true, true), (false, false)];
    for (from, to) in paths {
        for (wait, refused) in [(Some(60_000), false), (None, false), (None, true)] {
            let case = format!("{from} to {to}, {wait:?}, refused at once {refused}");
            let limit = |peer: &ScriptedPeer| {
                peer.with(|s| {
                    s.next_load_error = Some(RemoteError::RateLimited {
                        retry_after_ms: wait,
                    })
                })
            };
            let (mut session, peer) = catalog_session(1, None);
            catalog_system_ready(&mut session);
            let address = session.doc_address(PAGE).unwrap();
            let shown = std::slice::from_ref(&address);
            if refused {
                limit(&peer);
            }
            if from {
                session.set_catalog_foreground(shown);
            }
            catalog_inventory(&mut session, &peer, 1, 7);
            if from {
                session.request_foreground_doc(&address, 7);
            }
            let count = || peer.with(|s| s.loads.iter().filter(|a| *a == &address).count());
            assert_eq!(count(), 1, "{case}");
            if !refused {
                peer.with(|s| {
                    s.events.push(PeerSyncEvent::RequestFailed {
                        operation: affine_store::PeerOperation::Load,
                        address: Some(address.clone()),
                        reason: affine_store::PeerFailureReason::RateLimited {
                            retry_after_ms: wait,
                        },
                    })
                });
            }
            session.process_sync_events(7).unwrap();
            session.set_catalog_foreground(if to { shown } else { &[] });
            let end = 7 + wait.unwrap_or(1_000) as i64;
            for now in [8, end - 1] {
                if to {
                    session.request_foreground_doc(&address, now);
                }
                session.process_sync_events(now).unwrap();
                assert_eq!(count(), 1, "{case} at {now}");
            }
            for now in [end, end + 1] {
                session.process_sync_events(now).unwrap();
                assert_eq!(count(), 2, "{case} at {now}");
            }
        }
    }
}

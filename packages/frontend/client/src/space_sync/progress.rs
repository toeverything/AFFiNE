//! Progress of the documents that the workspace replica syncs.

use std::collections::BTreeSet;

use affine_store::{PeerSyncState, workspace_db::TableDocId};

use crate::{
    blob_ingest::BlobUploadState,
    session::{UnhydratedDeltaOrigin, WorkspaceSession},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceSyncProgress {
    Offline,
    Connecting,
    Reconnecting,
    AuthRequired,
    PermissionRevoked,
    RootFailed,
    Failed,
    Syncing { settled: usize, total: usize },
    Synced,
}

impl WorkspaceSyncProgress {
    /// Return a percentage only when some, but not all, of the documents have settled.
    pub fn percent(self) -> Option<u8> {
        match self {
            Self::Syncing { settled, total } if settled > 0 && settled < total => {
                Some((settled as u128 * 100 / total as u128) as u8)
            }
            _ => None,
        }
    }
}

impl WorkspaceSession {
    /// Clear delete tombstones once the Web store has committed their receipts.
    pub fn confirm_web_deletes_persisted(&mut self) {
        if self.web_replica {
            let _ = self.doc_sync.drain_acked_deletes_for_flush();
        }
    }

    /// Sample committed catalog progress and active document work during a replica pass.
    /// `requested` includes pages whose first load has not reached the session yet.
    pub fn workspace_sync_progress(&self, requested: &[String]) -> Option<WorkspaceSyncProgress> {
        use WorkspaceSyncProgress::{
            AuthRequired, Connecting, Offline, PermissionRevoked, Reconnecting, RootFailed, Synced,
            Syncing,
        };

        match self.document_peer()?.state() {
            PeerSyncState::Offline => return Some(Offline),
            PeerSyncState::Connecting => return Some(Connecting),
            PeerSyncState::ReconnectScheduled { .. } => return Some(Reconnecting),
            PeerSyncState::AuthRequired => return Some(AuthRequired),
            PeerSyncState::PermissionRevoked => return Some(PermissionRevoked),
            PeerSyncState::Ready => {}
        }

        let root = self.space_id();
        let coordinator = &self.doc_sync;
        if coordinator.is_missing_on_server(root) || coordinator.progress_load_failed(root) {
            return Some(RootFailed);
        }

        let catalog = self.catalog_progress();
        let (catalog_ready, catalog_settled, catalog_total, catalog_failed) =
            catalog.unwrap_or((true, 0, 0, false));
        if catalog_failed {
            return Some(WorkspaceSyncProgress::Failed);
        }
        let tables = self.managed_workspace_table_ids();
        let unhydrated: BTreeSet<_> = self
            .unhydrated_pending_deltas
            .iter()
            .filter(|(_, deltas)| {
                deltas
                    .iter()
                    .any(|delta| delta.origin == UnhydratedDeltaOrigin::Local)
            })
            .map(|(id, _)| id.as_str())
            .collect();
        let docs: BTreeSet<_> = std::iter::once(root)
            .chain(tables.iter().map(String::as_str))
            .chain(self.open_docs.keys().map(String::as_str))
            .chain(requested.iter().map(String::as_str))
            .chain(coordinator.outstanding_doc_ids())
            .chain(self.unopened_unpushed_docs.keys().map(String::as_str))
            .chain(unhydrated.iter().copied())
            .filter_map(|id| {
                self.doc_address(id)
                    .and_then(|addr| self.local_peer_id(&addr))
            })
            .collect();
        let mut total = catalog_total;
        let mut settled = catalog_settled;
        for id in &docs {
            let entry = coordinator.entry(id);
            // A view can still name the page for one pass after a delete finishes.
            if entry.is_some_and(|entry| {
                matches!(
                    entry.phase,
                    crate::DocSyncPhase::PendingRemoteDelete {
                        acked: true,
                        tombstone_cleared: true,
                        ..
                    }
                )
            }) {
                continue;
            }
            let in_catalog = self.catalog_contains(id);
            let optional_table = id != root && TableDocId::parse(id, &self.user_id).is_some();
            if coordinator.progress_load_failed(id) || coordinator.progress_write_failed(id) {
                return Some(WorkspaceSyncProgress::Failed);
            }
            let finished = coordinator.is_progress_settled(id, optional_table)
                && !unhydrated.contains(id.as_str())
                && !self.unopened_unpushed_docs.contains_key(id);
            if in_catalog {
                if !finished && self.catalog_settled(id) {
                    settled -= 1;
                }
            } else {
                total += 1;
                settled += usize::from(finished);
            }
        }
        if settled < total {
            return Some(Syncing { settled, total });
        }
        let uploading = self
            .blobs
            .values()
            .any(|(record, _)| record.upload_state != BlobUploadState::Uploaded);
        if total == 0
            || !catalog_ready
            || uploading
            || (coordinator.is_repair_pending() && !self.catalog_inventory_is_periodic())
            || self
                .document_peer()
                .is_some_and(|peer| peer.pending_pushes() != 0)
            || (catalog.is_some() && !self.pending_persist_updates.is_empty())
        {
            return Some(Syncing { settled, total });
        }
        Some(Synced)
    }
}

#[cfg(test)]
mod tests {
    use affine_store::{DocDiff, PeerOperation, PeerSyncEvent, workspace_db::WorkspaceDb};
    use blocksuite_playground_doc::session::PageDocSession;
    use y_octo::{
        Any, DocOptions, DocSession, SessionTxOrigin, SessionValue, TypeTarget, YTypeKind,
    };

    use super::*;
    use crate::{HostKind, session::UnhydratedDelta, test_peer::MemoryDocumentPeer};
    use WorkspaceSyncProgress::{Offline, Reconnecting, RootFailed, Synced, Syncing};

    const ROOT: &str = "workspace";

    fn replica(page_count: usize) -> (WorkspaceSession, MemoryDocumentPeer) {
        let mut root: DocSession<()> =
            DocSession::new(DocOptions::from_identity(11, ROOT.into()), 0);
        let meta = root.ensure_root("meta", YTypeKind::Map).unwrap();
        let pages = (0..page_count)
            .map(|page| {
                SessionValue::Map(vec![
                    (
                        "id".into(),
                        SessionValue::Any(Any::String(format!("page-{page}"))),
                    ),
                    (
                        "title".into(),
                        SessionValue::Any(Any::String("Example".into())),
                    ),
                ])
            })
            .collect();
        root.begin_tx(SessionTxOrigin::Untracked).unwrap();
        root.map_set(
            &TypeTarget::from(meta),
            "pages".into(),
            SessionValue::Array(pages),
        )
        .unwrap();
        let update = root.commit_tx().unwrap().unwrap().update;
        let db = WorkspaceDb::from_root_update_v1(ROOT, "user", 12, &update, &[]).unwrap();
        let mut session = WorkspaceSession::from_workspace_db(
            db,
            12,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap();
        let peer = MemoryDocumentPeer::default();
        session.bind_document_peer(Box::new(peer.clone())).unwrap();
        (session, peer)
    }

    fn complete_initial_loads(session: &mut WorkspaceSession, peer: &MemoryDocumentPeer) -> usize {
        peer.set_event(PeerSyncEvent::Loaded {
            address: session.doc_address(ROOT).unwrap(),
            diff: DocDiff {
                state_vector_v1: vec![0, 0],
                update_v1: vec![0, 0],
            },
            timestamp_ms: 3,
        });
        let tables = session.managed_workspace_table_ids();
        for id in &tables {
            peer.set_event(PeerSyncEvent::Missing {
                address: session.doc_address(id).unwrap(),
            });
        }
        session.process_sync_events(3).unwrap();
        tables.len() + 1
    }

    #[test]
    fn ready_and_large_catalogs_count_only_the_root_tables_and_requested_page() {
        for catalog_size in [1_000, 10_000] {
            let (mut session, peer) = replica(catalog_size);
            let page = "page-0";
            let requested = [page.into(), page.into()];
            assert_eq!(
                session
                    .directory()
                    .lock_directory()
                    .db()
                    .root()
                    .list_pages()
                    .unwrap()
                    .len(),
                catalog_size
            );
            peer.set_state(PeerSyncState::Ready);
            peer.set_event(PeerSyncEvent::Ready);
            session.process_sync_events(0).unwrap();
            let total = session.managed_workspace_table_ids().len() + 2;
            assert_eq!(
                session.workspace_sync_progress(&requested),
                Some(Syncing { settled: 0, total })
            );
            let settled = complete_initial_loads(&mut session, &peer);
            let progress = session.workspace_sync_progress(&requested);
            assert_eq!(progress, Some(Syncing { settled, total }));
            assert_eq!(
                progress.unwrap().percent(),
                Some((settled * 100 / total) as u8)
            );
            session.register_loaded_doc(page, PageDocSession::new(page, 13).unwrap());
            session.doc_sync.on_doc_loaded(page, 4);
            assert_eq!(session.workspace_sync_progress(&requested), Some(Synced));
            session.open_docs.remove(page);
            assert_eq!(session.workspace_sync_progress(&[]), Some(Synced));
        }
    }

    #[test]
    fn evicted_loads_writes_and_deletes_wait_for_each_document_once() {
        let (mut session, peer) = replica(2);
        peer.set_state(PeerSyncState::Ready);
        let settled = complete_initial_loads(&mut session, &peer);
        let page = "page-0";
        session.doc_sync.on_doc_loaded(page, 4);
        let first = session.doc_sync.mark_local_write(page);
        let last = session.doc_sync.mark_local_write(page);
        session.doc_sync.mark_load_in_flight(page);
        session.doc_sync.mark_stale_reload_needed(page);
        let pending = Some(Syncing {
            settled,
            total: settled + 1,
        });
        assert_eq!(session.workspace_sync_progress(&[]), pending);

        peer.set_event(PeerSyncEvent::RequestFailed {
            operation: PeerOperation::Push,
            address: session.doc_address(page),
            reason: affine_store::PeerFailureReason::QuotaExceeded,
        });
        session.process_sync_events(5).unwrap();
        assert_eq!(
            session.workspace_sync_progress(&[]),
            Some(WorkspaceSyncProgress::Failed)
        );
        session.doc_sync.on_doc_update_pushed(page, last, 5);
        assert_eq!(
            session.workspace_sync_progress(&[]),
            Some(WorkspaceSyncProgress::Failed)
        );
        session.doc_sync.on_doc_update_pushed(page, first, 5);
        assert_eq!(session.workspace_sync_progress(&[]), pending);
        session.doc_sync.on_doc_loaded(page, 6);
        assert!(session.doc_sync.take_stale_reload_needed(page));
        assert_eq!(session.workspace_sync_progress(&[]), Some(Synced));

        session.unhydrated_pending_deltas.insert(
            page.into(),
            vec![UnhydratedDelta {
                update: vec![1],
                timestamp_ms: None,
                origin: UnhydratedDeltaOrigin::Local,
            }],
        );
        assert_eq!(session.workspace_sync_progress(&[]), pending);
        session.unhydrated_pending_deltas.clear();
        session.doc_sync.mark_permanently_deleted(page);
        session.doc_sync.mark_delete_in_flight(page);
        assert_eq!(session.workspace_sync_progress(&[]), pending);
        session.doc_sync.mark_delete_acked(page);
        assert_eq!(session.workspace_sync_progress(&[]), pending);
        assert_eq!(session.doc_sync.drain_acked_deletes_for_flush(), [page]);
        assert_eq!(session.workspace_sync_progress(&[]), Some(Synced));

        // A reopened page with an early receipt still has a gap to resolve.
        session
            .doc_sync
            .restore_doc_pushes("page-1", Some(0), &[], &[2]);
        assert_eq!(session.workspace_sync_progress(&[]), pending);
        session
            .doc_sync
            .restore_doc_pushes("page-1", Some(2), &[], &[]);
        assert_eq!(session.workspace_sync_progress(&[]), Some(Synced));
    }

    #[test]
    fn blob_only_repair_and_connection_states_cannot_report_completion() {
        let (mut session, peer) = replica(0);
        peer.set_state(PeerSyncState::Ready);
        let total = complete_initial_loads(&mut session, &peer);
        let key = affine_store::blob::compute_blob_key(b"sample");
        session
            .queue_blob_upload(&key, b"sample".to_vec(), "text/plain", 4)
            .unwrap();
        let waiting = Some(Syncing {
            settled: total,
            total,
        });
        let progress = session.workspace_sync_progress(&[]);
        assert_eq!(progress, waiting);
        assert_eq!(progress.and_then(WorkspaceSyncProgress::percent), None);
        session.mark_blob_uploaded(&key);
        assert_eq!(session.workspace_sync_progress(&[]), Some(Synced));
        session.doc_sync.on_invalidation_repair_started();
        assert_eq!(session.workspace_sync_progress(&[]), waiting);

        for (state, progress) in [
            (PeerSyncState::Offline, Offline),
            (
                PeerSyncState::ReconnectScheduled {
                    next_attempt_at_ms: 8,
                },
                Reconnecting,
            ),
            (
                PeerSyncState::AuthRequired,
                WorkspaceSyncProgress::AuthRequired,
            ),
            (
                PeerSyncState::PermissionRevoked,
                WorkspaceSyncProgress::PermissionRevoked,
            ),
        ] {
            peer.set_state(state);
            assert_eq!(session.workspace_sync_progress(&[]), Some(progress));
        }
        peer.set_state(PeerSyncState::Ready);
        session.doc_sync.mark_load_in_flight(ROOT);
        // The first damaged answer starts the one full load that repairs it.
        let repairing = Syncing {
            settled: total - 1,
            total,
        };
        for (now, progress) in [(5, repairing), (6, RootFailed)] {
            peer.set_event(PeerSyncEvent::RequestFailed {
                operation: PeerOperation::Load,
                address: session.doc_address(ROOT),
                reason: affine_store::PeerFailureReason::Protocol,
            });
            session.process_sync_events(now).unwrap();
            assert_eq!(session.workspace_sync_progress(&[]), Some(progress));
        }
    }

    #[test]
    fn a_host_load_survives_page_switch_and_clears_on_reply_or_failure() {
        let (mut session, peer) = replica(2);
        peer.set_state(PeerSyncState::Ready);
        let settled = complete_initial_loads(&mut session, &peer);
        let page = "page-0";
        let requested = [page.to_owned()];
        let address = session.doc_address(page).unwrap();
        let mut old_account = address.clone();
        old_account.scope.user_id = "other-user".into();
        session.record_peer_load_started(&old_account);
        session.record_peer_load_started(&affine_store::DocAddress {
            scope: address.scope.clone(),
            route: affine_store::DocRoute::Userspace {
                id: address.scope.user_id.clone(),
                resource: affine_store::UserspaceResource::EditorSetting,
            },
        });
        assert_eq!(session.workspace_sync_progress(&[]), Some(Synced));
        let pending = Some(Syncing {
            settled,
            total: settled + 1,
        });
        for event in [
            PeerSyncEvent::Loaded {
                address: address.clone(),
                diff: DocDiff {
                    state_vector_v1: vec![0, 0],
                    update_v1: vec![0, 0],
                },
                timestamp_ms: 5,
            },
            PeerSyncEvent::RequestFailed {
                operation: PeerOperation::Load,
                address: Some(address.clone()),
                reason: affine_store::PeerFailureReason::Protocol,
            },
            PeerSyncEvent::Disconnected,
        ] {
            session.record_peer_load_started(&address);
            assert_eq!(session.workspace_sync_progress(&requested), pending);
            assert_eq!(session.workspace_sync_progress(&[]), pending);
            peer.set_event(event);
            session.process_sync_events(5).unwrap();
            assert!(!session.doc_sync.is_load_in_flight(page));
        }
    }

    #[test]
    fn workspace_sync_progress_keeps_a_root_load_failure_until_a_retry_starts() {
        use affine_store::PeerFailureReason::{RateLimited, TransientNetwork};

        for reconnect in [false, true] {
            for reason in [
                TransientNetwork,
                RateLimited {
                    retry_after_ms: Some(1),
                },
            ] {
                let (mut session, peer) = replica(0);
                peer.set_state(PeerSyncState::Ready);
                peer.set_event(PeerSyncEvent::Ready);
                session.process_sync_events(0).unwrap();
                let address = session.doc_address(ROOT).unwrap();
                assert!(peer.take_loads().contains(&address));
                let waiting = session.workspace_sync_progress(&[]);
                assert!(matches!(waiting, Some(Syncing { .. })));

                peer.set_event(PeerSyncEvent::RequestFailed {
                    operation: PeerOperation::Load,
                    address: Some(address.clone()),
                    reason,
                });
                let mut host = crate::MemoryHostBridge::new(HostKind::Native, "test");
                let url = "wss://app.affine.pro/socket";
                session.on_tick(&mut host, url, 1).unwrap();
                session.on_tick(&mut host, url, 2).unwrap();
                assert!(!session.doc_sync.is_load_in_flight(ROOT));
                assert!(peer.take_loads().is_empty());
                assert_eq!(session.workspace_sync_progress(&[]), Some(RootFailed));

                if reconnect {
                    peer.set_state(PeerSyncState::Offline);
                    peer.set_event(PeerSyncEvent::Disconnected);
                    session.process_sync_events(2).unwrap();
                    assert_eq!(session.workspace_sync_progress(&[]), Some(Offline));
                    peer.set_state(PeerSyncState::Ready);
                    peer.set_event(PeerSyncEvent::Ready);
                    session.process_sync_events(2).unwrap();
                } else {
                    session.reset_sync(&[], 2).unwrap();
                }
                assert!(peer.take_loads().contains(&address));
                assert!(session.doc_sync.is_load_in_flight(ROOT));
                assert_eq!(session.workspace_sync_progress(&[]), waiting);
                complete_initial_loads(&mut session, &peer);
                assert_eq!(session.workspace_sync_progress(&[]), Some(Synced));
            }
        }
    }

    #[test]
    fn a_root_retry_during_a_rate_limit_goes_out_after_the_wait() {
        let (mut session, peer) = replica(0);
        peer.set_state(PeerSyncState::Ready);
        peer.set_event(PeerSyncEvent::Ready);
        session.process_sync_events(0).unwrap();
        let address = session.doc_address(ROOT).unwrap();
        assert!(peer.take_loads().contains(&address));
        peer.set_event(PeerSyncEvent::RequestFailed {
            operation: PeerOperation::Load,
            address: Some(address.clone()),
            reason: affine_store::PeerFailureReason::RateLimited {
                retry_after_ms: Some(100),
            },
        });
        session.process_sync_events(1).unwrap();
        assert_eq!(session.workspace_sync_progress(&[]), Some(RootFailed));
        session.reset_sync(&[], 2).unwrap();
        session.process_sync_events(100).unwrap();
        assert!(!peer.take_loads().contains(&address));
        let waiting = session.workspace_sync_progress(&[]);
        assert!(matches!(waiting, Some(Syncing { .. })), "{waiting:?}");
        session.process_sync_events(101).unwrap();
        assert!(peer.take_loads().contains(&address));
        assert!(session.doc_sync.is_load_in_flight(ROOT));
    }

    #[test]
    fn workspace_sync_progress_recovers_from_delete_failure_until_web_commit() {
        let (mut session, peer) = replica(2);
        peer.set_state(PeerSyncState::Ready);
        let settled = complete_initial_loads(&mut session, &peer);
        let page = "page-0";
        let address = session.doc_address(page).unwrap();
        session.restore_web_replica_mutations([], [page.to_owned()]);
        session.enable_catalog_sync([]);
        peer.set_event(PeerSyncEvent::Inventory {
            timestamps: Default::default(),
        });
        session.process_sync_events(3).unwrap();
        session.doc_sync.mark_delete_in_flight(page);
        let awaiting_commit = Some(Syncing {
            settled,
            total: settled + 1,
        });
        assert_eq!(session.workspace_sync_progress(&[]), awaiting_commit);

        peer.set_event(PeerSyncEvent::RequestFailed {
            operation: PeerOperation::Delete,
            address: Some(address.clone()),
            reason: affine_store::PeerFailureReason::QuotaExceeded,
        });
        session.process_sync_events(4).unwrap();
        assert_eq!(
            session.workspace_sync_progress(&[]),
            Some(WorkspaceSyncProgress::Failed)
        );
        assert_eq!(
            session.doc_sync.pending_delete_doc_ids_to_dispatch(),
            [page]
        );

        session.doc_sync.mark_delete_in_flight(page);
        peer.set_event(PeerSyncEvent::Deleted {
            addresses: vec![address],
        });
        session.process_sync_events(5).unwrap();
        assert_eq!(session.workspace_sync_progress(&[]), awaiting_commit);
        assert!(
            session
                .doc_sync
                .pending_delete_doc_ids_to_dispatch()
                .is_empty()
        );
        session.confirm_web_deletes_persisted();
        assert_eq!(session.workspace_sync_progress(&[]), Some(Synced));
    }
}

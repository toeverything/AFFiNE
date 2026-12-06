use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use affine_client::{ClientError, ClientResult, DocSyncPhase, HostKind, WorkspaceSession};
use affine_store::workspace_db::{TableDocId, WORKSPACE_DB_TABLE_NAMES, WorkspaceDb};
use blocksuite_playground_doc::{
    crdt_v1::merge_crdt_updates_v1, session::PageDocSession, try_random_client_id,
};

use super::{AccountScope, DesktopCloudWorkspace};
use crate::{
    StoredDocs,
    doc_store::{WorkspaceBucket, load_workspace},
};

fn store_error(error: impl std::fmt::Display) -> ClientError {
    ClientError::Store(error.to_string())
}

/// Decode the existing account-scoped workspace frames for the Web host.
pub fn web_cloud_workspace(
    scope: &AccountScope,
    id: &str,
    mut frames: StoredDocs,
    unpushed: impl IntoIterator<Item = String>,
    deleted: impl IntoIterator<Item = String>,
    now: i64,
) -> ClientResult<DesktopCloudWorkspace> {
    let client = try_random_client_id().map_err(store_error)?;
    let merge = |frames: Vec<Vec<u8>>| {
        let slices: Vec<_> = frames.iter().map(Vec::as_slice).collect();
        merge_crdt_updates_v1(&slices).map_err(store_error)
    };
    let mut db = if let Some(root) = frames.remove(id) {
        WorkspaceDb::from_root_update_v1(id, &scope.user_id, client, &merge(root)?, &[])
            .map_err(store_error)?
    } else {
        WorkspaceDb::new(id, &scope.user_id, client)
    };
    let mut pages = Vec::new();
    for (doc, frames) in frames {
        let bytes = merge(frames)?;
        if let Some(table) = TableDocId::parse(&doc, &scope.user_id) {
            db.load_table_doc(table, &bytes).map_err(store_error)?;
        } else if !doc.starts_with("userdata$") {
            let mut page = PageDocSession::new(&doc, client).map_err(store_error)?;
            page.apply_remote_update_v1(&bytes).map_err(store_error)?;
            pages.push((doc, page));
        }
    }
    let mut session = WorkspaceSession::from_workspace_db(
        db,
        client,
        HostKind::Web,
        scope.origin.as_str(),
        scope.origin.as_str(),
        now,
    )?;
    session.restore_web_replica_mutations(unpushed, deleted);
    for (id, page) in pages {
        session.register_loaded_doc(id, page);
    }
    let bucket = web_cloud_bucket(&session)?;
    Ok(DesktopCloudWorkspace {
        session: Arc::new(Mutex::new(session)),
        editor_updates: Default::default(),
        bucket,
    })
}

pub fn web_cloud_bucket(session: &WorkspaceSession) -> ClientResult<WorkspaceBucket> {
    let directory = session.directory().lock_directory();
    let db = directory.db();
    let root = db.root().encode_update_v1().map_err(store_error)?;
    let client = session.client_id();
    let mut tables = Vec::new();
    for &table in WORKSPACE_DB_TABLE_NAMES {
        if let Some(doc) = db.db_table(table) {
            tables.push((table, doc.encode_update_v1().map_err(store_error)?));
        }
    }
    let table_frames: Vec<_> = tables
        .iter()
        .map(|(table, bytes)| (*table, bytes.as_slice()))
        .collect();
    let shell_db =
        WorkspaceDb::from_root_update_v1(db.space_id(), db.user_id(), client, &root, &table_frames)
            .map_err(store_error)?;
    let loaded = load_workspace(shell_db, client).map_err(store_error)?;
    Ok(WorkspaceBucket {
        directory: loaded.directory,
        docs: loaded.docs,
        folder_rows: loaded.folder_rows,
        folder_cache: Default::default(),
        collections: Vec::new(),
        tag_colors: Default::default(),
        link_graph: Default::default(),
    })
}

pub struct WebSignOutCopy {
    pub id: String,
    pub name: String,
    pub docs: Vec<(String, Vec<u8>)>,
    pub blobs: super::DesktopCopyBlobs,
    bucket: WorkspaceBucket,
}

pub fn web_sign_out_copy(
    session: &WorkspaceSession,
    blobs: super::DesktopCopyBlobs,
) -> ClientResult<WebSignOutCopy> {
    let id = local_copy_id(session.space_id())?;
    let workspace = session.space_id();
    let bucket = web_cloud_bucket(session)?;
    let mut store = crate::DesktopDocStore::showcase_shell(bucket.directory);
    store.workspaces = vec![crate::DesktopWorkspace {
        id: workspace.to_owned(),
        name: String::new(),
        kind: crate::WorkspaceKind::Cloud,
    }];
    store.sync_active_workspace_name_from_root();
    let source_name = &store.active_workspace().name;
    let name = if source_name.is_empty() {
        "Local copy".to_owned()
    } else {
        format!("{source_name} (Local copy)")
    };
    store.docs = bucket.docs;
    store.folder_rows = bucket.folder_rows;
    store.collections.clear();
    store.tag_colors.clear();
    store.load_navigation();
    let payloads = blobs
        .iter()
        .map(|(key, _, bytes)| (key.clone(), bytes.clone()))
        .collect();
    let mut snapshot = store
        .snapshot_workspace_for_local_copy(workspace, &id, session, payloads)
        .map_err(store_error)?;
    let mimes: std::collections::BTreeMap<_, _> = blobs
        .into_iter()
        .map(|(key, mime, _)| (key, mime))
        .collect();
    for (key, mime, _) in &mut snapshot.blobs {
        if let Some(value) = mimes.get(key) {
            mime.clone_from(value);
        }
    }
    Ok(WebSignOutCopy {
        id,
        name,
        docs: snapshot.docs,
        blobs: snapshot.blobs,
        bucket: snapshot.bucket,
    })
}

pub(crate) fn local_copy_id(workspace: &str) -> ClientResult<String> {
    let suffix = try_random_client_id().map_err(store_error)?;
    Ok(format!("{workspace}-local-{suffix:x}"))
}

impl crate::DesktopShellView {
    pub(super) fn bind_evacuated_web_copy(&mut self) {
        if let Err(error) = self.bind_web_local_copy() {
            self.cloud.error = Some(error.to_string());
        }
    }

    pub(super) fn bind_web_local_copy(&mut self) -> anyhow::Result<()> {
        let id = self.state.store.active_workspace().id.clone();
        if self.cloud.unbound_web_copies.contains(&id) {
            self.seed_new_local_workspace()?;
            self.cloud.unbound_web_copies.remove(&id);
        }
        Ok(())
    }

    /// Register the local copies after the host saves them.
    pub fn register_web_sign_out_copies(&mut self, copies: Vec<WebSignOutCopy>) {
        if copies.is_empty() {
            return;
        }
        for copy in copies {
            self.cloud.unbound_web_copies.insert(copy.id.clone());
            let blobs = copy
                .blobs
                .into_iter()
                .map(|(key, _, bytes)| (key, Arc::new(bytes)))
                .collect();
            self.editor_host.seed_workspace_blobs(&copy.id, &blobs);
            self.state
                .store
                .append_local_workspace_with_bucket(copy.id, copy.name, copy.bucket);
        }
        self.save_local_workspaces();
    }
}

/// Only an accepted push receipt can clear pending Web replica content.
pub fn web_acknowledged_docs(
    session: &WorkspaceSession,
    unpushed: &BTreeMap<String, u64>,
) -> Vec<String> {
    unpushed
        .iter()
        .filter(|(id, required)| {
            session.doc_sync().is_push_acked(id, **required)
                && session
                    .doc_sync()
                    .entry(id)
                    .is_some_and(|entry| entry.server_has_state && !entry.needs_push)
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// A document deletion is complete only when its own receipt arrives.
pub fn web_acknowledged_deletes(
    session: &WorkspaceSession,
    deleted: &BTreeSet<String>,
) -> Vec<String> {
    deleted
        .iter()
        .filter(|id| {
            session.doc_sync().entry(id).is_some_and(|entry| {
                matches!(
                    entry.phase,
                    DocSyncPhase::PendingRemoteDelete { acked: true, .. }
                )
            })
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use affine_client::{
        EditorDocMode, MemoryHostBridge, WorkspaceSyncStatus,
        auth::{AuthCoordinator, SignOutGuard},
        remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult},
    };
    use affine_store::{
        CanonicalOrigin, CommitReceipt, DocAddress, DocDiff, PeerSyncEvent, PeerSyncState,
    };

    use super::*;

    const ORIGIN: &str = "https://example.test";
    const SPACE: &str = "workspace";

    #[derive(Default)]
    struct Network {
        ready: bool,
        events: Vec<PeerSyncEvent>,
        queued: Vec<CommitReceipt>,
        sent: Vec<CommitReceipt>,
        deletes: Vec<DocAddress>,
    }

    struct TestPeer {
        network: Arc<Mutex<Network>>,
    }

    impl DocumentPeer for TestPeer {
        fn state(&self) -> PeerSyncState {
            if self.network.lock().unwrap().ready {
                PeerSyncState::Ready
            } else {
                PeerSyncState::Offline
            }
        }

        fn pending_pushes(&self) -> usize {
            let network = self.network.lock().unwrap();
            network.sent.len() + network.queued.len()
        }

        fn load(&mut self, address: DocAddress, _: i64) -> RemoteResult<()> {
            self.network
                .lock()
                .unwrap()
                .events
                .push(PeerSyncEvent::Missing { address });
            Ok(())
        }

        fn diff(
            &mut self,
            address: DocAddress,
            state_vector_v1: Vec<u8>,
            _: i64,
        ) -> RemoteResult<()> {
            // The load sees the same state but does not return a push receipt.
            self.network
                .lock()
                .unwrap()
                .events
                .push(PeerSyncEvent::Loaded {
                    address,
                    diff: DocDiff {
                        state_vector_v1,
                        update_v1: vec![0, 0],
                    },
                    timestamp_ms: 10,
                });
            Ok(())
        }
        fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
            assert!(!update.update_v1.is_empty());
            let receipt = CommitReceipt {
                address: update.address,
                seq: update.seq,
            };
            let mut network = self.network.lock().unwrap();
            if network.ready {
                network.sent.push(receipt);
            } else {
                network.queued.push(receipt);
            }
            Ok(())
        }
        fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, address: DocAddress, _: i64) -> RemoteResult<()> {
            let mut network = self.network.lock().unwrap();
            assert!(network.ready);
            network.deletes.push(address);
            Ok(())
        }
        fn discard(&mut self, _: &DocAddress) {}
        fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            std::mem::take(&mut self.network.lock().unwrap().events)
        }
        fn on_input(&mut self, input: PeerInput<'_>, _: i64) -> RemoteResult<()> {
            let mut network = self.network.lock().unwrap();
            if matches!(input, PeerInput::Tick) && network.ready {
                let queued = std::mem::take(&mut network.queued);
                network.sent.extend(queued);
            }
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    fn save_frames(
        session: &mut WorkspaceSession,
        frames: &mut StoredDocs,
        pending: &mut BTreeMap<String, u64>,
    ) {
        for (frame, receipt) in session.drain_web_replica_updates() {
            if let Some(seq) = receipt {
                let required = pending.entry(frame.doc_id.clone()).or_default();
                *required = (*required).max(seq);
            }
            frames.entry(frame.doc_id).or_default().push(frame.update);
        }
        for id in web_acknowledged_docs(session, pending) {
            pending.remove(&id);
        }
    }

    fn edit(session: &mut WorkspaceSession, id: &str, index: u64, text: &str) {
        let mut editor = PageDocSession::new(id, 42 + index).unwrap();
        editor
            .apply_remote_update_v1(&session.doc_update_v1(id).unwrap())
            .unwrap();
        let frame = editor
            .insert_text("p-1", "prop:text", index, text, 100 + index)
            .unwrap()
            .unwrap();
        assert!(
            session
                .merge_local_doc_update(id, &frame.update, 100 + index as i64)
                .unwrap()
        );
    }

    #[test]
    fn web_replica_cold_open_replays_pending_frames_until_the_peer_acknowledges_them() {
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "user".into(),
        };
        let mut db = WorkspaceDb::new(SPACE, &scope.user_id, 1);
        db.initialize_meta().unwrap();
        let mut frames =
            StoredDocs::from([(SPACE.into(), vec![db.root().encode_update_v1().unwrap()])]);
        let first = web_cloud_workspace(&scope, SPACE, frames.clone(), [], [], 1).unwrap();
        let offline = Arc::new(Mutex::new(Network::default()));
        let mut session = first.session.lock().unwrap();
        session
            .bind_document_peer(Box::new(TestPeer { network: offline }))
            .unwrap();
        let (doc, initial) = session
            .create_document("Offline", EditorDocMode::Page, Some("offline"), 2)
            .unwrap();
        let id = doc.id.as_str();
        session.enqueue_pending_persist_updates(initial);
        edit(&mut session, id, 0, "a");
        edit(&mut session, id, 1, "b");

        let mut pending = BTreeMap::new();
        save_frames(&mut session, &mut frames, &mut pending);
        assert_eq!(frames[id].len(), 3);
        assert_eq!(
            pending
                .keys()
                .map(String::as_str)
                .collect::<std::collections::BTreeSet<_>>(),
            std::collections::BTreeSet::from([SPACE, id])
        );
        drop(session);

        let cold = web_cloud_workspace(
            &scope,
            SPACE,
            frames.clone(),
            pending.keys().cloned(),
            [],
            3,
        )
        .unwrap();
        let mut session = cold.session.lock().unwrap();
        pending.values_mut().for_each(|seq| *seq = 1);
        let snapshot = session.doc_snapshot(id).unwrap();
        assert!(snapshot.root.unwrap().walk().any(|block| matches!(
            &block.content, blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. }
                if text.plain == "ab"
        )));
        assert_eq!(session.pending_push_doc_ids().len(), 2);
        assert!(matches!(
            AuthCoordinator::sign_out_guard(session.pending_push_doc_ids().len()),
            SignOutGuard::UnsyncedChanges {
                pending_count: 2,
                ..
            }
        ));
        let network = Arc::new(Mutex::new(Network {
            ready: true,
            events: vec![PeerSyncEvent::Ready],
            ..Network::default()
        }));
        session
            .bind_document_peer(Box::new(TestPeer {
                network: network.clone(),
            }))
            .unwrap();
        let mut host = MemoryHostBridge::new(HostKind::Web, "web-test");
        session.on_tick(&mut host, ORIGIN, 4).unwrap();
        session.on_tick(&mut host, ORIGIN, 5).unwrap();
        assert_eq!(session.pending_push_doc_ids().len(), 2);
        assert!(web_acknowledged_docs(&session, &pending).is_empty());
        {
            let mut peer = network.lock().unwrap();
            let sent = std::mem::take(&mut peer.sent);
            assert_eq!(sent.len(), 2);
            peer.events
                .extend(sent.into_iter().map(|receipt| PeerSyncEvent::Committed {
                    receipt,
                    timestamp_ms: 11,
                }));
        }
        session.on_tick(&mut host, ORIGIN, 6).unwrap();
        save_frames(&mut session, &mut frames, &mut pending);
        assert!(session.pending_push_doc_ids().is_empty());
        assert!(pending.is_empty());
        let clean = web_cloud_workspace(
            &scope,
            SPACE,
            frames.clone(),
            pending.keys().cloned(),
            [],
            7,
        )
        .unwrap();
        assert!(
            clean
                .session
                .lock()
                .unwrap()
                .pending_push_doc_ids()
                .is_empty()
        );

        edit(&mut session, id, 2, "c");
        save_frames(&mut session, &mut frames, &mut pending);
        let cold = web_cloud_workspace(&scope, SPACE, frames, pending.into_keys(), [], 8).unwrap();
        assert_eq!(cold.session.lock().unwrap().pending_push_doc_ids(), [id]);
    }

    #[test]
    fn web_replica_hot_and_cold_delete_wait_for_the_document_receipt() {
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "user".into(),
        };
        let mut db = WorkspaceDb::new(SPACE, &scope.user_id, 1);
        db.initialize_meta().unwrap();
        let mut baseline =
            StoredDocs::from([(SPACE.into(), vec![db.root().encode_update_v1().unwrap()])]);
        let seed = web_cloud_workspace(&scope, SPACE, baseline.clone(), [], [], 1).unwrap();
        let (doc, initial) = seed
            .session
            .lock()
            .unwrap()
            .create_document("Existing page", EditorDocMode::Page, Some("existing"), 2)
            .unwrap();
        let id = doc.id.as_str();
        for frame in initial {
            baseline.entry(frame.doc_id).or_default().push(frame.update);
        }
        let mut host = MemoryHostBridge::new(HostKind::Web, "web-delete-test");

        for cold in [false, true] {
            let mut frames = baseline.clone();
            let replica = web_cloud_workspace(&scope, SPACE, frames.clone(), [], [], 3).unwrap();
            let network = Arc::new(Mutex::new(Network::default()));
            let cold_replica;
            let mut session = replica.session.lock().unwrap();
            session
                .bind_document_peer(Box::new(TestPeer {
                    network: network.clone(),
                }))
                .unwrap();
            assert!(session.is_doc_loaded(id));
            assert!(session.trash_document(id, 4).unwrap());
            assert!(session.delete_document_permanently(id, 5).unwrap());
            let mut pending = BTreeMap::new();
            save_frames(&mut session, &mut frames, &mut pending);
            let mut deleted: BTreeSet<_> =
                session.drain_pending_deleted_docs().into_iter().collect();
            for id in &deleted {
                frames.remove(id);
            }
            assert_eq!(deleted, BTreeSet::from([id.to_owned()]));
            assert!(!frames.contains_key(id));

            let network = if cold {
                drop(session);
                cold_replica = web_cloud_workspace(
                    &scope,
                    SPACE,
                    frames.clone(),
                    pending.keys().cloned(),
                    deleted.iter().cloned(),
                    6,
                )
                .unwrap();
                session = cold_replica.session.lock().unwrap();
                pending.values_mut().for_each(|seq| *seq = 1);
                let network = Arc::new(Mutex::new(Network::default()));
                session
                    .bind_document_peer(Box::new(TestPeer {
                        network: network.clone(),
                    }))
                    .unwrap();
                network
            } else {
                network
            };
            assert!(session.is_permanently_deleted(id));
            assert!(session.sync_status().pending_count() > 0);
            {
                let mut peer = network.lock().unwrap();
                assert!(peer.deletes.is_empty());
                peer.ready = true;
                peer.events.push(PeerSyncEvent::Ready);
            }
            session.on_tick(&mut host, ORIGIN, 7).unwrap();
            session.on_tick(&mut host, ORIGIN, 8).unwrap();
            let address = session.doc_address(id).unwrap();
            {
                let mut peer = network.lock().unwrap();
                assert_eq!(peer.deletes, std::slice::from_ref(&address));
                let sent = std::mem::take(&mut peer.sent);
                assert!(!sent.is_empty());
                for receipt in sent {
                    assert_eq!(receipt.address, session.doc_address(SPACE).unwrap());
                    peer.events.push(PeerSyncEvent::Committed {
                        receipt,
                        timestamp_ms: 11,
                    });
                }
            }
            session.on_tick(&mut host, ORIGIN, 9).unwrap();
            save_frames(&mut session, &mut frames, &mut pending);
            assert!(pending.is_empty());
            assert_eq!(
                session.sync_status(),
                WorkspaceSyncStatus::Syncing { pending_updates: 1 }
            );
            assert!(web_acknowledged_deletes(&session, &deleted).is_empty());
            assert!(matches!(
                AuthCoordinator::sign_out_guard(session.sync_status().pending_count()),
                SignOutGuard::UnsyncedChanges {
                    pending_count: 1,
                    ..
                }
            ));

            {
                let mut peer = network.lock().unwrap();
                assert_eq!(peer.deletes, std::slice::from_ref(&address));
                peer.events.push(PeerSyncEvent::Deleted {
                    addresses: vec![address],
                });
            }
            session.on_tick(&mut host, ORIGIN, 10).unwrap();
            assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);
            assert_eq!(web_acknowledged_deletes(&session, &deleted), [id]);
            for acknowledged in web_acknowledged_deletes(&session, &deleted) {
                deleted.remove(&acknowledged);
            }
            let clean =
                web_cloud_workspace(&scope, SPACE, frames, pending.into_keys(), deleted, 11)
                    .unwrap();
            let mut clean = clean.session.lock().unwrap();
            let clean_network = Arc::new(Mutex::new(Network {
                ready: true,
                events: vec![PeerSyncEvent::Ready],
                ..Network::default()
            }));
            clean
                .bind_document_peer(Box::new(TestPeer {
                    network: clean_network.clone(),
                }))
                .unwrap();
            clean.on_tick(&mut host, ORIGIN, 12).unwrap();
            clean.on_tick(&mut host, ORIGIN, 13).unwrap();
            assert_eq!(clean.sync_status(), WorkspaceSyncStatus::Synced);
            assert!(clean_network.lock().unwrap().deletes.is_empty());
            eprintln!(
                "{} delete: one remote request, pending after root ACK = 1, pending after delete receipt and reopen = 0, replayed requests = 0",
                if cold { "cold" } else { "hot" }
            );
        }
    }
}

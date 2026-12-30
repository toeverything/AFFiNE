use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use affine_client::{ClientError, ClientResult, DocSyncPhase, HostKind, WorkspaceSession};
use affine_store::workspace_db::{
    TableDocId, USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES, WorkspaceDb,
};
use blocksuite_playground_doc::{
    crdt_v1::{merge_crdt_updates_v1, validate_crdt_snapshot_v1},
    read::BlockContent,
    session::PageDocSession,
    try_random_client_id,
};

use super::{AccountScope, DesktopCloudWorkspace};
use crate::{
    StoredDocs,
    doc_store::{
        LoadedWorkspaceMetadata, WorkspaceBucket, load_workspace, load_workspace_metadata,
    },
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

/// Merge durable IndexedDB frames into the current replica.
pub fn web_install_replica_doc(
    session: &mut WorkspaceSession,
    doc_id: &str,
    frames: &[Vec<u8>],
    foreground: bool,
) -> ClientResult<()> {
    let slices: Vec<_> = frames.iter().map(Vec::as_slice).collect();
    let bytes = merge_crdt_updates_v1(&slices).map_err(store_error)?;
    if bytes.is_empty() || bytes == [0, 0] {
        return Err(store_error("The stored document has no content"));
    }
    if doc_id == session.space_id() {
        session
            .directory()
            .lock_directory()
            .db_mut()
            .apply_remote_root_update(&bytes)
            .map_err(store_error)?;
    } else {
        let mut directory = session.directory().lock_directory();
        if let Some(table) = TableDocId::parse(doc_id, directory.db().user_id()) {
            directory
                .db_mut()
                .load_table_doc(table, &bytes)
                .map_err(store_error)?;
            return Ok(());
        }
        drop(directory);
        validate_crdt_snapshot_v1(&bytes).map_err(store_error)?;
        let mut page = PageDocSession::new(doc_id, session.client_id()).map_err(store_error)?;
        page.apply_remote_update_v1(&bytes).map_err(store_error)?;
        if page
            .read_page_snapshot()
            .map_err(store_error)?
            .root
            .is_none()
        {
            return Err(store_error("The stored document has no page root"));
        }
        if foreground {
            session.install_loaded_doc(doc_id, page)?;
        } else {
            session.merge_web_unopened_doc(doc_id.to_owned(), page)?;
        }
        session.seed_disk_baseline_docs([doc_id.to_owned()]);
    }
    Ok(())
}

fn clone_shell_db(session: &WorkspaceSession) -> ClientResult<WorkspaceDb> {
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
    let mut userdata = Vec::new();
    for &table in USERDATA_TABLE_NAMES {
        if let Some(doc) = db.userdata_table(table) {
            userdata.push((table, doc.encode_update_v1().map_err(store_error)?));
        }
    }
    let space_id = db.space_id().to_owned();
    let user_id = db.user_id().to_owned();
    drop(directory);
    let table_frames: Vec<_> = tables
        .iter()
        .map(|(table, bytes)| (*table, bytes.as_slice()))
        .collect();
    let mut shell_db =
        WorkspaceDb::from_root_update_v1(&space_id, &user_id, client, &root, &table_frames)
            .map_err(store_error)?;
    for (table, bytes) in userdata {
        shell_db
            .load_userdata_table(table, &bytes)
            .map_err(store_error)?;
    }
    Ok(shell_db)
}

pub fn web_cloud_bucket(session: &WorkspaceSession) -> ClientResult<WorkspaceBucket> {
    let shell_db = clone_shell_db(session)?;
    let loaded = load_workspace(shell_db, session.client_id()).map_err(store_error)?;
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

pub(crate) fn web_cloud_metadata(session: &WorkspaceSession) -> Option<LoadedWorkspaceMetadata> {
    let shell_db = clone_shell_db(session).ok()?;
    load_workspace_metadata(shell_db).ok()
}

/// Collect a page and the document that authorizes each of its attachments.
pub fn web_collect_copy_page(
    id: &str,
    frames: &[Vec<u8>],
    live: Option<Vec<u8>>,
    sources: &mut std::collections::BTreeMap<String, String>,
) -> affine_client::ClientResult<Vec<u8>> {
    use blocksuite_playground_doc::crdt_v1::{merge_crdt_updates_v1, read_validated_snapshot_v1};
    let slices: Vec<_> = frames
        .iter()
        .map(Vec::as_slice)
        .chain(live.as_deref())
        .collect();
    let error = |error: blocksuite_playground_doc::DocError| {
        affine_client::ClientError::Store(error.to_string())
    };
    let bytes = merge_crdt_updates_v1(&slices).map_err(error)?;
    let snapshot = read_validated_snapshot_v1(id, &bytes).map_err(error)?;
    if snapshot.root.is_none() {
        return Err(affine_client::ClientError::Store(
            "A workspace document has no page root".into(),
        ));
    }
    for node in snapshot.root.iter().chain(&snapshot.detached) {
        for block in node.walk() {
            if let BlockContent::Image { source_id, .. }
            | BlockContent::Attachment { source_id, .. } = &block.content
                && !source_id.is_empty()
            {
                sources
                    .entry(source_id.clone())
                    .or_insert_with(|| id.to_owned());
            }
        }
    }
    Ok(bytes)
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
    web_sign_out_copy_with_cold_docs(session, BTreeMap::new(), blobs)
}

pub fn web_sign_out_copy_with_cold_docs(
    session: &WorkspaceSession,
    cold_docs: BTreeMap<String, Vec<u8>>,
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
    let payloads = affine_client::collect_btree_map(
        blobs
            .iter()
            .map(|(key, _, bytes)| (key.clone(), bytes.clone())),
    );
    let mut snapshot = store
        .snapshot_workspace_for_local_copy_with_cold_docs(
            workspace, &id, session, cold_docs, payloads,
        )
        .map_err(store_error)?;
    let mimes =
        affine_client::collect_btree_map(blobs.into_iter().map(|(key, mime, _)| (key, mime)));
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
            let blobs = affine_client::collect_btree_map(
                copy.blobs
                    .into_iter()
                    .map(|(key, _, bytes)| (key, Arc::new(bytes))),
            );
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
        refuse_push: bool,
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
            if network.refuse_push {
                return Err(affine_client::remote::RemoteError::TransientNetwork);
            }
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

    fn edit(session: &mut WorkspaceSession, id: &str, index: u64, text: &str, now: i64) {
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
                .merge_local_doc_update(id, &frame.update, now)
                .unwrap()
        );
    }

    #[test]
    fn web_copy_keeps_more_than_sixteen_cold_pages_and_their_attachments() {
        use affine_store::workspace_db::PageIdSource;
        use blocksuite_playground_doc::schema::BlockSpec;

        let scope = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "user".into(),
        };
        let mut db = WorkspaceDb::new(SPACE, &scope.user_id, 11);
        db.initialize_meta().unwrap();
        let mut docs = BTreeMap::new();
        let mut sources = BTreeMap::new();
        for index in 0..24 {
            let id = format!("page-{index}");
            db.create_page(PageIdSource::Explicit(&id), &id, 12)
                .unwrap();
            let mut page = PageDocSession::new(&id, 11).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page { title: id.clone() },
                None,
                None,
                12,
            )
            .unwrap();
            if index == 23 {
                page.add_block(
                    "file",
                    BlockSpec::Attachment {
                        name: "note.txt".into(),
                        size: 3,
                        mime_type: "text/plain".into(),
                        source_id: "cold-only".into(),
                        caption: String::new(),
                        embed: false,
                    },
                    Some("root"),
                    None,
                    12,
                )
                .unwrap();
                db.trash_page(&id, 13).unwrap();
            }
            let frame = page.encode_update_v1().unwrap();
            let body = web_collect_copy_page(&id, &[frame], None, &mut sources).unwrap();
            docs.insert(id, body);
        }
        assert_eq!(
            sources,
            BTreeMap::from([("cold-only".into(), "page-23".into())])
        );
        let frames =
            StoredDocs::from([(SPACE.into(), vec![db.root().encode_update_v1().unwrap()])]);
        let workspace = web_cloud_workspace(&scope, SPACE, frames, [], [], 14).unwrap();
        let session = workspace.session.lock().unwrap();
        let blobs = vec![("cold-only".into(), "text/plain".into(), b"abc".to_vec())];
        let copy = web_sign_out_copy_with_cold_docs(&session, docs.clone(), blobs.clone()).unwrap();
        assert_eq!(session.loaded_doc_count(), 0);
        assert_eq!(copy.blobs, blobs);
        assert_eq!(
            copy.docs
                .iter()
                .filter(|(id, _)| docs.contains_key(id))
                .count(),
            24
        );
        assert!(copy.bucket.docs["page-23"].meta.trashed);
        let (_, root) = copy.docs.iter().find(|(key, _)| key == &copy.id).unwrap();
        let stored = WorkspaceDb::from_root_update_v1(&copy.id, "local", 71, root, &[]).unwrap();
        let meta = stored.root().get_page("page-23").unwrap().unwrap();
        assert!(meta.trashed);
        assert_eq!(meta.trash_date_ms, Some(13));
    }

    #[test]
    fn web_workspace_profile_root_clears_with_one_receipt_and_keeps_a_refused_push() {
        use crate::doc_store::{PendingUpdates, SessionWriter, read_root_workspace_profile};

        let scope = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "user".into(),
        };
        let avatar = affine_store::blob::compute_blob_key(b"photo");
        for (name, refuse_push) in [(true, false), (false, false), (false, true)] {
            let mut store = crate::DesktopDocStore::seed_showcase("2026-12-12");
            let space = store.active_workspace().id.clone();
            let mut db = WorkspaceDb::new(&space, &scope.user_id, 1);
            db.initialize_meta().unwrap();
            let baseline = db.root().encode_state_vector_v1().unwrap();
            let mut frames =
                StoredDocs::from([(space.clone(), vec![db.root().encode_update_v1().unwrap()])]);
            let shared = web_cloud_workspace(&scope, &space, frames.clone(), [], [], 1)
                .unwrap()
                .session;
            let network = Arc::new(Mutex::new(Network {
                ready: true,
                refuse_push,
                ..Network::default()
            }));
            shared
                .lock()
                .unwrap()
                .bind_document_peer(Box::new(TestPeer {
                    network: network.clone(),
                }))
                .unwrap();
            store.bind_writer(SessionWriter::new(
                &space,
                shared.clone(),
                PendingUpdates::default(),
                1,
            ));
            if name {
                assert!(store.rename_workspace("Design Lab"));
            } else {
                store.set_workspace_avatar_key(&avatar).unwrap();
            }

            let mut session = shared.lock().unwrap();
            let mut pending = BTreeMap::new();
            save_frames(&mut session, &mut frames, &mut pending);
            assert_eq!(frames[&space].len(), 2);
            db.apply_remote_root_update(&frames[&space][1]).unwrap();
            let profile = read_root_workspace_profile(db.root());
            if name {
                assert_eq!(profile.name.as_deref(), Some("Design Lab"));
            } else {
                assert_eq!(profile.avatar.as_deref(), Some(avatar.as_str()));
            }
            let mut host = MemoryHostBridge::new(HostKind::Web, "web-test");
            if refuse_push {
                assert!(session.doc_sync().needs_reconcile_push(&space));
                let mut peer = network.lock().unwrap();
                assert!(peer.sent.is_empty());
                peer.refuse_push = false;
                peer.events.push(PeerSyncEvent::Loaded {
                    address: session.doc_address(&space).unwrap(),
                    diff: DocDiff {
                        state_vector_v1: baseline,
                        update_v1: vec![0, 0],
                    },
                    timestamp_ms: 2,
                });
                drop(peer);
                session.on_tick(&mut host, ORIGIN, 3).unwrap();
            }
            {
                let mut peer = network.lock().unwrap();
                assert_eq!(peer.sent.len(), 1);
                let receipt = peer.sent.pop().unwrap();
                assert_eq!(pending[&space], receipt.seq.0);
                peer.events.push(PeerSyncEvent::Committed {
                    receipt,
                    timestamp_ms: 4,
                });
            }
            session.on_tick(&mut host, ORIGIN, 5).unwrap();
            save_frames(&mut session, &mut frames, &mut pending);
            assert!(pending.is_empty());
        }
    }

    #[test]
    fn web_sign_out_checks_the_last_edit_after_the_peer_acknowledges_both_frames() {
        const START: i64 = 1_799_876_543_210;
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "user".into(),
        };
        let mut db = WorkspaceDb::new(SPACE, &scope.user_id, 1);
        db.initialize_meta().unwrap();
        let mut frames =
            StoredDocs::from([(SPACE.into(), vec![db.root().encode_update_v1().unwrap()])]);
        let seed = web_cloud_workspace(&scope, SPACE, frames.clone(), [], [], START - 2).unwrap();
        let (doc, initial) = seed
            .session
            .lock()
            .unwrap()
            .create_document("Test", EditorDocMode::Page, Some("existing"), START - 1)
            .unwrap();
        for frame in initial {
            frames.entry(frame.doc_id).or_default().push(frame.update);
        }
        let workspace = web_cloud_workspace(&scope, SPACE, frames.clone(), [], [], START).unwrap();
        let mut session = workspace.session.lock().unwrap();
        let network = Arc::new(Mutex::new(Network {
            ready: true,
            ..Network::default()
        }));
        session
            .bind_document_peer(Box::new(TestPeer {
                network: network.clone(),
            }))
            .unwrap();
        let mut host = MemoryHostBridge::new(HostKind::Web, "web-test");
        let id = doc.id.as_str();
        let mut pending = BTreeMap::new();
        let initial_root_frames = frames[SPACE].len();
        edit(&mut session, id, 0, "a", START);
        edit(&mut session, id, 1, "b", START + 100);
        save_frames(&mut session, &mut frames, &mut pending);
        for (elapsed, expected) in [(300, &[(id, 1), (SPACE, 1)][..]), (400, &[(id, 2)][..])] {
            {
                let mut peer = network.lock().unwrap();
                let sent = std::mem::take(&mut peer.sent);
                assert_eq!(sent.len(), expected.len());
                for &(key, seq) in expected {
                    let address = session.doc_address(key).unwrap();
                    assert!(sent.iter().any(|r| r.address == address && r.seq.0 == seq));
                }
                peer.events
                    .extend(sent.into_iter().map(|receipt| PeerSyncEvent::Committed {
                        receipt,
                        timestamp_ms: START + elapsed,
                    }));
            }
            session.on_tick(&mut host, ORIGIN, START + elapsed).unwrap();
            save_frames(&mut session, &mut frames, &mut pending);
            if elapsed == 300 {
                assert_eq!(pending, BTreeMap::from([(id.to_owned(), 2)]));
                assert_eq!(session.pending_push_doc_ids(), [id]);
            }
        }
        assert!(pending.is_empty());
        assert!(session.pending_push_doc_ids().is_empty());
        assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);
        assert_eq!(frames[SPACE].len(), initial_root_frames + 1);
        crate::doc_store::flush_pending_updates(
            &workspace.editor_updates,
            &mut session,
            START + 500,
        )
        .unwrap();
        save_frames(&mut session, &mut frames, &mut pending);
        assert_eq!(session.pending_push_doc_ids(), [SPACE]);
        assert!(matches!(
            AuthCoordinator::sign_out_guard(session.pending_push_doc_ids().len()),
            SignOutGuard::UnsyncedChanges {
                pending_count: 1,
                ..
            }
        ));
        assert_eq!(frames[SPACE].len(), initial_root_frames + 2);
        assert_eq!(pending, BTreeMap::from([(SPACE.to_owned(), 2)]));
        session
            .sign_out_sync(&mut host, ORIGIN, START + 501)
            .unwrap();
        crate::doc_store::merge_pending_updates(
            &workspace.editor_updates,
            &mut session,
            START + 1500,
        )
        .unwrap();
        assert!(session.drain_web_replica_updates().is_empty());
        let cold = web_cloud_workspace(
            &scope,
            SPACE,
            frames,
            pending.keys().cloned(),
            [],
            START + 2000,
        )
        .unwrap();
        let cold = cold.session.lock().unwrap();
        assert_eq!(cold.pending_push_doc_ids(), [SPACE]);
        let dir = cold.directory().lock_directory();
        assert_eq!(
            dir.db()
                .root()
                .get_page(id)
                .unwrap()
                .unwrap()
                .updated_date_ms,
            Some(START + 500)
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
        edit(&mut session, id, 0, "a", 100);
        edit(&mut session, id, 1, "b", 101);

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

        for (now, body, date) in [(3, "ab", 100), (8, "abc", 102)] {
            let cold = web_cloud_workspace(
                &scope,
                SPACE,
                frames.clone(),
                pending.keys().cloned(),
                [],
                now,
            )
            .unwrap();
            let mut session = cold.session.lock().unwrap();
            pending.values_mut().for_each(|seq| *seq = 1);
            let snapshot = session.doc_snapshot(id).unwrap();
            assert!(snapshot.root.unwrap().walk().any(|block| matches!(
                &block.content, blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. }
                    if text.plain == body
            )));
            assert_eq!(session.pending_push_doc_ids(), [id, SPACE]);
            let row = session
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(id)
                .unwrap()
                .unwrap();
            assert_eq!(row.updated_date_ms, Some(date));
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
            session.on_tick(&mut host, ORIGIN, now + 1).unwrap();
            session.on_tick(&mut host, ORIGIN, now + 2).unwrap();
            assert_eq!(session.pending_push_doc_ids().len(), 2);
            assert!(web_acknowledged_docs(&session, &pending).is_empty());
            {
                let mut peer = network.lock().unwrap();
                let sent = std::mem::take(&mut peer.sent);
                assert_eq!(sent.len(), 2);
                for key in [id, SPACE] {
                    let address = session.doc_address(key).unwrap();
                    assert!(sent.iter().any(|receipt| receipt.address == address));
                }
                peer.events
                    .extend(sent.into_iter().map(|receipt| PeerSyncEvent::Committed {
                        receipt,
                        timestamp_ms: 11,
                    }));
            }
            session.on_tick(&mut host, ORIGIN, now + 3).unwrap();
            save_frames(&mut session, &mut frames, &mut pending);
            assert!(session.pending_push_doc_ids().is_empty());
            assert!(pending.is_empty());
            let clean = web_cloud_workspace(
                &scope,
                SPACE,
                frames.clone(),
                pending.keys().cloned(),
                [],
                now + 4,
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

            if body == "ab" {
                edit(&mut session, id, 2, "c", 102);
                save_frames(&mut session, &mut frames, &mut pending);
            }
        }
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

    #[test]
    fn web_cloud_bucket_metadata_and_sign_out_copy_preserve_userdata_and_legacy_fallback() {
        use affine_store::workspace_db::{
            DocIntegrationRefRow, DocPropertiesRow, FavoriteKind, FavoritePosition, FavoriteRef,
            LOCAL_USER_ID, PageIdSource, SettingsRow, UserdataTableName, WorkspaceDbTableName,
        };

        const USER_ID: &str = "account-user-42";
        const DOC_ID: &str = "doc-fav";

        let mut db = WorkspaceDb::new(SPACE, USER_ID, 11);
        db.initialize_meta().unwrap();
        db.create_page(PageIdSource::Explicit(DOC_ID), "Favorite Doc", 100)
            .unwrap();
        db.place_favorite(
            &FavoriteRef::new(FavoriteKind::Doc, DOC_ID),
            FavoritePosition::First,
        )
        .unwrap();
        db.upsert_userdata_row(
            UserdataTableName::Settings,
            &SettingsRow {
                key: "editor:template-docs".into(),
                value: serde_json::json!({ "enablePageTemplate": true, "pageTemplateId": DOC_ID }),
            },
        )
        .unwrap();
        db.upsert_userdata_row(
            UserdataTableName::DocIntegrationRef,
            &DocIntegrationRefRow {
                id: "ref-1".into(),
                integration_type: "readwise".into(),
                integration_id: "int-7".into(),
                ref_meta: serde_json::json!({ "highlightId": 9 }),
            },
        )
        .unwrap();
        let mut session =
            WorkspaceSession::from_workspace_db(db, 11, HostKind::Web, ORIGIN, ORIGIN, 100)
                .unwrap();
        let mut page = PageDocSession::new(DOC_ID, 11).unwrap();
        page.add_block(
            "root",
            blocksuite_playground_doc::schema::BlockSpec::Page {
                title: "Favorite Doc".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        session.register_loaded_doc(DOC_ID, page);

        let bucket = web_cloud_bucket(&session).unwrap();
        assert_eq!(bucket.directory.db().user_id(), USER_ID);
        assert_ne!(bucket.directory.db().user_id(), LOCAL_USER_ID);
        assert!(bucket.docs[DOC_ID].meta.is_favorite);
        for &table in USERDATA_TABLE_NAMES {
            assert!(
                bucket.directory.db().userdata_table(table).is_some(),
                "bucket missing userdata table {table:?}"
            );
        }
        assert_eq!(
            bucket
                .directory
                .db()
                .userdata_table(UserdataTableName::Settings)
                .unwrap()
                .get_row::<SettingsRow>("editor:template-docs")
                .unwrap()
                .unwrap()
                .value,
            serde_json::json!({ "enablePageTemplate": true, "pageTemplateId": DOC_ID })
        );
        assert_eq!(
            bucket
                .directory
                .db()
                .userdata_table(UserdataTableName::DocIntegrationRef)
                .unwrap()
                .get_row::<DocIntegrationRefRow>("ref-1")
                .unwrap()
                .unwrap()
                .integration_id,
            "int-7"
        );

        let metadata = web_cloud_metadata(&session).unwrap();
        assert_eq!(metadata.directory.db().user_id(), USER_ID);
        assert!(metadata.docs[DOC_ID].is_favorite);
        for &table in USERDATA_TABLE_NAMES {
            assert!(
                metadata.directory.db().userdata_table(table).is_some(),
                "metadata missing userdata table {table:?}"
            );
        }

        let copy = web_sign_out_copy(&session, Vec::new()).unwrap();
        assert!(copy.bucket.docs[DOC_ID].meta.is_favorite);
        for &table in USERDATA_TABLE_NAMES {
            let local_doc_id = table.local_doc_id(LOCAL_USER_ID);
            assert!(
                copy.docs.iter().any(|(id, _)| id == &local_doc_id),
                "sign-out copy missing {local_doc_id}"
            );
            assert!(
                copy.bucket.directory.db().userdata_table(table).is_some(),
                "sign-out bucket missing {table:?}"
            );
        }
        assert_eq!(
            copy.bucket
                .directory
                .db()
                .userdata_table(UserdataTableName::Settings)
                .unwrap()
                .get_row::<SettingsRow>("editor:template-docs")
                .unwrap()
                .unwrap()
                .value,
            serde_json::json!({ "enablePageTemplate": true, "pageTemplateId": DOC_ID })
        );
        assert_eq!(
            copy.bucket
                .directory
                .db()
                .userdata_table(UserdataTableName::DocIntegrationRef)
                .unwrap()
                .get_row::<DocIntegrationRefRow>("ref-1")
                .unwrap()
                .unwrap()
                .integration_id,
            "int-7"
        );

        // When no userdata favorite table exists, legacy DocProperties.favorite still projects.
        let mut legacy_db = WorkspaceDb::new(SPACE, USER_ID, 12);
        legacy_db.initialize_meta().unwrap();
        legacy_db
            .create_page(PageIdSource::Explicit(DOC_ID), "Legacy Fav", 101)
            .unwrap();
        legacy_db
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &DocPropertiesRow {
                    id: DOC_ID.into(),
                    primary_mode: None,
                    edgeless_color_theme: None,
                    journal: None,
                    page_width: None,
                    is_template: None,
                    integration_type: None,
                    created_by: None,
                    updated_by: None,
                    custom_fields: BTreeMap::from([(
                        "favorite".into(),
                        serde_json::Value::Bool(true),
                    )]),
                },
            )
            .unwrap();
        let legacy_session =
            WorkspaceSession::from_workspace_db(legacy_db, 12, HostKind::Web, ORIGIN, ORIGIN, 101)
                .unwrap();
        assert!(web_cloud_metadata(&legacy_session).unwrap().docs[DOC_ID].is_favorite);
        assert!(
            web_cloud_bucket(&legacy_session).unwrap().docs[DOC_ID]
                .meta
                .is_favorite
        );
    }
}

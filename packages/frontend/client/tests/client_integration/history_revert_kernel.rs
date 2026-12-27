#[path = "../support/document_peer.rs"]
mod document_peer;

use std::{collections::BTreeMap, fs, path::PathBuf};

use affine_client::{
    ArchivedHistoryRevert, HistoryBlockChange, HistoryLineChange, HistoryPreviewSession,
    HistoryRevertError, HostKind, MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession,
    history::HistoryRevertSession,
    prepare_revert,
    remote::{
        DocHistoryEntry, DocHistoryPage, DocHistoryPort, DocHistorySnapshot, DocumentPeer,
        PeerInput, PeerTransportAction, PushUpdate, RemoteError, RemoteFuture, RemoteResult,
    },
};
use affine_store::{
    AccountScope, CanonicalOrigin, DocAddress, PeerSyncEvent, PeerSyncState,
    sqlite::{DocUpdate, SqliteDocStorage},
    workspace_db::{PageIdSource, WorkspaceRootDoc},
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType, SurfaceElementSpec},
    session::PageDocSession,
};
use document_peer::MemoryDocumentPeer;
use serde_json::json;
use y_octo::SessionValue;

const DOC: &str = "history-page";
const WORKSPACE: &str = "history-workspace";
const GENERATION: u64 = 7;
const ORIGIN: &str = "https://example.com";

struct TestDb(PathBuf);

impl TestDb {
    fn new(test: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("affine-history-{test}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    async fn open(&self) -> SqliteDocStorage {
        let store = SqliteDocStorage::new(self.0.join("workspace.db").to_str().unwrap());
        store.connect().await.unwrap();
        store
    }

    async fn checkpoint_of(store: &SqliteDocStorage, name: &str) -> (Vec<u8>, Vec<DocUpdate>) {
        store.checkpoint().await.unwrap();
        let checkpoint = Self::new(name);
        let copy = checkpoint.0.join("workspace.db");
        fs::copy(store.path(), &copy).unwrap();
        let bytes = fs::read(copy).unwrap();
        let updates = store.get_doc_updates(DOC).await.unwrap();
        (bytes, updates)
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scope(user_id: &str) -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
        user_id: user_id.into(),
    }
}

fn entry(timestamp_ms: i64) -> DocHistoryEntry {
    DocHistoryEntry {
        timestamp_ms,
        opaque_version_token: "archive-token".into(),
        editor_name: None,
        editor_avatar_url: None,
    }
}

fn snapshot(page: &PageDocSession, timestamp_ms: i64) -> DocHistorySnapshot {
    DocHistorySnapshot {
        timestamp_ms,
        update_v1: page.encode_update_v1().unwrap(),
    }
}

fn paragraph(page: &mut PageDocSession, id: &str, text: &str) {
    page.add_block(
        id,
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        },
        Some("root"),
        None,
        1,
    )
    .unwrap();
}

fn seeded_page() -> PageDocSession {
    let mut page = PageDocSession::new(DOC, 17).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Document".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    paragraph(&mut page, "a", "first\nshared\nlast");
    paragraph(&mut page, "b", "restore this");
    page
}

fn load(update: &[u8], client: u64) -> PageDocSession {
    let mut page = PageDocSession::new(DOC, client).unwrap();
    page.apply_remote_update_v1(update).unwrap();
    page
}

fn workspace(page: PageDocSession, space_id: &str) -> (WorkspaceSession, MemoryDocumentPeer) {
    let mut workspace = WorkspaceSession::new(
        space_id,
        "account",
        17,
        HostKind::Native,
        "example",
        ORIGIN,
        1,
    )
    .unwrap();
    let peer = MemoryDocumentPeer::default();
    workspace
        .bind_document_peer(Box::new(peer.clone()))
        .unwrap();
    workspace.register_loaded_doc(DOC, page);
    (workspace, peer)
}

async fn stored_workspace(
    store: &SqliteWorkspaceStore,
    page: PageDocSession,
) -> (WorkspaceSession, MemoryDocumentPeer) {
    let mut workspace = store
        .load_workspace_session("account", 17, HostKind::Native, "example", ORIGIN, 1)
        .await
        .unwrap();
    let peer = MemoryDocumentPeer::default();
    workspace
        .bind_document_peer(Box::new(peer.clone()))
        .unwrap();
    workspace.register_loaded_doc(DOC, page);
    (workspace, peer)
}

fn register_root_title(workspace: &WorkspaceSession, title: &str) {
    workspace
        .directory()
        .lock_directory()
        .db_mut()
        .create_page(PageIdSource::Explicit(DOC), title, 1)
        .unwrap();
}

fn root_title(workspace: &WorkspaceSession) -> String {
    directory_title(workspace).unwrap()
}

fn directory_title(workspace: &WorkspaceSession) -> Option<String> {
    workspace
        .directory()
        .lock_directory()
        .db()
        .root()
        .get_page(DOC)
        .unwrap()
        .map(|entry| entry.title)
}

struct RejectPush;

impl DocumentPeer for RejectPush {
    fn state(&self) -> PeerSyncState {
        PeerSyncState::Ready
    }
    fn pending_pushes(&self) -> usize {
        0
    }
    fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
        Err(RemoteError::ReadOnly)
    }
    fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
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
        Vec::new()
    }
    fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

type ArchiveCall = (AccountScope, String, String, DocHistoryEntry);

#[derive(Default)]
struct ArchivePort {
    archived: Vec<ArchiveCall>,
    error: Option<RemoteError>,
}

impl DocHistoryPort for ArchivePort {
    fn list_doc_histories<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        _doc_id: &'a str,
        _before: Option<&'a str>,
        _take: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        _doc_id: &'a str,
        _entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    fn archive_before_recover<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            self.archived.push((
                scope.clone(),
                workspace_id.into(),
                doc_id.into(),
                entry.clone(),
            ));
            Ok(())
        })
    }
}

async fn archive(live: &PageDocSession, target: DocHistorySnapshot) -> ArchivedHistoryRevert {
    let account = scope("account");
    let entry = entry(target.timestamp_ms);
    let prepared = prepare_revert(
        &HistoryRevertSession::default(),
        live,
        &account,
        GENERATION,
        WORKSPACE,
        &entry,
        target,
    )
    .unwrap()
    .unwrap();
    assert_eq!(prepared.archive_request().doc_id(), DOC);
    let mut port = ArchivePort::default();
    let archived = prepared.archive_before_recover(&mut port).await.unwrap();
    assert_eq!(
        port.archived,
        [(account, WORKSPACE.into(), DOC.into(), entry)]
    );
    archived
}

#[tokio::test]
async fn recovery_restores_text_and_blocks_on_both_replicas_and_cold_replay() {
    let mut live = seeded_page();
    let target = snapshot(&live, 1);
    let expected = live.export_doc_json().unwrap();
    live.remove_text("a", "prop:text", 0, 5, 2).unwrap();
    live.insert_text("a", "prop:text", 0, "current", 3).unwrap();
    live.insert_text("a", "prop:text", 19, " line", 4).unwrap();
    live.delete_block_subtree("root", "b", 5).unwrap();
    paragraph(&mut live, "c", "only in the live version");

    let before = live.encode_update_v1().unwrap();
    let before_sv = live.encode_state_vector_v1().unwrap();
    let mut replica = load(&before, 29);
    let archived = archive(&live, target).await;
    let db = TestDb::new("reopen");
    let store = SqliteWorkspaceStore::open(&db.0, "workspace", "example", WORKSPACE)
        .await
        .unwrap();
    store.persist_doc_update(DOC, &before, 6).await.unwrap();
    let (mut workspace, peer) = stored_workspace(&store, live).await;
    register_root_title(&workspace, "Document");
    store
        .flush_session_mutations(&mut workspace, None, 6)
        .await
        .unwrap();

    assert!(
        archived
            .apply_and_commit(&mut workspace, &scope("account"), GENERATION, 7)
            .unwrap()
    );
    assert_eq!(workspace.pending_persist_count(), 1);
    let sync = workspace.doc_sync().entry(DOC).unwrap();
    assert_eq!(sync.unacked_pushes(), 1);
    assert!(workspace.has_pending_push(DOC));
    let mut pushes = peer.take_pushes();
    assert_eq!(pushes.len(), 1);
    let push = pushes.pop().unwrap();
    assert_eq!(push.seq.0, 1);
    assert_eq!(Some(push.address), workspace.doc_address(DOC));
    assert_eq!(root_title(&workspace), "Document");
    assert!(!workspace.has_pending_push(WORKSPACE));
    replica.apply_remote_update_v1(&push.update_v1).unwrap();
    let live = workspace.open_document(DOC).unwrap();
    assert_ne!(live.encode_state_vector_v1().unwrap(), before_sv);
    assert_eq!(
        live.encode_state_vector_v1().unwrap(),
        replica.encode_state_vector_v1().unwrap()
    );
    assert_eq!(live.export_doc_json().unwrap(), expected);
    assert_eq!(replica.export_doc_json().unwrap(), expected);

    store
        .flush_session_mutations(&mut workspace, None, 8)
        .await
        .unwrap();
    assert_eq!(workspace.pending_persist_count(), 0);
    let rows = store.storage().get_doc_updates(DOC).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].bin, push.update_v1);
    store.close().await;
    drop(workspace);

    let reopened = SqliteWorkspaceStore::open(&db.0, "workspace", "example", WORKSPACE)
        .await
        .unwrap();
    let replayed = reopened.load_doc_session(DOC, 41).await.unwrap().unwrap();
    assert_eq!(replayed.export_doc_json().unwrap(), expected);
    reopened.close().await;
}

#[tokio::test]
async fn directory_title_at_commit_controls_recovery_on_live_peer_and_cold_replay() {
    for (case, before_title, peer_title, expected_root, change, root_push) in [
        (
            "body-only",
            "Document",
            Some("Peer title"),
            Some("Peer title"),
            true,
            false,
        ),
        (
            "already-renamed",
            "Current title",
            Some("Document"),
            Some("Document"),
            true,
            false,
        ),
        (
            "rename",
            "Current title",
            Some("Current title"),
            Some("Document"),
            true,
            true,
        ),
        (
            "conflict",
            "Current title",
            Some("Peer title"),
            Some("Peer title"),
            false,
            false,
        ),
        ("deleted", "Current title", None, None, false, false),
        ("deleted-body-only", "Document", None, None, false, false),
    ] {
        let mut live = seeded_page();
        let target = snapshot(&live, 1);
        let target_json = live.export_doc_json().unwrap();
        live.insert_text("a", "prop:text", 0, "live ", 2).unwrap();
        live.set_block_title_text("root", before_title, 2).unwrap();
        let before = live.encode_update_v1().unwrap();
        let before_json = live.export_doc_json().unwrap();
        let db = TestDb::new(case);
        let store = SqliteWorkspaceStore::open(&db.0, "workspace", "example", WORKSPACE)
            .await
            .unwrap();
        store.persist_doc_update(DOC, &before, 3).await.unwrap();
        let (mut workspace, peer) = stored_workspace(&store, live).await;
        register_root_title(&workspace, before_title);
        store
            .flush_session_mutations(&mut workspace, None, 3)
            .await
            .unwrap();
        let archived = archive(workspace.open_document(DOC).unwrap(), target).await;

        let root = workspace
            .directory()
            .lock_directory()
            .db()
            .root()
            .encode_update_v1()
            .unwrap();
        let mut peer_root = WorkspaceRootDoc::from_update_v1(WORKSPACE, 29, &root).unwrap();
        let mut peer_page = load(&before, 29);
        let concurrent_root = match peer_title {
            Some(title) => peer_root.rename_page(DOC, title).unwrap(),
            None => peer_root.delete_page(DOC).unwrap(),
        };
        if let Some(update) = concurrent_root {
            peer.set_event(PeerSyncEvent::Updated {
                address: workspace.doc_address(WORKSPACE).unwrap(),
                updates_v1: vec![update],
                timestamp_ms: 4,
            });
            workspace
                .on_ws_binary(
                    &mut MemoryHostBridge::new(HostKind::Native, "test"),
                    "wss://example.com",
                    &[],
                    4,
                )
                .unwrap();
            store
                .flush_session_mutations(&mut workspace, None, 4)
                .await
                .unwrap();
        }
        assert_eq!(directory_title(&workspace).as_deref(), peer_title, "{case}");

        let unacked = |session: &WorkspaceSession, doc_id| {
            session
                .doc_sync()
                .entry(doc_id)
                .map_or(0, |entry| entry.unacked_pushes())
        };
        let before_page_pushes = unacked(&workspace, DOC);
        let before_root_pushes = unacked(&workspace, WORKSPACE);
        let result = archived.apply_and_commit(&mut workspace, &scope("account"), GENERATION, 5);
        if change {
            assert!(result.unwrap(), "{case}");
        } else {
            assert!(
                matches!(result, Err(HistoryRevertError::ConcurrentModification)),
                "{case}"
            );
            assert_eq!(workspace.doc_update_v1(DOC).unwrap(), before, "{case}");
        }
        let total = usize::from(change) + usize::from(root_push);
        assert_eq!(workspace.pending_persist_count(), total, "{case}");
        assert_eq!(
            unacked(&workspace, DOC),
            before_page_pushes + u32::from(change),
            "{case}"
        );
        assert_eq!(
            unacked(&workspace, WORKSPACE),
            before_root_pushes + u32::from(root_push),
            "{case}"
        );
        let pushes = peer.take_pushes();
        assert_eq!(pushes.len(), total, "{case}");
        let page_address = workspace.doc_address(DOC).unwrap();
        let root_address = workspace.doc_address(WORKSPACE).unwrap();
        for push in pushes {
            if push.address == page_address {
                peer_page.apply_remote_update_v1(&push.update_v1).unwrap();
            } else {
                assert_eq!(push.address, root_address, "{case}");
                peer_root.apply_remote_update(&push.update_v1).unwrap();
            }
        }
        let expected_page = if change { &target_json } else { &before_json };
        assert_eq!(
            &workspace
                .open_document(DOC)
                .unwrap()
                .export_doc_json()
                .unwrap(),
            expected_page,
            "{case}"
        );
        assert_eq!(
            &peer_page.export_doc_json().unwrap(),
            expected_page,
            "{case}"
        );
        assert_eq!(
            directory_title(&workspace).as_deref(),
            expected_root,
            "{case}"
        );
        assert_eq!(
            peer_root
                .get_page(DOC)
                .unwrap()
                .map(|entry| entry.title)
                .as_deref(),
            expected_root,
            "{case}"
        );

        store
            .flush_session_mutations(&mut workspace, None, 6)
            .await
            .unwrap();
        assert_eq!(
            store.storage().get_doc_updates(DOC).await.unwrap().len(),
            1 + usize::from(change),
            "{case}"
        );
        store.close().await;
        drop(workspace);
        let cold = SqliteWorkspaceStore::open(&db.0, "workspace", "example", WORKSPACE)
            .await
            .unwrap();
        let cold_workspace = cold
            .load_workspace_session("account", 41, HostKind::Native, "example", ORIGIN, 7)
            .await
            .unwrap();
        let cold_page = cold.load_doc_session(DOC, 41).await.unwrap().unwrap();
        assert_eq!(
            &cold_page.export_doc_json().unwrap(),
            expected_page,
            "{case}"
        );
        assert_eq!(
            directory_title(&cold_workspace).as_deref(),
            expected_root,
            "{case}"
        );
        cold.close().await;
    }
}

#[tokio::test]
async fn remote_insert_and_delete_only_updates_each_invalidate_the_baseline() {
    for delete_only in [false, true] {
        let mut live = seeded_page();
        let target = snapshot(&live, 1);
        live.insert_text("a", "prop:text", 0, "local ", 2).unwrap();
        let prepared = archive(&live, target).await;
        let sv = live.encode_state_vector_v1().unwrap();
        let own_diff = live.encode_diff_v1(&sv).unwrap();
        let mut peer = load(&live.encode_update_v1().unwrap(), 29);
        if delete_only {
            peer.remove_text("b", "prop:text", 0, 3, 3).unwrap();
        } else {
            peer.insert_text("b", "prop:text", 0, "remote ", 3).unwrap();
        }
        let update = peer.encode_diff_v1(&sv).unwrap();
        let (mut workspace, wire) = workspace(live, WORKSPACE);
        wire.set_event(PeerSyncEvent::Updated {
            address: workspace.doc_address(DOC).unwrap(),
            updates_v1: vec![update],
            timestamp_ms: 3,
        });
        workspace
            .on_ws_binary(
                &mut MemoryHostBridge::new(HostKind::Native, "test"),
                "wss://example.com",
                &[],
                3,
            )
            .unwrap();
        let live = workspace.open_document(DOC).unwrap();
        let active_sv = live.encode_state_vector_v1().unwrap();
        assert_eq!(active_sv == sv, delete_only);
        if delete_only {
            assert_ne!(live.encode_diff_v1(&active_sv).unwrap(), own_diff);
        }
        let before_compute = live.encode_update_v1().unwrap();
        let before_persist = workspace.pending_persist_count();
        assert!(matches!(
            prepared.apply_and_commit(&mut workspace, &scope("account"), GENERATION, 4),
            Err(HistoryRevertError::ConcurrentModification)
        ));
        assert_eq!(workspace.doc_update_v1(DOC).unwrap(), before_compute);
        assert_eq!(workspace.pending_persist_count(), before_persist);
        assert!(!workspace.has_pending_push(DOC));
        assert!(wire.take_pushes().is_empty());
    }
}

#[tokio::test]
async fn a_pending_remote_tail_rejects_recovery_before_and_after_archive() {
    let mut live = seeded_page();
    let target = snapshot(&live, 1);
    live.insert_text("b", "prop:text", 0, "live ", 2).unwrap();
    let before = live.encode_update_v1().unwrap();
    let archived = archive(&live, target.clone()).await;
    let mut peer = load(&before, 29);
    peer.insert_text("a", "prop:text", 0, "first ", 2).unwrap();
    let peer_prefix = peer.encode_state_vector_v1().unwrap();
    peer.insert_text("a", "prop:text", 0, "second ", 3).unwrap();
    let tail = peer.encode_diff_v1(&peer_prefix).unwrap();
    let live_sv = live.encode_state_vector_v1().unwrap();
    live.apply_remote_update_v1(&tail).unwrap();
    assert_eq!(live.encode_state_vector_v1().unwrap(), live_sv);

    assert!(matches!(
        prepare_revert(
            &HistoryRevertSession::default(),
            &live,
            &scope("account"),
            GENERATION,
            WORKSPACE,
            &entry(1),
            target
        ),
        Err(HistoryRevertError::LiveDocument(_))
    ));
    let (mut workspace, peer) = workspace(live, WORKSPACE);
    assert!(matches!(
        archived.apply_and_commit(&mut workspace, &scope("account"), GENERATION, 4),
        Err(HistoryRevertError::ConcurrentModification)
    ));
    assert!(peer.take_pushes().is_empty());
}

#[tokio::test]
async fn account_generation_workspace_and_sign_out_changes_reject_recovery() {
    let mut live = seeded_page();
    let target = snapshot(&live, 1);
    live.insert_text("a", "prop:text", 0, "live ", 2).unwrap();
    let before = live.encode_update_v1().unwrap();
    for (user, generation, space_id) in [
        ("other", GENERATION, WORKSPACE),
        ("account", GENERATION + 1, WORKSPACE),
        ("account", GENERATION, "other"),
    ] {
        let prepared = archive(&live, target.clone()).await;
        let (mut workspace, wire) = workspace(load(&before, 23), space_id);
        let result = prepared.apply_and_commit(&mut workspace, &scope(user), generation, 2);
        if space_id == WORKSPACE {
            assert!(matches!(result, Err(HistoryRevertError::AuthChanged)));
        } else {
            assert!(matches!(
                result,
                Err(HistoryRevertError::ConcurrentModification)
            ));
        }
        assert_eq!(workspace.doc_update_v1(DOC).unwrap(), before);
        assert_eq!(workspace.pending_persist_count(), 0);
        assert!(wire.take_pushes().is_empty());
    }
    let prepared = archive(&live, target.clone()).await;
    let (mut workspace, peer) = workspace(load(&before, 23), WORKSPACE);
    workspace
        .sign_out_sync(
            &mut MemoryHostBridge::new(HostKind::Native, "test"),
            "wss://example.com",
            2,
        )
        .unwrap();
    assert!(matches!(
        prepared.apply_and_commit(&mut workspace, &scope("account"), GENERATION, 3),
        Err(HistoryRevertError::AuthChanged)
    ));
    assert_eq!(workspace.doc_update_v1(DOC).unwrap(), before);
    assert_eq!(workspace.pending_persist_count(), 0);
    assert!(peer.take_pushes().is_empty());
}

#[tokio::test]
async fn rejected_local_queue_leaves_live_and_persistence_unchanged() {
    let mut live = seeded_page();
    let target = snapshot(&live, 1);
    live.insert_text("a", "prop:text", 0, "new ", 2).unwrap();
    let before = live.encode_update_v1().unwrap();
    let revision = live.revision();
    let archived = archive(&live, target).await;
    let mut workspace = WorkspaceSession::new(
        WORKSPACE,
        "account",
        17,
        HostKind::Native,
        "example",
        ORIGIN,
        1,
    )
    .unwrap();
    workspace.bind_document_peer(Box::new(RejectPush)).unwrap();
    workspace.register_loaded_doc(DOC, live);
    register_root_title(&workspace, "Document");
    assert_eq!(workspace.drain_persist_updates().len(), 1);

    assert!(matches!(
        archived.apply_and_commit(&mut workspace, &scope("account"), GENERATION, 3),
        Err(HistoryRevertError::LocalCommit(
            affine_client::ClientError::Remote(RemoteError::ReadOnly)
        ))
    ));
    assert_eq!(workspace.doc_update_v1(DOC).unwrap(), before);
    assert_eq!(workspace.doc_revision(DOC), Some(revision));
    assert_eq!(workspace.pending_persist_count(), 0);
    assert!(!workspace.has_pending_push(DOC));
}

#[tokio::test]
async fn archive_failure_blocks_recovery() {
    let mut live = seeded_page();
    let target = snapshot(&live, 1);
    live.insert_text("a", "prop:text", 0, "live ", 2).unwrap();
    let before = live.encode_update_v1().unwrap();
    let recovery = HistoryRevertSession::default();
    let prepared = prepare_revert(
        &recovery,
        &live,
        &scope("account"),
        GENERATION,
        WORKSPACE,
        &entry(1),
        target.clone(),
    )
    .unwrap()
    .unwrap();
    let mut port = ArchivePort {
        error: Some(RemoteError::TransientNetwork),
        ..ArchivePort::default()
    };
    assert!(matches!(
        prepared.archive_before_recover(&mut port).await,
        Err(RemoteError::TransientNetwork)
    ));
    assert!(port.archived.is_empty());
    assert!(
        prepare_revert(
            &recovery,
            &live,
            &scope("account"),
            GENERATION,
            WORKSPACE,
            &entry(1),
            target,
        )
        .unwrap()
        .is_some()
    );
    assert_eq!(live.encode_update_v1().unwrap(), before);
}

#[tokio::test]
async fn preview_replaces_five_snapshots_and_compares_blocks_and_text_without_writes() {
    let mut live = seeded_page();
    let target = snapshot(&live, 1);
    let mut snapshots = vec![target];
    for timestamp in 2..=5 {
        live.insert_text("a", "prop:text", 0, "x", timestamp as u64)
            .unwrap();
        snapshots.push(snapshot(&live, timestamp));
    }
    live.remove_text("a", "prop:text", 0, 9, 6).unwrap();
    live.insert_text("a", "prop:text", 0, "updated", 7).unwrap();
    live.insert_text("a", "prop:text", 19, " line", 8).unwrap();
    live.delete_block_subtree("root", "b", 9).unwrap();
    paragraph(&mut live, "c", "live only");
    let before = live.encode_update_v1().unwrap();
    let before_revision = live.revision();
    let db = TestDb::new("preview");
    let store = db.open().await;
    store.push_update(DOC, &before, 6).await.unwrap();
    let baseline = TestDb::checkpoint_of(&store, "preview-before").await;
    let mut preview = HistoryPreviewSession::default();
    for (index, snapshot) in snapshots.iter().enumerate() {
        let open = preview.open(DOC, snapshot).unwrap();
        assert_eq!(
            match &open.block("a").unwrap().content {
                blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. } => {
                    text.plain.as_str()
                }
                other => panic!("expected paragraph: {other:?}"),
            },
            format!("{}first\nshared\nlast", "x".repeat(index))
        );
        assert_eq!(preview.current().unwrap().block_count(), 3);
    }
    let diff = preview.diff(&live).unwrap().unwrap();
    assert_eq!(diff.before_title, "Document");
    assert_eq!(diff.after_title, "Document");
    assert!(matches!(
        &diff.blocks[0],
        HistoryBlockChange::Modified { before, after, lines }
            if before.id == "a" && after.id == "a" && *lines == [
                HistoryLineChange::Removed("updated\n".into()),
                HistoryLineChange::Added("xxxxfirst\n".into()),
                HistoryLineChange::Unchanged("shared\n".into()),
                HistoryLineChange::Removed("last line".into()),
                HistoryLineChange::Added("last".into()),
            ]
    ));
    assert!(matches!(&diff.blocks[1], HistoryBlockChange::Added(block) if block.id == "b"));
    assert!(matches!(&diff.blocks[2], HistoryBlockChange::Removed(block) if block.id == "c"));
    assert!(
        matches!(&diff.blocks[3], HistoryBlockChange::Modified { after, .. } if after.children == ["a", "b"])
    );
    assert_eq!(diff.blocks.len(), 4);
    preview.close();
    assert!(preview.current().is_none());
    assert!(preview.diff(&live).unwrap().is_none());
    assert_eq!(live.revision(), before_revision);
    assert_eq!(live.encode_update_v1().unwrap(), before);
    let after = TestDb::checkpoint_of(&store, "preview-after").await;
    assert!(after.0 == baseline.0, "the original SQLite file changed");
    assert_eq!(after.1, baseline.1);

    // A real update to the original database must change both observations.
    let written = live
        .insert_text("a", "prop:text", 0, "write ", 10)
        .unwrap()
        .unwrap();
    store.push_update(DOC, &written.update, 10).await.unwrap();
    let changed = TestDb::checkpoint_of(&store, "preview-negative-control").await;
    assert!(
        changed.0 != baseline.0,
        "the comparison missed a source write"
    );
    assert_ne!(changed.1, baseline.1);
    store.close().await;
}

#[test]
fn preview_reports_cell_geometry_image_and_formatting_changes() {
    let mut live = seeded_page();
    live.add_block(
        "table",
        BlockSpec::Table {
            rows: vec![vec!["June".into()]],
        },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    live.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
        .unwrap();
    live.add_surface_element(
        "surface",
        "shape",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: "[10,10,120,80]".into(),
            seed: 42,
            filled: true,
            text: None,
        },
        2,
    )
    .unwrap();
    live.add_block(
        "image",
        BlockSpec::Image {
            source_id: "old-image".into(),
            caption: String::new(),
            width: 120.,
            height: 80.,
            xywh: None,
        },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    let target = snapshot(&live, 1);
    live.splice_table_cell_text("table", "row-0", "col-0", 0, 4, "July", 3)
        .unwrap();
    live.set_surface_element_field(
        "surface",
        "shape",
        "xywh",
        SessionValue::Any("[20,30,120,80]".into()),
        3,
    )
    .unwrap();
    live.set_block_prop(
        "image",
        "prop:sourceId",
        SessionValue::Any("new-image".into()),
        3,
    )
    .unwrap();
    live.format_text(
        "a",
        "prop:text",
        0,
        5,
        BTreeMap::from([("bold".into(), true.into())]),
        3,
    )
    .unwrap();

    let mut preview = HistoryPreviewSession::default();
    preview.open(DOC, &target).unwrap();
    let diff = preview.diff(&live).unwrap().unwrap();
    assert_eq!(diff.blocks.len(), 4);
    for change in diff.blocks {
        let HistoryBlockChange::Modified {
            before,
            after,
            lines,
        } = change
        else {
            panic!("all blocks have modifications");
        };
        assert_ne!(before, after);
        assert!(lines.is_empty());
        match before.id.as_str() {
            "table" => {
                let key = "prop:cells.row-0:col-0.text";
                assert_eq!(before.properties[key][0]["insert"], "July");
                assert_eq!(after.properties[key][0]["insert"], "June");
            }
            "surface" => {
                let key = "prop:elements";
                assert_eq!(
                    before.properties[key]["value"]["shape"]["xywh"],
                    "[20,30,120,80]"
                );
                assert_eq!(
                    after.properties[key]["value"]["shape"]["xywh"],
                    "[10,10,120,80]"
                );
            }
            "image" => {
                assert_eq!(before.properties["prop:sourceId"], "new-image");
                assert_eq!(after.properties["prop:sourceId"], "old-image");
            }
            "a" => {
                assert_eq!(before.text, after.text);
                assert_eq!(
                    before.properties["prop:text"][0]["attributes"],
                    json!({"bold": true})
                );
                assert!(after.properties["prop:text"][0].get("attributes").is_none());
            }
            id => panic!("unexpected block {id}"),
        }
    }
}

#[test]
fn malformed_and_incomplete_snapshots_clear_preview_and_fail_before_archive() {
    let mut live = seeded_page();
    let valid = snapshot(&live, 1);
    let mut trailing = valid.update_v1.clone();
    trailing.push(0);
    let sv = live.encode_state_vector_v1().unwrap();
    live.insert_text("b", "prop:text", 1, " later ", 2).unwrap();
    let tail = live.encode_diff_v1(&sv).unwrap();
    let before = live.encode_update_v1().unwrap();

    let mut preview = HistoryPreviewSession::default();
    for update_v1 in [vec![0xff], vec![], trailing, tail] {
        preview.open(DOC, &valid).unwrap();
        let invalid = DocHistorySnapshot {
            timestamp_ms: 1,
            update_v1,
        };
        assert!(preview.open(DOC, &invalid).is_err());
        assert!(preview.current().is_none());
        assert!(matches!(
            prepare_revert(
                &HistoryRevertSession::default(),
                &live,
                &scope("account"),
                GENERATION,
                WORKSPACE,
                &entry(1),
                invalid
            ),
            Err(HistoryRevertError::InvalidSnapshot(_))
        ));
    }
    assert_eq!(live.encode_update_v1().unwrap(), before);
}

#[test]
fn history_revert_reports_a_compensation_error_for_a_newer_snapshot() {
    let live = seeded_page();
    let before = live.encode_update_v1().unwrap();
    let mut newer = PageDocSession::new(DOC, 67).unwrap();
    newer.apply_remote_update_v1(&before).unwrap();
    newer.insert_text("b", "prop:text", 1, "newer ", 2).unwrap();

    assert!(matches!(
        prepare_revert(
            &HistoryRevertSession::default(),
            &live,
            &scope("account"),
            GENERATION,
            WORKSPACE,
            &entry(2),
            snapshot(&newer, 2),
        ),
        Err(HistoryRevertError::Compensation(_))
    ));
    assert_eq!(live.encode_update_v1().unwrap(), before);
}

#[tokio::test]
async fn empty_v1_and_current_version_skip_archive_but_a_blank_page_can_recover() {
    let mut live = PageDocSession::new(DOC, 17).unwrap();
    live.add_block(
        "root",
        BlockSpec::Page {
            title: String::new(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    let blank = snapshot(&live, 1);
    paragraph(&mut live, "a", "Remove this");
    let current = snapshot(&live, 2);
    let mut same_state = current.clone();
    // Use a two-byte varuint for the same number of client entries.
    assert_eq!(same_state.update_v1[0], 1);
    same_state.update_v1.splice(0..1, [0x81, 0]);
    let (mut workspace, peer) = workspace(live, WORKSPACE);
    register_root_title(&workspace, "Directory title");
    assert_eq!(workspace.drain_persist_updates().len(), 1);
    let recovery = HistoryRevertSession::default();
    let mut port = ArchivePort::default();
    let empty = DocHistorySnapshot {
        timestamp_ms: 1,
        update_v1: vec![0, 0],
    };
    let mut preview = HistoryPreviewSession::default();
    assert_eq!(preview.open(DOC, &empty).unwrap().block_count(), 0);
    for (target, is_empty) in [(empty, true), (current, false), (same_state, false)] {
        let result = prepare_revert(
            &recovery,
            workspace.open_document(DOC).unwrap(),
            &scope("account"),
            GENERATION,
            WORKSPACE,
            &entry(target.timestamp_ms),
            target,
        );
        if is_empty {
            assert!(matches!(result, Err(HistoryRevertError::MissingPageRoot)));
        } else {
            assert!(result.unwrap().is_none());
        }
        assert!(port.archived.is_empty());
        assert!(peer.take_pushes().is_empty());
        assert!(!workspace.has_pending_push(DOC));
        assert!(!workspace.has_pending_push(WORKSPACE));
        assert_eq!(workspace.pending_persist_count(), 0);
        assert_eq!(root_title(&workspace), "Directory title");
    }

    let prepared = prepare_revert(
        &recovery,
        workspace.open_document(DOC).unwrap(),
        &scope("account"),
        GENERATION,
        WORKSPACE,
        &entry(1),
        blank,
    )
    .unwrap()
    .unwrap();
    let archived = prepared.archive_before_recover(&mut port).await.unwrap();
    assert!(
        archived
            .apply_and_commit(&mut workspace, &scope("account"), GENERATION, 3)
            .unwrap()
    );
    assert_eq!(port.archived.len(), 1);
    assert_eq!(peer.take_pushes().len(), 1);
    let page = workspace.doc_snapshot(DOC).unwrap();
    assert_eq!(page.block_count(), 1);
    assert!(page.root.is_some());
    assert!(page.title().is_empty());
    assert_eq!(root_title(&workspace), "Directory title");
}

#[tokio::test]
async fn late_prior_generation_requests_leave_prepared_and_archived_recovery_in_flight() {
    let mut live = seeded_page();
    let target = snapshot(&live, 1);
    let expected = live.export_doc_json().unwrap();
    live.insert_text("a", "prop:text", 0, "live ", 2).unwrap();
    let (mut workspace, peer) = workspace(live, WORKSPACE);
    register_root_title(&workspace, "Document");
    assert_eq!(workspace.drain_persist_updates().len(), 1);
    let recovery = HistoryRevertSession::default();
    let account = scope("account");
    let mut port = ArchivePort::default();
    let prepared = prepare_revert(
        &recovery,
        workspace.open_document(DOC).unwrap(),
        &account,
        GENERATION,
        WORKSPACE,
        &entry(1),
        target.clone(),
    )
    .unwrap()
    .unwrap();

    let reject_prior_generation = |live: &PageDocSession| {
        for mismatch in [true, false] {
            let version = if mismatch { 2 } else { 1 };
            let result = prepare_revert(
                &recovery,
                live,
                &account,
                GENERATION - 1,
                WORKSPACE,
                &entry(version),
                target.clone(),
            );
            if mismatch {
                assert!(matches!(result, Err(HistoryRevertError::VersionMismatch)));
            } else {
                assert!(matches!(
                    result,
                    Err(HistoryRevertError::RecoveryInProgress)
                ));
            }
        }
    };

    reject_prior_generation(workspace.open_document(DOC).unwrap());
    let archived = prepared.archive_before_recover(&mut port).await.unwrap();
    reject_prior_generation(workspace.open_document(DOC).unwrap());
    assert!(
        archived
            .apply_and_commit(&mut workspace, &account, GENERATION, 3)
            .unwrap()
    );
    assert_eq!(port.archived.len(), 1);
    assert_eq!(peer.take_pushes().len(), 1);
    assert_eq!(workspace.pending_persist_count(), 1);
    assert_eq!(
        workspace
            .open_document(DOC)
            .unwrap()
            .export_doc_json()
            .unwrap(),
        expected
    );
}

#[tokio::test]
async fn nested_recovery_keeps_its_record_until_the_page_changes() {
    let mut live = seeded_page();
    for (id, parent, spec) in [
        ("note", "root", BlockSpec::Note { xywh: None }),
        (
            "nested",
            "note",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Nested text".into(),
            },
        ),
        (
            "attachment",
            "nested",
            BlockSpec::Attachment {
                name: "example.txt".into(),
                size: 24,
                mime_type: "text/plain".into(),
                source_id: "test-attachment".into(),
                caption: "Historical attachment".into(),
                embed: false,
            },
        ),
        (
            "synced",
            "nested",
            BlockSpec::EmbedSyncedDoc {
                page_id: "another-page".into(),
                caption: "Historical reference".into(),
            },
        ),
    ] {
        live.add_block(id, spec, Some(parent), None, 2).unwrap();
    }
    let target = snapshot(&live, 2);
    let expected = live.export_doc_json().unwrap();
    live.delete_block_subtree("root", "note", 3).unwrap();
    let (mut workspace, peer) = workspace(live, WORKSPACE);
    register_root_title(&workspace, "Document");
    assert_eq!(workspace.drain_persist_updates().len(), 1);
    let recovery = HistoryRevertSession::default();
    let mut port = ArchivePort::default();
    let prepare = |live: &PageDocSession| {
        prepare_revert(
            &recovery,
            live,
            &scope("account"),
            GENERATION,
            WORKSPACE,
            &entry(2),
            target.clone(),
        )
    };

    let prepared = prepare(workspace.open_document(DOC).unwrap())
        .unwrap()
        .unwrap();
    assert!(matches!(
        prepare(workspace.open_document(DOC).unwrap()),
        Err(HistoryRevertError::RecoveryInProgress)
    ));
    // Dropping a prepared request releases the same slot as cancelling an archive future.
    drop(prepared);
    let prepared = prepare(workspace.open_document(DOC).unwrap())
        .unwrap()
        .unwrap();
    let archived = prepared.archive_before_recover(&mut port).await.unwrap();
    assert!(matches!(
        prepare(workspace.open_document(DOC).unwrap()),
        Err(HistoryRevertError::RecoveryInProgress)
    ));
    assert!(
        archived
            .apply_and_commit(&mut workspace, &scope("account"), GENERATION, 4)
            .unwrap()
    );
    assert_eq!(
        workspace
            .open_document(DOC)
            .unwrap()
            .export_doc_json()
            .unwrap(),
        expected
    );
    let committed = workspace.doc_update_v1(DOC).unwrap();
    let empty = DocHistorySnapshot {
        timestamp_ms: 2,
        update_v1: vec![0, 0],
    };
    for invalid in [Some((3, target.clone())), Some((2, empty)), None] {
        if let Some((version, snapshot)) = invalid {
            let result = prepare_revert(
                &recovery,
                workspace.open_document(DOC).unwrap(),
                &scope("account"),
                GENERATION - 1,
                WORKSPACE,
                &entry(version),
                snapshot,
            );
            if version == 3 {
                assert!(matches!(result, Err(HistoryRevertError::VersionMismatch)));
            } else {
                assert!(matches!(result, Err(HistoryRevertError::MissingPageRoot)));
            }
        }
        assert!(
            prepare(workspace.open_document(DOC).unwrap())
                .unwrap()
                .is_none()
        );
        assert_eq!(workspace.doc_update_v1(DOC).unwrap(), committed);
    }
    assert_eq!(port.archived.len(), 1);
    assert_eq!(peer.take_pushes().len(), 1);
    assert_eq!(workspace.pending_persist_count(), 1);

    let mut replica = load(&committed, 47);
    let sv = replica.encode_state_vector_v1().unwrap();
    let own_diff = replica.encode_diff_v1(&sv).unwrap();
    replica.remove_text("a", "prop:text", 0, 5, 5).unwrap();
    assert_eq!(replica.encode_state_vector_v1().unwrap(), sv);
    let deletion = replica.encode_diff_v1(&sv).unwrap();
    assert_ne!(deletion, own_diff);
    peer.set_event(PeerSyncEvent::Updated {
        address: workspace.doc_address(DOC).unwrap(),
        updates_v1: vec![deletion],
        timestamp_ms: 5,
    });
    workspace
        .on_ws_binary(
            &mut MemoryHostBridge::new(HostKind::Native, "test"),
            "wss://example.com",
            &[],
            5,
        )
        .unwrap();

    let prepared = prepare(workspace.open_document(DOC).unwrap())
        .unwrap()
        .unwrap();
    let archived = prepared.archive_before_recover(&mut port).await.unwrap();
    assert!(
        archived
            .apply_and_commit(&mut workspace, &scope("account"), GENERATION, 6)
            .unwrap()
    );
    let pushes = peer.take_pushes();
    assert_eq!(pushes.len(), 1);
    assert_eq!(port.archived.len(), 2);
    replica
        .apply_remote_update_v1(&pushes[0].update_v1)
        .unwrap();
    assert_eq!(replica.export_doc_json().unwrap(), expected);
    assert_eq!(
        workspace
            .open_document(DOC)
            .unwrap()
            .export_doc_json()
            .unwrap(),
        expected
    );
}

#[test]
fn code_line_diff_matches_every_line_at_and_around_the_lcs_limit() {
    use HistoryLineChange::{Added, Removed, Unchanged};

    for count in [500, 998, 999, 1_000] {
        let middle: Vec<_> = (0..count - 2).map(|i| format!("shared {i}\n")).collect();
        let old = ["before head\n", &middle.concat(), "before tail\n"].concat();
        let new = ["after head\n", &middle.concat(), "after tail\n"].concat();
        let mut live = seeded_page();
        live.add_block(
            "code",
            BlockSpec::Code {
                text: new.clone(),
                language: None,
                caption: String::new(),
            },
            Some("root"),
            None,
            1,
        )
        .unwrap();
        let target = snapshot(&live, 1);
        live.remove_text("code", "prop:text", 0, new.len() as u64, 2)
            .unwrap();
        live.insert_text("code", "prop:text", 0, &old, 3).unwrap();
        let mut preview = HistoryPreviewSession::default();
        preview.open(DOC, &target).unwrap();
        let diff = preview.diff(&live).unwrap().unwrap();
        let [HistoryBlockChange::Modified { lines, .. }] = diff.blocks.as_slice() else {
            panic!("expected one modified code block");
        };
        let mut expected = Vec::new();
        if count == 1_000 {
            expected.extend(old.split_inclusive('\n').map(|line| Removed(line.into())));
            expected.extend(new.split_inclusive('\n').map(|line| Added(line.into())));
        } else {
            expected.push(Removed("before head\n".into()));
            expected.push(Added("after head\n".into()));
            expected.extend(middle.into_iter().map(Unchanged));
            expected.push(Removed("before tail\n".into()));
            expected.push(Added("after tail\n".into()));
        }
        assert_eq!(lines, &expected, "{count} lines");
    }
}

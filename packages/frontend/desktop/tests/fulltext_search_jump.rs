#![cfg(not(target_family = "wasm"))]

use affine_client::{
    HostKind, MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession,
    remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult},
    search::BLOCK_SEARCH_LIMIT,
};
use affine_store::{AccountScope, CanonicalOrigin, DocAddress, PeerSyncEvent, PeerSyncState};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

const SPACE: &str = "workspace-search";
const USER: &str = "lin@example.com";
const ORIGIN: &str = "https://example.com";
const WS_URL: &str = "wss://example.com/socket";
const BLOCK: &str = "searchable-paragraph";

struct IncomingUpdate(Option<PeerSyncEvent>);

impl DocumentPeer for IncomingUpdate {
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
        Ok(())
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
        self.0.take().into_iter().collect()
    }

    fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
        Ok(())
    }

    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

async fn load(store: &SqliteWorkspaceStore, client_id: u64, now: i64) -> WorkspaceSession {
    store
        .load_workspace_session(USER, client_id, HostKind::Native, "example", ORIGIN, now)
        .await
        .unwrap()
}

#[tokio::test]
async fn block_search_defers_cold_rebuild_and_tracks_trash_restore_and_remote_removal() {
    let dir = std::env::temp_dir().join(format!("affine-fulltext-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
        .await
        .unwrap();
    let mut local = load(&store, 7, 1_000).await;
    let (doc, updates) = local
        .create_document(
            "Research Notes",
            affine_client::EditorDocMode::Page,
            None,
            1_001,
        )
        .unwrap();
    let doc_id = doc.id.as_str();
    local.enqueue_pending_persist_updates(updates);
    store
        .flush_session_mutations(&mut local, None, 1_002)
        .await
        .unwrap();

    let mut page = store.load_doc_session(doc_id, 8).await.unwrap().unwrap();
    let snapshot = page.read_page_snapshot().unwrap();
    let note = snapshot
        .root
        .as_ref()
        .unwrap()
        .walk()
        .find(|block| block.flavour == "affine:note")
        .unwrap();
    let commit = page
        .add_block(
            BLOCK,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Observe the violet quasar tonight".into(),
            },
            Some(&note.id),
            None,
            1_003,
        )
        .unwrap()
        .unwrap();
    assert!(
        local
            .merge_local_doc_update(doc_id, &commit.update, 1_003)
            .unwrap()
    );
    assert!(
        store
            .search_blocks("quasar", BLOCK_SEARCH_LIMIT)
            .await
            .unwrap()
            .is_empty()
    );
    store
        .flush_session_mutations(&mut local, None, 1_004)
        .await
        .unwrap();
    assert_eq!(
        store
            .search_blocks("quasar", BLOCK_SEARCH_LIMIT)
            .await
            .unwrap()[0]
            .block_id,
        BLOCK
    );

    store
        .storage()
        .remove_block_search_doc(doc_id)
        .await
        .unwrap();
    store.close().await;
    drop(local);
    drop(store);

    let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
        .await
        .unwrap();
    let mut local = load(&store, 9, 1_005).await;
    assert!(
        store
            .storage()
            .indexed_block_search_docs()
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .flush_session_mutations(&mut local, None, 1_005)
            .await
            .unwrap(),
        0
    );
    assert!(
        store
            .storage()
            .indexed_block_search_docs()
            .await
            .unwrap()
            .is_empty()
    );
    let (new_doc, updates) = local
        .create_document("New notes", affine_client::EditorDocMode::Page, None, 1_005)
        .unwrap();
    local.enqueue_pending_persist_updates(updates);
    store
        .flush_session_mutations(&mut local, None, 1_005)
        .await
        .unwrap();
    assert_eq!(
        store.storage().indexed_block_search_docs().await.unwrap(),
        [new_doc.id.as_str()],
    );
    let hits = store
        .search_blocks("\"violet\"* quasar", BLOCK_SEARCH_LIMIT)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].doc_id, doc_id);
    assert_eq!(hits[0].block_id, BLOCK);
    let matched: Vec<_> = hits[0]
        .snippet
        .iter()
        .filter(|part| part.matched)
        .map(|part| part.text.as_str())
        .collect();
    assert_eq!(matched, ["violet", "quasar"]);

    for (trashed, now_ms) in [(true, 1_006), (false, 1_008)] {
        let changed = if trashed {
            local.trash_document(doc_id, now_ms)
        } else {
            local.restore_document(doc_id, now_ms)
        };
        assert!(changed.unwrap());
        store
            .flush_session_mutations(&mut local, None, now_ms + 1)
            .await
            .unwrap();
        let hits = store
            .search_blocks("quasar", BLOCK_SEARCH_LIMIT)
            .await
            .unwrap();
        assert_eq!(hits.is_empty(), trashed);
    }

    let root = store
        .storage()
        .get_doc_readonly(SPACE)
        .await
        .unwrap()
        .unwrap();
    let mut remote =
        affine_store::workspace_db::WorkspaceRootDoc::from_update_v1(SPACE, 10, &root.bin).unwrap();
    let removal = remote.delete_page(doc_id).unwrap().unwrap();
    local
        .bind_document_peer(Box::new(IncomingUpdate(Some(PeerSyncEvent::Updated {
            address: DocAddress::from_workspace_storage_key(
                AccountScope {
                    origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
                    user_id: USER.into(),
                },
                SPACE,
                SPACE,
            )
            .unwrap(),
            updates_v1: vec![removal],
            timestamp_ms: 1_010,
        }))))
        .unwrap();
    let mut host = MemoryHostBridge::new(HostKind::Native, "search-test");
    local.on_tick(&mut host, WS_URL, 1_010).unwrap();
    store
        .flush_session_mutations(&mut local, None, 1_011)
        .await
        .unwrap();

    assert!(
        store
            .search_blocks("quasar", BLOCK_SEARCH_LIMIT)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !store
            .storage()
            .indexed_block_search_docs()
            .await
            .unwrap()
            .iter()
            .any(|id| id == doc_id)
    );

    store.close().await;
    std::fs::remove_dir_all(dir).unwrap();
}

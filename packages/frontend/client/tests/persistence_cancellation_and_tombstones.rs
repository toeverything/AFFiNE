//! Deterministic integration tests for `flush_session_mutations` future-cancellation safety,
//! cross-restart permanent-delete tombstones, stale `create_document(..., Some(op_id))` replay
//! rejection, skeletonless partial-row baseline guard, read-only backup compatibility, and
//! `WorkspaceRootDoc` reused-`client_id` rotation.

#![cfg(not(target_family = "wasm"))]

use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use affine_client::{
    ClientError, EditorDocMode, HostKind, MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession,
    WsHandle,
};
use affine_store::{
    sqlite::{SqliteDocStorage, resolve_workspace_db_path},
    sync::SpaceSyncEvent,
    workspace_db::{PageIdSource, WorkspaceRootDoc},
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

fn encode_base64_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

const WS_URL: &str = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";

fn sent_frames(host: &MemoryHostBridge) -> Vec<String> {
    let mut out = Vec::new();
    for h in 0..16u64 {
        if let Some(frames) = host.ws_sent(WsHandle(h)) {
            out.extend(frames.iter().cloned());
        }
    }
    out
}

fn extract_ack_id(frame: &str) -> Option<String> {
    frame
        .strip_prefix("42")
        .and_then(|rest| rest.split('[').next())
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
}

fn join_room_on(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, t: i64) -> bool {
    let before = sent_frames(host).len();
    session.connect_sync(&mut *host, WS_URL, t).unwrap();
    session.on_ws_open(&mut *host, WS_URL, t + 50).unwrap();
    session
        .on_ws_text(
            &mut *host,
            WS_URL,
            r#"0{"sid":"eio-1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            t + 100,
        )
        .unwrap();
    session
        .on_ws_text(&mut *host, WS_URL, r#"40{"sid":"sio-1"}"#, t + 150)
        .unwrap();
    let frames = sent_frames(host);
    let join_id = frames[before..]
        .iter()
        .find(|f| f.contains("\"space:join\"") || f.contains("space:join-batch"))
        .and_then(|f| extract_ack_id(f))
        .expect("initial join frame must have ack id");
    let ack = format!(
        r#"43{join_id}[{{"data":{{"clientId":"c-1","success":true,"protocolVersion":1}}}}]"#
    );
    let events = session
        .on_ws_text(&mut *host, WS_URL, &ack, t + 200)
        .unwrap();
    events
        .iter()
        .any(|e| matches!(e, SpaceSyncEvent::Joined { .. }))
}

async fn open_session(store: &SqliteWorkspaceStore, client: u64, t: i64) -> WorkspaceSession {
    store
        .load_workspace_session(
            "u-sync",
            client,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            t,
        )
        .await
        .unwrap()
}

#[test]
fn root_doc_rotates_client_id_when_reopened_with_previously_used_client_id() {
    let mut initial = WorkspaceRootDoc::new("ws-reused-cid", 901);
    initial.initialize_meta().unwrap();
    initial
        .create_page(PageIdSource::Explicit("p-first"), "First", 1_000)
        .unwrap();
    let v1 = initial.encode_update_v1().unwrap();

    let mut reopened = WorkspaceRootDoc::from_update_v1("ws-reused-cid", 901, &v1).unwrap();
    reopened
        .create_page(PageIdSource::Explicit("p-second"), "Second", 2_000)
        .expect("reopened root doc must rotate client_id instead of failing local writes");
    assert_eq!(reopened.list_pages().unwrap().len(), 2);
}

#[tokio::test]
async fn flush_session_mutations_cancellation_preserves_deletes_and_updates_for_retry() {
    let base_dir = std::env::temp_dir().join(format!("affine-flush-cancel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-cancel")
        .await
        .unwrap();
    let mut session = open_session(&store, 810, 1_000).await;

    let (doc_del, pending_del_create) = session
        .create_document("To Delete", EditorDocMode::Page, None, 1_100)
        .unwrap();
    store
        .persist_pending_updates(&pending_del_create, None, 1_100)
        .await
        .unwrap();
    let del_id = doc_del.id.as_str().to_string();

    assert!(session.delete_document_permanently(&del_id, 1_200).unwrap());
    let (doc_keep, pending_keep) = session
        .create_document("Keep Me", EditorDocMode::Page, None, 1_250)
        .unwrap();
    let keep_id = doc_keep.id.as_str().to_string();
    session.enqueue_pending_persist_updates(pending_keep);

    let db_path = resolve_workspace_db_path(&base_dir, "workspace", "local", "ws-cancel").unwrap();
    let locker = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
    let write_lock = locker.acquire_immediate_write_lock().await.unwrap();

    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = pin!(store.flush_session_mutations(&mut session, None, 1_300));
        let poll_res = fut.as_mut().poll(&mut cx);
        assert!(
            matches!(poll_res, Poll::Pending),
            "expected flush future to suspend on locked SQLite WAL, got {poll_res:?}"
        );
    }

    write_lock.release().await.unwrap();
    locker.close().await;

    let written = store
        .flush_session_mutations(&mut session, None, 1_400)
        .await
        .unwrap();
    assert!(
        written > 0,
        "cancelled flush must restore batch so retry writes > 0 rows"
    );
    assert!(
        store
            .storage()
            .get_doc_readonly(&del_id)
            .await
            .unwrap()
            .is_none(),
        "retried flush after cancellation must delete target doc from SQLite"
    );
    assert!(
        store
            .storage()
            .get_doc_readonly(&keep_id)
            .await
            .unwrap()
            .is_some(),
        "retried flush after cancellation must persist kept doc updates"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn permanent_delete_tombstone_survives_restart_and_blocks_stale_op_id_or_broadcast_resurrection()
 {
    let base_dir =
        std::env::temp_dir().join(format!("affine-delete-tombstone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let (deleted_id, stale_payload) = {
        let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-tomb")
            .await
            .unwrap();
        let mut session = open_session(&store, 820, 1_000).await;
        let (d1, p1) = session
            .create_document(
                "Offline Deleted",
                EditorDocMode::Page,
                Some("intent-del-1"),
                1_100,
            )
            .unwrap();
        store
            .persist_pending_updates(&p1, None, 1_100)
            .await
            .unwrap();

        let id1 = d1.id.as_str().to_string();
        let payload = session.doc_update_v1(&id1).unwrap();
        assert!(session.delete_document_permanently(&id1, 1_200).unwrap());
        store
            .flush_session_mutations(&mut session, None, 1_250)
            .await
            .unwrap();
        assert_eq!(
            store
                .storage()
                .list_pending_remote_delete_tombstones()
                .await
                .unwrap(),
            vec![id1.clone()]
        );
        store.checkpoint().await.unwrap();
        store.close().await;
        (id1, payload)
    };

    // 1. Verify read-only open of the workspace succeeds cleanly without mutating tombstones.
    let db_path =
        resolve_workspace_db_path(&base_dir, "workspace", "affine-cloud", "ws-tomb").unwrap();
    {
        let ro_store = SqliteWorkspaceStore::open_existing_file(&db_path)
            .await
            .unwrap();
        let mut ro_session = open_session(&ro_store, 821, 1_800).await;
        assert_eq!(
            ro_store
                .open_or_hydrate_document(&mut ro_session, &deleted_id, 1_850)
                .await
                .err(),
            Some(ClientError::DocNotFound(deleted_id.clone()))
        );
        ro_store.close().await;
    }

    // 2. Restart writable session: tombstone seeds `permanently_deleted_docs`, blocking both
    //    stale `create_document(..., Some("intent-del-1"))` replay and late broadcast updates.
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-tomb")
        .await
        .unwrap();
    let mut restarted = open_session(&store, 822, 2_000).await;
    assert_eq!(
        restarted
            .create_document(
                "Stale Replay",
                EditorDocMode::Page,
                Some("intent-del-1"),
                2_050,
            )
            .err(),
        Some(ClientError::DocNotFound(deleted_id.clone())),
        "stale create_document replay with permanently-deleted op_id must be rejected"
    );
    assert_eq!(
        store
            .open_or_hydrate_document(&mut restarted, &deleted_id, 2_100)
            .await
            .err(),
        Some(ClientError::DocNotFound(deleted_id.clone()))
    );

    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-tomb");
    assert!(join_room_on(&mut restarted, &mut host, 2_150));
    let b64 = encode_base64_std(&stale_payload);
    let broadcast = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-tomb","docId":"{deleted_id}","updates":["{b64}"],"timestamp":2200,"editor":"peer-1"}}]"#
    );
    restarted
        .on_ws_text(&mut host, WS_URL, &broadcast, 2_200)
        .unwrap();
    store
        .flush_session_mutations(&mut restarted, None, 2_250)
        .await
        .unwrap();
    assert!(
        store
            .storage()
            .get_doc_readonly(&deleted_id)
            .await
            .unwrap()
            .is_none(),
        "late broadcast for tombstoned doc must never resurrect SQLite rows"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn skeletonless_partial_row_on_disk_never_hydrates_as_complete_document() {
    let base_dir =
        std::env::temp_dir().join(format!("affine-skeletonless-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let mut remote_peer = PageDocSession::new("doc-partial", 830).unwrap();
    remote_peer
        .add_block(
            "root",
            BlockSpec::Page {
                title: "Cloud Doc".into(),
            },
            None,
            None,
            1_000,
        )
        .unwrap();
    remote_peer
        .add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1_000,
        )
        .unwrap();
    remote_peer
        .add_block(
            "p-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Baseline text".into(),
            },
            Some("note-1"),
            None,
            1_000,
        )
        .unwrap();
    let sv_after_base = remote_peer.encode_state_vector_v1().unwrap();
    remote_peer
        .insert_text("p-1", "prop:text", 13, " + Delta", 1_100)
        .unwrap();
    let delta_only = remote_peer.encode_diff_v1(&sv_after_base).unwrap();

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-partial")
        .await
        .unwrap();
    let _ = open_session(&store, 831, 1_200).await;
    store
        .storage()
        .push_update("doc-partial", &delta_only, 1_300)
        .await
        .unwrap();

    let mut session = open_session(&store, 832, 2_000).await;
    assert_eq!(
        store
            .open_or_hydrate_document(&mut session, "doc-partial", 2_100)
            .await
            .err(),
        Some(ClientError::DocumentLoading("doc-partial".into())),
        "skeletonless delta row lacking root block must return DocNotHydrated instead of empty doc"
    );
    assert!(!session.is_doc_loaded("doc-partial"));

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn cross_session_late_flush_cannot_resurrect_tombstoned_doc_and_media_undo_persists() {
    let base_dir = std::env::temp_dir().join(format!(
        "affine-client-tombstone-media-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-tomb")
        .await
        .unwrap();

    let mut sess_a = open_session(&store, 901, 1_000).await;
    let (doc_summary, created_updates) = sess_a
        .create_document("Shared Doc", EditorDocMode::Page, Some("op-shared"), 1_000)
        .unwrap();
    let doc_id = doc_summary.id.as_str().to_string();
    store
        .persist_pending_updates(&created_updates, None, 1_000)
        .await
        .unwrap();

    // Second open session B already holds `doc_id` in memory before A permanently deletes it.
    let mut sess_b = open_session(&store, 902, 1_100).await;
    let _ = store
        .open_or_hydrate_document(&mut sess_b, &doc_id, 1_150)
        .await
        .unwrap();

    // Session A permanently deletes `doc_id` and flushes its tombstone.
    assert!(sess_a.delete_document_permanently(&doc_id, 1_200).unwrap());
    store
        .flush_session_mutations(&mut sess_a, None, 1_200)
        .await
        .unwrap();
    assert!(
        store
            .storage()
            .get_doc_readonly(&doc_id)
            .await
            .unwrap()
            .is_none()
    );

    // Session B performs a late local edit and flushes: SQLite tombstone guard rejects resurrection!
    let mut peer_edit = PageDocSession::new(&doc_id, 903).unwrap();
    peer_edit
        .apply_remote_update_v1(&sess_b.doc_update_v1(&doc_id).unwrap())
        .unwrap();
    let note_id = sess_b
        .doc_snapshot(&doc_id)
        .unwrap()
        .root
        .as_ref()
        .unwrap()
        .children[0]
        .id
        .clone();
    peer_edit
        .add_block(
            "p-late",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "late zombie write".into(),
            },
            Some(&note_id),
            None,
            1_300,
        )
        .unwrap();
    let late_bytes = peer_edit.encode_update_v1().unwrap();
    assert!(
        !sess_a
            .merge_local_doc_update(&doc_id, &late_bytes, 1_300)
            .unwrap(),
        "in-memory permanently_deleted_docs guard must reject late local writes on deleting session"
    );
    assert!(
        sess_b
            .merge_local_doc_update(&doc_id, &late_bytes, 1_300)
            .unwrap(),
        "concurrent session B stages update before flushing against SQLite tombstone guard"
    );
    store
        .flush_session_mutations(&mut sess_b, None, 1_350)
        .await
        .unwrap();
    assert!(
        store
            .storage()
            .get_doc_readonly(&doc_id)
            .await
            .unwrap()
            .is_none(),
        "late flush from another open session must never resurrect a tombstoned document"
    );

    // Acknowledge remote delete (clearing `__pending_remote_delete__`), close & reopen SQLite,
    // and verify replaying `"op-shared"` still returns `DocNotFound` without directory resurrection!
    store
        .storage()
        .apply_session_mutations_atomic(
            &[],
            &[],
            std::slice::from_ref(&doc_id),
            &[],
            &[],
            None,
            None,
            1_400,
        )
        .await
        .unwrap();
    assert!(
        store
            .storage()
            .list_pending_remote_delete_tombstones()
            .await
            .unwrap()
            .is_empty(),
        "remote-delete queue must be empty once acknowledged"
    );
    store.close().await;

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-tomb")
        .await
        .unwrap();
    let mut sess_reopened = open_session(&store, 903, 1_500).await;
    assert_eq!(
        sess_reopened
            .create_document(
                "Replay Shared",
                EditorDocMode::Page,
                Some("op-shared"),
                1_550
            )
            .err(),
        Some(ClientError::DocNotFound(doc_id.clone())),
        "acked delete tombstone must survive reopen and reject stale op_id replay"
    );
    let dir_page = sess_reopened
        .query_linked_docs(&affine_client::DocQueryRequest {
            query: String::new(),
            limit: 50,
            cursor: None,
            cancel: affine_client::DocQueryCancelToken::default(),
        })
        .unwrap();
    assert!(
        dir_page
            .items
            .iter()
            .all(|item| item.doc.id.as_str() != doc_id),
        "rejected op_id replay must not recreate a root directory entry"
    );
    store
        .flush_session_mutations(&mut sess_reopened, None, 1_560)
        .await
        .unwrap();
    assert!(
        store
            .storage()
            .get_doc_readonly(&doc_id)
            .await
            .unwrap()
            .is_none()
    );
    let mut sess_a = sess_reopened;

    // Media ingest + undo durably enqueue into `pending_persist_updates`.
    let (media_doc, media_created) = sess_a
        .create_document("Media Doc", EditorDocMode::Page, Some("op-media"), 2_000)
        .unwrap();
    let m_id = media_doc.id.as_str().to_string();
    store
        .persist_pending_updates(&media_created, None, 2_000)
        .await
        .unwrap();
    let media_note_id = sess_a
        .doc_snapshot(&m_id)
        .unwrap()
        .root
        .as_ref()
        .unwrap()
        .children[0]
        .id
        .clone();
    let picked = sess_a
        .ingest_picked_media(
            &m_id,
            &media_note_id,
            None,
            &affine_client::PickedMediaInput {
                filename: "note.txt".into(),
                mime_type: "text/plain".into(),
                bytes: b"hello".to_vec(),
                dimensions: None,
                caption: String::new(),
            },
            2_100,
        )
        .unwrap();
    store
        .flush_session_mutations(&mut sess_a, None, 2_150)
        .await
        .unwrap();

    let mut check_after_ingest = open_session(&store, 904, 2_200).await;
    let _ = store
        .open_or_hydrate_document(&mut check_after_ingest, &m_id, 2_200)
        .await
        .unwrap();
    assert!(
        check_after_ingest
            .doc_snapshot(&m_id)
            .unwrap()
            .block(&picked.block_id)
            .is_some()
    );
    let picked_reopened = check_after_ingest
        .ingest_picked_media(
            &m_id,
            &media_note_id,
            None,
            &affine_client::PickedMediaInput {
                filename: "second.txt".into(),
                mime_type: "text/plain".into(),
                bytes: b"second".to_vec(),
                dimensions: None,
                caption: String::new(),
            },
            2_250,
        )
        .expect("reopened session must skip existing media-1 block ID without colliding");
    assert_ne!(picked_reopened.block_id, picked.block_id);
    assert!(
        check_after_ingest
            .doc_snapshot(&m_id)
            .unwrap()
            .block(&picked_reopened.block_id)
            .is_some()
    );

    assert!(sess_a.undo_doc(&m_id, 2_300).unwrap().is_some());
    store
        .flush_session_mutations(&mut sess_a, None, 2_350)
        .await
        .unwrap();

    let mut check_after_undo = open_session(&store, 905, 2_400).await;
    let _ = store
        .open_or_hydrate_document(&mut check_after_undo, &m_id, 2_400)
        .await
        .unwrap();
    assert!(
        check_after_undo
            .doc_snapshot(&m_id)
            .unwrap()
            .block(&picked.block_id)
            .is_none(),
        "undo_doc must durably persist removal to SQLite WAL"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn offline_replicas_inserting_distinct_media_attachments_merge_without_block_id_collision() {
    let base_dir =
        std::env::temp_dir().join(format!("affine-media-dual-offline-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-media-dup")
        .await
        .unwrap();

    // Seed an empty-media baseline document in SQLite.
    let doc_id = {
        let mut seed = open_session(&store, 1001, 1_000).await;
        let (created, pending) = seed
            .create_document("Shared Media Page", EditorDocMode::Page, None, 1_100)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_100)
            .await
            .unwrap();
        created.id.as_str().to_string()
    };

    // Replica A and Replica B both open the exact same SQLite baseline offline.
    let mut replica_a = open_session(&store, 1002, 2_000).await;
    let mut replica_b = open_session(&store, 1003, 2_000).await;
    let _ = store
        .open_or_hydrate_document(&mut replica_a, &doc_id, 2_050)
        .await
        .unwrap();
    let _ = store
        .open_or_hydrate_document(&mut replica_b, &doc_id, 2_050)
        .await
        .unwrap();

    let att_a = replica_a
        .ingest_picked_media(
            &doc_id,
            "note-1",
            None,
            &affine_client::PickedMediaInput {
                filename: "from-a.txt".into(),
                mime_type: "text/plain".into(),
                bytes: b"payload-from-replica-a".to_vec(),
                dimensions: None,
                caption: String::new(),
            },
            2_100,
        )
        .unwrap();
    let att_b = replica_b
        .ingest_picked_media(
            &doc_id,
            "note-1",
            None,
            &affine_client::PickedMediaInput {
                filename: "from-b.txt".into(),
                mime_type: "text/plain".into(),
                bytes: b"payload-from-replica-b".to_vec(),
                dimensions: None,
                caption: String::new(),
            },
            2_100,
        )
        .unwrap();
    assert_ne!(
        att_a.block_id, att_b.block_id,
        "independent offline replicas must generate distinct media block IDs"
    );

    // Bidirectional merge: A -> B and B -> A must both keep BOTH attachment blocks in the page tree.
    let bytes_a = replica_a.doc_update_v1(&doc_id).unwrap();
    let bytes_b = replica_b.doc_update_v1(&doc_id).unwrap();
    assert!(
        replica_a
            .merge_local_doc_update(&doc_id, &bytes_b, 2_200)
            .unwrap()
    );
    assert!(
        replica_b
            .merge_local_doc_update(&doc_id, &bytes_a, 2_200)
            .unwrap()
    );

    for (label, sess) in [("A", &replica_a), ("B", &replica_b)] {
        let snap = sess.doc_snapshot(&doc_id).unwrap();
        assert!(
            snap.block(&att_a.block_id).is_some(),
            "replica {label} lost attachment A after merge"
        );
        assert!(
            snap.block(&att_b.block_id).is_some(),
            "replica {label} lost attachment B after merge"
        );
    }

    // Flush merged state, restart, and insert a third attachment without collision.
    store
        .flush_session_mutations(&mut replica_a, None, 2_300)
        .await
        .unwrap();
    let mut reopened = open_session(&store, 1004, 3_000).await;
    let _ = store
        .open_or_hydrate_document(&mut reopened, &doc_id, 3_050)
        .await
        .unwrap();
    let att_c = reopened
        .ingest_picked_media(
            &doc_id,
            "note-1",
            None,
            &affine_client::PickedMediaInput {
                filename: "from-c.txt".into(),
                mime_type: "text/plain".into(),
                bytes: b"payload-from-reopened".to_vec(),
                dimensions: None,
                caption: String::new(),
            },
            3_100,
        )
        .unwrap();
    assert_ne!(att_c.block_id, att_a.block_id);
    assert_ne!(att_c.block_id, att_b.block_id);
    let snap = reopened.doc_snapshot(&doc_id).unwrap();
    assert!(snap.block(&att_a.block_id).is_some());
    assert!(snap.block(&att_b.block_id).is_some());
    assert!(snap.block(&att_c.block_id).is_some());

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn workspace_session_reopen_preserves_all_five_workspace_db_tables() {
    use affine_store::workspace_db::{
        DocCustomPropertyInfoRow, ExplorerIconRow, PinnedCollectionRow, WorkspaceDbTableName,
    };

    let base_dir =
        std::env::temp_dir().join(format!("affine-all-five-db-tables-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();
    {
        let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-5tab")
            .await
            .unwrap();
        let mut session = open_session(&store, 1101, 1_000).await;
        let (created, pending) = session
            .create_document("Table Check", EditorDocMode::Page, None, 1_100)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_100)
            .await
            .unwrap();
        let doc_id = created.id.as_str().to_string();
        session
            .set_doc_journal_date(&doc_id, "2026-12-01", 1_150)
            .unwrap();
        session
            .upsert_folder_row(
                &affine_store::workspace_db::FolderRow {
                    id: "folder-1".into(),
                    parent_id: None,
                    data: "Work".into(),
                    folder_type: "folder".into(),
                    index: "a0".into(),
                },
                1_160,
            )
            .unwrap();
        {
            let mut dir = session.directory_mut().lock_directory();
            dir.db_mut()
                .upsert_db_row(
                    WorkspaceDbTableName::DocCustomPropertyInfo,
                    &DocCustomPropertyInfoRow {
                        id: "cp-status".into(),
                        name: Some("Status".into()),
                        property_type: "text".into(),
                        show: Some("always-show".into()),
                        index: Some("a0".into()),
                        icon: None,
                        additional_data: None,
                        is_deleted: Some(false),
                    },
                )
                .unwrap();
            dir.db_mut()
                .upsert_db_row(
                    WorkspaceDbTableName::PinnedCollections,
                    &PinnedCollectionRow {
                        collection_id: "col-pinned-1".into(),
                        index: "a0".into(),
                    },
                )
                .unwrap();
            dir.db_mut()
                .upsert_db_row(
                    WorkspaceDbTableName::ExplorerIcon,
                    &ExplorerIconRow {
                        id: format!("doc:{doc_id}"),
                        icon: serde_json::json!({"type": "emoji", "unicode": "1f4dd"}),
                    },
                )
                .unwrap();
        }
        store
            .flush_session_mutations(&mut session, None, 1_200)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;
    }

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-5tab")
        .await
        .unwrap();
    let session = open_session(&store, 1102, 2_000).await;
    {
        let dir = session.directory().lock_directory();
        assert_eq!(
            dir.db()
                .db_table(WorkspaceDbTableName::DocCustomPropertyInfo)
                .unwrap()
                .list_rows::<DocCustomPropertyInfoRow>()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            dir.db()
                .db_table(WorkspaceDbTableName::PinnedCollections)
                .unwrap()
                .list_rows::<PinnedCollectionRow>()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            dir.db()
                .db_table(WorkspaceDbTableName::ExplorerIcon)
                .unwrap()
                .list_rows::<ExplorerIconRow>()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            dir.db()
                .db_table(WorkspaceDbTableName::Folders)
                .unwrap()
                .list_rows::<affine_store::workspace_db::FolderRow>()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            dir.db()
                .db_table(WorkspaceDbTableName::DocProperties)
                .unwrap()
                .list_rows::<affine_store::workspace_db::DocPropertiesRow>()
                .unwrap()
                .len(),
            1
        );
    }
    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn unhydrated_subdoc_deltas_merge_with_sqlite_baseline_and_reingested_blob_keeps_uploaded_at()
{
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    let base_dir = std::env::temp_dir().join(format!(
        "affine-unhydrated-deltas-and-blob-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-unhyd")
        .await
        .unwrap();

    // Seed a complete baseline doc in SQLite and close.
    let (doc_id, baseline_bytes) = {
        let mut seed = open_session(&store, 1201, 1_000).await;
        let (created, pending) = seed
            .create_document("Baseline Doc", EditorDocMode::Page, None, 1_100)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_100)
            .await
            .unwrap();
        let id = created.id.as_str().to_string();
        let bytes = seed.doc_update_v1(&id).unwrap();
        (id, bytes)
    };

    // Build an incremental local delta from the baseline.
    let mut editor = PageDocSession::new(&doc_id, 1202).unwrap();
    editor.apply_remote_update_v1(&baseline_bytes).unwrap();
    let sv = editor.encode_state_vector_v1().unwrap();
    editor
        .add_block(
            "p-local-unhyd",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Written before hydration".into(),
            },
            Some("note-1"),
            None,
            1_200,
        )
        .unwrap();
    let local_delta = editor.encode_diff_v1(&sv).unwrap();

    // Fresh session where `doc_id` is NOT opened yet: merge local delta first, then hydrate.
    let mut session = open_session(&store, 1203, 2_000).await;
    assert!(!session.is_doc_loaded(&doc_id));
    assert!(
        session
            .merge_local_doc_update(&doc_id, &local_delta, 2_100)
            .unwrap()
    );
    assert!(
        !session.is_doc_loaded(&doc_id),
        "merging into an unhydrated subdoc must not insert an empty PageDocSession into open_docs"
    );
    let _ = store
        .open_or_hydrate_document(&mut session, &doc_id, 2_200)
        .await
        .unwrap();
    let snap = session.doc_snapshot(&doc_id).unwrap();
    assert!(
        snap.root.is_some(),
        "SQLite root baseline must not be masked"
    );
    assert!(
        snap.block("p-1").is_some(),
        "baseline paragraph must survive"
    );
    assert!(
        snap.block("p-local-unhyd").is_some(),
        "pre-hydration local delta must merge onto SQLite baseline"
    );

    // Re-ingesting an already uploaded identical SHA blob must preserve `uploaded_at`.
    let blob_input = affine_client::PickedMediaInput {
        filename: "same.bin".into(),
        mime_type: "application/octet-stream".into(),
        bytes: b"identical-content-bytes".to_vec(),
        dimensions: None,
        caption: String::new(),
    };
    let rec = affine_client::prepare_ingested_blob(&blob_input, 2_300).unwrap();
    store
        .persist_ingested_blob("affine-cloud", &rec, &blob_input.bytes)
        .await
        .unwrap();
    assert_eq!(
        store
            .pending_blob_uploads("affine-cloud")
            .await
            .unwrap()
            .len(),
        1
    );
    store
        .mark_blob_uploaded("affine-cloud", &rec.key, 2_400)
        .await
        .unwrap();
    assert!(
        store
            .pending_blob_uploads("affine-cloud")
            .await
            .unwrap()
            .is_empty()
    );

    store
        .persist_ingested_blob("affine-cloud", &rec, &blob_input.bytes)
        .await
        .unwrap();
    assert!(
        store
            .pending_blob_uploads("affine-cloud")
            .await
            .unwrap()
            .is_empty(),
        "re-ingesting an already-active uploaded blob must not clear uploaded_at"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn online_delete_acked_before_flush_leaves_no_orphan_pending_remote_delete_and_clears_offline_queue()
 {
    let base_dir = std::env::temp_dir().join(format!(
        "affine-online-delete-acked-before-flush-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-del-ack")
        .await
        .unwrap();
    let mut session = open_session(&store, 1301, 1_000).await;
    let (created, pending) = session
        .create_document("To Delete Online", EditorDocMode::Page, None, 1_100)
        .unwrap();
    store
        .persist_pending_updates(&pending, None, 1_100)
        .await
        .unwrap();
    let doc_id = created.id.as_str().to_string();

    assert!(
        session
            .sync_engine()
            .unwrap()
            .offline_queue()
            .iter()
            .any(|e| e.doc_id == doc_id)
    );
    let mut host = affine_client::MemoryHostBridge::new(HostKind::Native, "inst-del-ack");
    let ws_url = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";
    session.connect_sync(&mut host, ws_url, 1_200).unwrap();
    session.on_ws_open(&mut host, ws_url, 1_250).unwrap();
    session
        .on_ws_text(
            &mut host,
            ws_url,
            r#"0{"sid":"eio-1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
            1_300,
        )
        .unwrap();
    session
        .on_ws_text(&mut host, ws_url, r#"40{"sid":"sio-1"}"#, 1_350)
        .unwrap();
    session
        .on_ws_text(
            &mut host,
            ws_url,
            r#"430[{"data":{"clientId":"c-1","success":true,"protocolVersion":1}}]"#,
            1_400,
        )
        .unwrap();

    assert!(session.delete_document_permanently(&doc_id, 1_500).unwrap());
    assert!(
        !session
            .sync_engine()
            .unwrap()
            .offline_queue()
            .iter()
            .any(|e| e.doc_id == doc_id),
        "permanent deletion must clear residual offline_queue entries for the deleted doc"
    );
    let _ = session.on_tick(&mut host, ws_url, 1_520);
    let del_ack_id = (0..8u64)
        .filter_map(|h| host.ws_sent(affine_client::WsHandle(h)))
        .flatten()
        .find_map(|f| {
            if f.contains("\"space:delete-doc\"") && f.contains(&doc_id) {
                let digits: String = f
                    .strip_prefix("42")?
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                digits.parse::<u64>().ok()
            } else {
                None
            }
        })
        .expect("online delete must emit space:delete-doc");
    let events = session
        .on_ws_text(
            &mut host,
            ws_url,
            &format!(r#"43{del_ack_id}[{{"data":{{}}}}]"#),
            1_550,
        )
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SpaceSyncEvent::DocDeleted { doc_id: id } if id == &doc_id)),
        "space:delete-doc ACK must emit DocDeleted"
    );

    store
        .flush_session_mutations(&mut session, None, 1_600)
        .await
        .unwrap();
    assert!(
        store
            .storage()
            .list_pending_remote_delete_tombstones()
            .await
            .unwrap()
            .is_empty(),
        "already-ACKed online delete must not leave an orphan __pending_remote_delete__ row"
    );
    assert!(
        store
            .storage()
            .list_permanently_deleted_doc_ids()
            .await
            .unwrap()
            .contains(&doc_id)
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

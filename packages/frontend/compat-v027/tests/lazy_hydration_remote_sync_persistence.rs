//! Deterministic integration tests for lazy SQLite document hydration, remote broadcast
//! persistence for open docs and for docs opened before the next flush, unhydrated subdoc
//! broadcast isolation, zero subdoc seeding for local workspaces without a server, and atomic
//! flush rollback/retry on storage errors.

#![cfg(not(target_family = "wasm"))]

use affine_client::{
    ClientError, EditorDocMode, HostKind, MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession,
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_store::{PeerSyncEvent, sqlite::resolve_workspace_db_path};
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

fn join_room(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, t: i64) -> bool {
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
    let events = session
        .on_ws_text(
            &mut *host,
            WS_URL,
            r#"430[{"data":{"clientId":"c-1","success":true,"protocolVersion":1}}]"#,
            t + 200,
        )
        .unwrap();
    events.iter().any(|e| matches!(e, PeerSyncEvent::Ready))
}

async fn open_session(store: &SqliteWorkspaceStore, client: u64, t: i64) -> WorkspaceSession {
    let mut session = store
        .load_workspace_session(
            "u-sync",
            client,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            t,
        )
        .await
        .unwrap();
    LegacyDocumentPeer::bind_workspace(&mut session).unwrap();
    session
}

#[tokio::test]
async fn lazy_hydration_persists_broadcasts_for_open_and_later_opened_docs_and_isolates_server_only_subdocs()
 {
    let base_dir =
        std::env::temp_dir().join(format!("affine-lazy-remote-persist-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let (doc_a, doc_b) = {
        let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-sync")
            .await
            .unwrap();
        let mut session = open_session(&store, 701, 1_000).await;
        let (a, pending_a) = session
            .create_document("Doc A", EditorDocMode::Page, None, 1_100)
            .unwrap();
        let (b, pending_b) = session
            .create_document("Doc B", EditorDocMode::Page, None, 1_200)
            .unwrap();
        store
            .persist_pending_updates(&pending_a, None, 1_100)
            .await
            .unwrap();
        store
            .persist_pending_updates(&pending_b, None, 1_200)
            .await
            .unwrap();
        // Doc B is already synced, so a reopened session leaves it unhydrated on disk.
        let doc_b_clock = store
            .storage()
            .get_doc_clock(b.id.as_str())
            .await
            .unwrap()
            .unwrap();
        let scope = affine_store::AccountScope {
            origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "u-sync".into(),
        };
        store
            .storage()
            .set_scoped_pushed_clock(&scope, b.id.as_str(), doc_b_clock.timestamp)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;
        (a.id.as_str().to_string(), b.id.as_str().to_string())
    };

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-sync")
        .await
        .unwrap();
    let mut session = open_session(&store, 702, 2_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-sync-1");
    assert_eq!(session.loaded_doc_count(), 0);
    assert!(join_room(&mut session, &mut host, 2_100));

    // Hydrate Doc A on demand; Doc B remains unhydrated on disk.
    let _ = store
        .open_or_hydrate_document(&mut session, &doc_a, 2_200)
        .await
        .unwrap();
    assert!(session.is_doc_loaded(&doc_a));
    assert!(!session.is_doc_loaded(&doc_b));

    let on_disk = store
        .storage()
        .get_doc_readonly(&doc_a)
        .await
        .unwrap()
        .map(|r| r.bin)
        .unwrap();
    let mut peer = PageDocSession::new(&doc_a, 999).unwrap();
    peer.apply_remote_update_v1(&on_disk).unwrap();
    let sv = peer.encode_state_vector_v1().unwrap();
    peer.add_block(
        "remote-p-1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Typed by collaborator".into(),
        },
        Some("note-1"),
        None,
        2_400,
    )
    .unwrap();
    let delta = peer.encode_diff_v1(&sv).unwrap();

    let broadcast = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-sync","docId":"{doc_a}","updates":["{}"],"timestamp":2500,"editor":"peer-2"}}]"#,
        encode_base64_std(&delta)
    );
    session
        .on_ws_text(&mut host, WS_URL, &broadcast, 2_500)
        .unwrap();

    // Unhydrated server-only subdoc broadcast must NOT write a skeletonless row to SQLite.
    let unhydrated_broadcast = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-sync","docId":"server-only-doc","updates":["{}"],"timestamp":2550,"editor":"peer-2"}}]"#,
        encode_base64_std(&delta)
    );
    session
        .on_ws_text(&mut host, WS_URL, &unhydrated_broadcast, 2_550)
        .unwrap();

    // A broadcast for on-disk Doc B arrives while Doc B is unhydrated, and Doc B opens before the
    // next flush: the flush must still persist the broadcast.
    let doc_b_disk = store
        .storage()
        .get_doc_readonly(&doc_b)
        .await
        .unwrap()
        .map(|r| r.bin)
        .unwrap();
    let mut peer_b = PageDocSession::new(&doc_b, 998).unwrap();
    peer_b.apply_remote_update_v1(&doc_b_disk).unwrap();
    let sv_b = peer_b.encode_state_vector_v1().unwrap();
    peer_b
        .add_block(
            "remote-b-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Live broadcast before open".into(),
            },
            Some("note-1"),
            None,
            2_600,
        )
        .unwrap();
    let broadcast_b = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-sync","docId":"{doc_b}","updates":["{}"],"timestamp":2600,"editor":"peer-2"}}]"#,
        encode_base64_std(&peer_b.encode_diff_v1(&sv_b).unwrap())
    );
    session
        .on_ws_text(&mut host, WS_URL, &broadcast_b, 2_600)
        .unwrap();
    assert!(!session.is_doc_loaded(&doc_b));
    let _ = store
        .open_or_hydrate_document(&mut session, &doc_b, 2_650)
        .await
        .unwrap();

    let written = store
        .flush_session_mutations(&mut session, None, 2_700)
        .await
        .unwrap();
    assert!(written > 0);
    assert!(
        store
            .storage()
            .get_doc_readonly("server-only-doc")
            .await
            .unwrap()
            .is_none(),
        "broadcast for unhydrated subdoc must never write a partial row to SQLite"
    );
    assert_eq!(
        store
            .open_or_hydrate_document(&mut session, "server-only-doc", 2_750)
            .await
            .err(),
        Some(ClientError::DocumentLoading("server-only-doc".into()))
    );
    store.checkpoint().await.unwrap();
    store.close().await;

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "affine-cloud", "ws-sync")
        .await
        .unwrap();
    let mut reopened = open_session(&store, 703, 3_000).await;
    let _ = store
        .open_or_hydrate_document(&mut reopened, &doc_a, 3_100)
        .await
        .unwrap();
    let snap = reopened.doc_snapshot(&doc_a).unwrap();
    for block_id in ["root", "surface", "note-1", "p-1", "remote-p-1"] {
        assert!(snap.block(block_id).is_some(), "missing `{block_id}`");
    }
    let _ = store
        .open_or_hydrate_document(&mut reopened, &doc_b, 3_200)
        .await
        .unwrap();
    assert!(
        reopened
            .doc_snapshot(&doc_b)
            .unwrap()
            .block("remote-b-1")
            .is_some(),
        "broadcast received before Doc B opened must be persisted"
    );
    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn atomic_flush_failure_preserves_sqlite_state_and_retries_cleanly() {
    let base_dir =
        std::env::temp_dir().join(format!("affine-atomic-flush-retry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let rw_store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-atomic")
        .await
        .unwrap();
    let mut session = rw_store
        .load_workspace_session(
            "u-atomic",
            901,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_000,
        )
        .await
        .unwrap();
    let (doc, pending) = session
        .create_document("Atomic Target", EditorDocMode::Page, None, 1_100)
        .unwrap();
    let doc_id = doc.id.as_str().to_string();
    rw_store
        .persist_pending_updates(&pending, None, 1_100)
        .await
        .unwrap();
    rw_store.checkpoint().await.unwrap();

    assert!(session.delete_document_permanently(&doc_id, 1_200).unwrap());

    let db_path = resolve_workspace_db_path(&base_dir, "workspace", "local", "ws-atomic").unwrap();
    let ro_store = SqliteWorkspaceStore::open_existing_file(&db_path)
        .await
        .unwrap();
    assert!(
        ro_store
            .flush_session_mutations(&mut session, None, 1_250)
            .await
            .is_err()
    );
    ro_store.close().await;

    assert!(
        rw_store
            .storage()
            .get_doc_readonly(&doc_id)
            .await
            .unwrap()
            .is_some(),
        "failed flush must leave document rows intact in SQLite"
    );

    let written = rw_store
        .flush_session_mutations(&mut session, None, 1_350)
        .await
        .unwrap();
    assert!(written > 0);
    assert!(
        rw_store
            .storage()
            .get_doc_readonly(&doc_id)
            .await
            .unwrap()
            .is_none()
    );
    rw_store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn local_workspace_without_server_seeds_no_unpushed_subdoc_at_startup() {
    let base_dir =
        std::env::temp_dir().join(format!("affine-local-zero-preload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-local")
        .await
        .unwrap();
    let open_local = |client: u64, server_id: &'static str| {
        let store = &store;
        async move {
            store
                .load_workspace_session(
                    "u-local",
                    client,
                    HostKind::Native,
                    server_id,
                    "https://app.affine.pro",
                    1_000,
                )
                .await
                .unwrap()
        }
    };
    let mut writer = open_local(801, "").await;
    let (doc, pending) = writer
        .create_document("Local Doc", EditorDocMode::Page, None, 1_100)
        .unwrap();
    let doc_id = doc.id.as_str().to_string();
    store
        .persist_pending_updates(&pending, None, 1_100)
        .await
        .unwrap();

    // The same rows count as unpushed for a cloud server, and as nothing to push without one.
    assert!(
        open_local(802, "affine-cloud")
            .await
            .pending_push_doc_ids()
            .contains(&doc_id)
    );
    let local = open_local(803, "").await;
    assert!(local.pending_push_doc_ids().is_empty());
    assert_eq!(local.loaded_doc_count(), 0);

    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

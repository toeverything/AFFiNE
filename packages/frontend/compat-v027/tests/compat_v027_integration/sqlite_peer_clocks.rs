use affine_client::session::{MAX_UNVERIFIED_REMOTE_BYTES, MAX_UNVERIFIED_REMOTE_DOCS};
use std::sync::{Arc, Mutex};

use affine_client::{
    ClientError, HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore,
    WorkspaceSession, WorkspaceSyncStatus, WsHandle,
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_store::{
    AccountScope, CanonicalOrigin,
    share_ingest::{ShareIngestRequest, SharePayloadKind, ingest_share_item_into_sqlite},
    sqlite::{naive_utc_to_millis, resolve_workspace_db_path},
};
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

const WS_URL: &str = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";
const SERVER: &str = "affine-cloud";
const DOC: &str = "page-p";

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                TABLE[((n >> (18 - 6 * i)) & 0x3F) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "affine-sqlite-session-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn sent_frames(host: &MemoryHostBridge) -> Vec<String> {
    (0..16u64)
        .filter_map(|h| host.ws_sent(WsHandle(h)))
        .flatten()
        .cloned()
        .collect()
}

/// Ack ID of the newest frame sent after `from` that contains every needle.
fn ack_id_after(host: &MemoryHostBridge, from: usize, needles: &[&str]) -> Option<u64> {
    sent_frames(host)[from..].iter().rev().find_map(|f| {
        let digits: String = f
            .strip_prefix("42")?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        needles
            .iter()
            .all(|n| f.contains(n))
            .then(|| digits.parse().ok())
            .flatten()
    })
}

fn reply(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, frame: &str, t: i64) {
    session.on_ws_text(host, WS_URL, frame, t).unwrap();
}

fn join(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, id: u64, t: i64) {
    let ok =
        format!(r#"43{id}[{{"data":{{"clientId":"c-1","success":true,"protocolVersion":1}}}}]"#);
    reply(session, host, &ok, t);
}

fn connect(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, t: i64) {
    session.connect_sync(host, WS_URL, t).unwrap();
    finish_handshake(session, host, t);
}

fn finish_handshake(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, t: i64) {
    let from = sent_frames(host).len();
    session.on_ws_open(host, WS_URL, t).unwrap();
    let open = r#"0{"sid":"e-1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;
    reply(session, host, open, t);
    reply(session, host, r#"40{"sid":"s-1"}"#, t);
    let id = ack_id_after(host, from, &["space:join-batch"]).unwrap();
    join(session, host, id, t);
}

/// Tick until `event` for `doc_id` goes out, answering a `space:join-batch` for it on the
/// way, and return the ack ID of the request.
fn next_request(
    session: &mut WorkspaceSession,
    host: &mut MemoryHostBridge,
    event: &str,
    doc_id: &str,
    t: i64,
) -> u64 {
    let from = sent_frames(host).len();
    session.on_tick(host, WS_URL, t).unwrap();
    if let Some(id) = ack_id_after(host, from, &["space:join-batch", doc_id]) {
        join(session, host, id, t);
        session.on_tick(host, WS_URL, t).unwrap();
    }
    ack_id_after(host, from, &[event, doc_id]).unwrap()
}

fn loaded(id: u64, missing: &[u8], state: &[u8], timestamp: i64) -> String {
    format!(
        r#"43{id}[{{"data":{{"missing":"{}","state":"{}","timestamp":{timestamp}}}}}]"#,
        encode_base64(missing),
        encode_base64(state)
    )
}

fn broadcast(doc_id: &str, update: &[u8], timestamp: i64) -> String {
    format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws","docId":"{doc_id}","updates":["{}"],"timestamp":{timestamp},"editor":"peer"}}]"#,
        encode_base64(update)
    )
}

fn test_scope(user_id: &str) -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: user_id.into(),
    }
}

async fn pushed_and_doc_clock(
    store: &SqliteWorkspaceStore,
    user_id: &str,
    doc_id: &str,
) -> (i64, i64) {
    let scope = test_scope(user_id);
    let pushed = store
        .storage()
        .get_scoped_pushed_clock(&scope, doc_id)
        .await
        .unwrap()
        .map_or(0, |c| naive_utc_to_millis(c.timestamp));
    let clock = store
        .storage()
        .get_doc_clock(doc_id)
        .await
        .unwrap()
        .unwrap();
    (pushed, naive_utc_to_millis(clock.timestamp))
}

/// Write a page baseline of `DOC` that the server already holds.
async fn seed_pushed_page(store: &SqliteWorkspaceStore, user_id: &str) -> PageDocSession {
    let mut page = PageDocSession::new(DOC, 7).unwrap();
    let spec = BlockSpec::Page { title: "P".into() };
    page.add_block("root", spec, None, None, 1).unwrap();
    let ts = store
        .storage()
        .push_update(DOC, page.encode_update_v1().unwrap(), 1_000)
        .await
        .unwrap();
    let scope = test_scope(user_id);
    store
        .storage()
        .set_scoped_pushed_clock(&scope, DOC, ts)
        .await
        .unwrap();
    page
}

async fn open_session(store: &SqliteWorkspaceStore, client_id: u64) -> WorkspaceSession {
    let mut session = store
        .load_workspace_session(
            "u-1",
            client_id,
            HostKind::Native,
            SERVER,
            "https://app.affine.pro",
            1_000,
        )
        .await
        .unwrap();
    LegacyDocumentPeer::bind_workspace(&mut session).unwrap();
    session
}

#[tokio::test]
async fn evicted_broadcast_for_a_doc_of_another_writer_reloads_it_from_the_server() {
    // (case, caption bytes of the peer edit, broadcasts for other documents after it)
    let cases = [
        ("over-byte-limit", 1_048_600usize, 0usize),
        ("over-doc-limit", 9, MAX_UNVERIFIED_REMOTE_DOCS),
    ];
    for (case, caption_len, other_docs) in cases {
        let dir = temp_dir(case);
        let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws")
            .await
            .unwrap();
        let mut session = open_session(&store, 11).await;
        let mut host = MemoryHostBridge::new(HostKind::Native, "inst");
        connect(&mut session, &mut host, 10);

        // The page is not on the server yet: the first load ends missing.
        assert!(
            store
                .open_or_hydrate_document(&mut session, DOC, 300)
                .await
                .is_err()
        );
        let load = next_request(&mut session, &mut host, "space:load-doc", DOC, 310);
        let not_found = format!(
            r#"43{load}[{{"error":{{"status":404,"code":"DOC_NOT_FOUND","name":"DOC_NOT_FOUND","message":"doc not found"}}}}]"#
        );
        reply(&mut session, &mut host, &not_found, 340);
        assert!(session.is_remote_doc_missing(DOC), "{case}");

        // A Share Extension writes the page into the same SQLite file, and a peer edits it.
        let db = resolve_workspace_db_path(&dir, "workspace", "local", "ws").unwrap();
        let share = ShareIngestRequest {
            share_id: "share-p".into(),
            import_attempt_id: "attempt-p".into(),
            doc_id: DOC.into(),
            kind: SharePayloadKind::Text,
            title: "Shared".into(),
            text_or_url: "baseline".into(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 22,
            now_ms: 1_000,
        };
        ingest_share_item_into_sqlite(&db, "ws", &share, &[])
            .await
            .unwrap();
        let mut peer = store.load_doc_session(DOC, 33).await.unwrap().unwrap();
        let root_id = peer.read_page_snapshot().unwrap().root.unwrap().id;
        let caption = "p".repeat(caption_len);
        let delta = peer
            .set_block_caption(&root_id, &caption, 1_002)
            .unwrap()
            .unwrap()
            .update;
        reply(
            &mut session,
            &mut host,
            &broadcast(DOC, &delta, 1_004),
            1_004,
        );
        for i in 0..other_docs {
            let frame = broadcast(&format!("other-{i}"), &delta, 1_005);
            reply(&mut session, &mut host, &frame, 1_005);
        }
        assert_eq!(session.evicted_remote_doc_count(), 1, "{case}");
        assert!(session.unhydrated_pending_delta_doc_count() <= MAX_UNVERIFIED_REMOTE_DOCS);
        assert!(session.unhydrated_pending_delta_bytes() <= MAX_UNVERIFIED_REMOTE_BYTES);

        // The flush finds the page in SQLite, and the session loads it from the server.
        store
            .flush_session_mutations(&mut session, None, 1_100)
            .await
            .unwrap();
        assert_eq!(session.evicted_remote_doc_count(), 0, "{case}");
        let reload = next_request(&mut session, &mut host, "space:load-doc", DOC, 1_200);
        let server_state = peer.encode_update_v1().unwrap();
        let server_sv = peer.encode_state_vector_v1().unwrap();
        let frame = loaded(reload, &server_state, &server_sv, 1_300);
        reply(&mut session, &mut host, &frame, 1_300);
        store
            .flush_session_mutations(&mut session, None, 1_400)
            .await
            .unwrap();

        let page = store.load_doc_session(DOC, 55).await.unwrap().unwrap();
        let root = page.read_page_snapshot().unwrap().root.unwrap();
        let read = root.props.get("prop:caption").and_then(|v| v.as_str());
        assert_eq!(read, Some(caption.as_str()), "{case}");
        for i in 0..other_docs {
            let doc_id = format!("other-{i}");
            assert!(
                store
                    .storage()
                    .get_doc_clock(&doc_id)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[tokio::test]
async fn remote_update_on_a_pushed_unopened_doc_moves_pushed_clock_without_a_load() {
    let dir = temp_dir("pushed-unopened");
    let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws")
        .await
        .unwrap();
    let mut peer = seed_pushed_page(&store, "u-1").await;
    let mut session = open_session(&store, 11).await;
    assert!(!session.has_pending_push(DOC));
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst");
    connect(&mut session, &mut host, 10);

    let delta = peer
        .set_block_caption("root", "remote", 2_000)
        .unwrap()
        .unwrap()
        .update;
    reply(
        &mut session,
        &mut host,
        &broadcast(DOC, &delta, 2_000),
        2_000,
    );
    assert!(!session.is_doc_loaded(DOC));
    store
        .flush_session_mutations(&mut session, None, 2_100)
        .await
        .unwrap();
    let (pushed, clock) = pushed_and_doc_clock(&store, "u-1", DOC).await;
    assert_eq!(pushed, clock);

    // A cold start has nothing to load or push for the page.
    let mut restarted = open_session(&store, 12).await;
    assert!(!restarted.has_pending_push(DOC));
    connect(&mut restarted, &mut host, 3_000);
    store
        .flush_session_mutations(&mut restarted, None, 3_100)
        .await
        .unwrap();
    assert_eq!(restarted.unopened_loaded_doc_count(), 0);
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_connect_requires_a_peer_and_exact_acks_advance_only_covered_rows() {
    let dir = temp_dir("acked-local");
    let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws")
        .await
        .unwrap();
    let mut editor = seed_pushed_page(&store, "user").await;
    let mut other = store.load_doc_session(DOC, 99).await.unwrap().unwrap();
    let store = Arc::new(store);
    let mut session = store
        .load_workspace_session(
            "user",
            11,
            HostKind::Native,
            SERVER,
            "https://app.affine.pro",
            10,
        )
        .await
        .unwrap();
    let transport = Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "inst")));
    let sync_host = SqliteSyncHost::new(
        store.clone(),
        transport.clone(),
        WS_URL.into(),
        tokio::runtime::Handle::current(),
    );
    assert_eq!(
        sync_host.connect(&mut session, 10),
        Err(ClientError::MissingDocumentPeer)
    );
    assert!(transport.lock().unwrap().ws_sent(WsHandle(1)).is_none());
    LegacyDocumentPeer::bind_workspace(&mut session).unwrap();
    sync_host.connect(&mut session, 10).unwrap();
    drop(sync_host);
    let mut host = Arc::try_unwrap(transport).unwrap().into_inner().unwrap();
    assert!(host.ws_sent(WsHandle(1)).is_some());
    finish_handshake(&mut session, &mut host, 10);
    assert_eq!(
        session.sync_status(),
        WorkspaceSyncStatus::Syncing { pending_updates: 0 }
    );
    // The first join completed in finish_handshake. Every later join still needs a reply.
    let mut frames_handled = 0;
    let mut first_join = true;
    for t in [20, 30, 40] {
        session.on_tick(&mut host, WS_URL, t).unwrap();
        let frames = sent_frames(&host);
        for frame in &frames[frames_handled..] {
            let Some(ack) = frame
                .strip_prefix("42")
                .and_then(|rest| rest.split_once('['))
                .and_then(|(ack, _)| ack.parse::<u64>().ok())
            else {
                continue;
            };
            if frame.contains("\"space:join-batch\"") {
                if !std::mem::take(&mut first_join) {
                    join(&mut session, &mut host, ack, t);
                }
            } else if frame.contains("\"space:load-doc-timestamps\"") {
                reply(
                    &mut session,
                    &mut host,
                    &format!(r#"43{ack}[{{"data":{{}}}}]"#),
                    t,
                );
            } else if frame.contains("\"space:load-doc\"") {
                reply(
                    &mut session,
                    &mut host,
                    &loaded(ack, &[0, 0], &[0, 0], t),
                    t,
                );
            }
        }
        frames_handled = frames.len();
    }
    assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);
    assert!(
        store
            .open_or_hydrate_document(&mut session, DOC, 100)
            .await
            .is_ok()
    );
    let load = next_request(&mut session, &mut host, "space:load-doc", DOC, 110);
    let sv = editor.encode_state_vector_v1().unwrap();
    reply(
        &mut session,
        &mut host,
        &loaded(load, &[0, 0], &sv, 120),
        120,
    );

    // Each local edit is pushed, flushed, and acknowledged. The ack can come before or after
    // the flush that writes its row.
    let mut acked_row_clock = 0;
    for (i, ack_before_flush) in [(0i64, false), (1, true)] {
        let t = 1_000 + i * 1_000;
        let edit = editor.set_block_caption("root", &format!("v{i}"), t as u64);
        let update = edit.unwrap().unwrap().update;
        assert!(session.merge_local_doc_update(DOC, &update, t).unwrap());
        let push = next_request(&mut session, &mut host, "space:push-doc-update", DOC, t);
        assert_eq!(
            session.sync_status(),
            WorkspaceSyncStatus::Syncing { pending_updates: 1 }
        );
        let ack = format!(r#"43{push}[{{"data":{{"accepted":true,"timestamp":{t}}}}}]"#);
        if ack_before_flush {
            reply(&mut session, &mut host, &ack, t + 10);
        }
        store
            .flush_session_mutations(&mut session, None, t + 20)
            .await
            .unwrap();
        if !ack_before_flush {
            reply(&mut session, &mut host, &ack, t + 30);
            store
                .flush_session_mutations(&mut session, None, t + 40)
                .await
                .unwrap();
        }
        let (pushed, clock) = pushed_and_doc_clock(&store, "user", DOC).await;
        assert_eq!(pushed, clock, "edit {i}");
        assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);
        acked_row_clock = clock;
    }

    // Another writer adds a row, then a local edit lands after it. The server holds the
    // whole in-memory state, but the content check finds the other row outside it.
    let foreign = other
        .set_block_caption("root", "other", 5_000)
        .unwrap()
        .unwrap()
        .update;
    store
        .storage()
        .push_update(DOC, &foreign, 5_000)
        .await
        .unwrap();
    let update = editor
        .set_block_caption("root", "v2", 6_000)
        .unwrap()
        .unwrap()
        .update;
    assert!(session.merge_local_doc_update(DOC, &update, 6_000).unwrap());
    let push = next_request(&mut session, &mut host, "space:push-doc-update", DOC, 6_000);
    let ack = format!(r#"43{push}[{{"data":{{"accepted":true,"timestamp":6000}}}}]"#);
    reply(&mut session, &mut host, &ack, 6_010);
    store
        .flush_session_mutations(&mut session, None, 6_020)
        .await
        .unwrap();
    let (pushed, clock) = pushed_and_doc_clock(&store, "user", DOC).await;
    assert_eq!(pushed, acked_row_clock);
    assert!(pushed < clock);

    // Once the server sends the other row back, the in-memory state holds every row.
    reply(
        &mut session,
        &mut host,
        &broadcast(DOC, &foreign, 7_000),
        7_000,
    );
    store
        .flush_session_mutations(&mut session, None, 7_100)
        .await
        .unwrap();
    let (pushed, clock) = pushed_and_doc_clock(&store, "user", DOC).await;
    assert_eq!(pushed, clock);
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

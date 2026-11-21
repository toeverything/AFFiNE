//! Deterministic integration tests for per-document `DocSyncCoordinator` protocol sequencing:
//! in-flight load deduplication, staged remote deltas, error retry, missing-doc caching,
//! coalesced 50 ms invalidation timestamp repair, root pull on join, bidirectional pull-and-push
//! across restarts, and durable permanent-delete tombstone replay.

use std::collections::BTreeSet;

use affine_client::{
    ClientError, EditorDocMode, HostKind, MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession,
    WorkspaceSyncStatus, WsHandle,
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_store::PeerSyncEvent;
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

const WS_URL: &str = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";
const REMOTE_DOC: &str = "server-only-doc";

fn encode_base64(input: &[u8]) -> String {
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

fn para(text: &str) -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: text.into(),
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("affine-doc-sync-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn open_store(dir: &std::path::Path, space_id: &str) -> SqliteWorkspaceStore {
    SqliteWorkspaceStore::open(dir, "workspace", "affine-cloud", space_id)
        .await
        .unwrap()
}

fn test_peer_key() -> String {
    affine_store::sqlite::scoped_peer_key(&affine_store::AccountScope {
        origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "u-sync-proto".into(),
    })
}

async fn open_session(store: &SqliteWorkspaceStore, client_id: u64, t: i64) -> WorkspaceSession {
    let mut session = store
        .load_workspace_session(
            "u-sync-proto",
            client_id,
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

fn sent_frames(host: &MemoryHostBridge) -> Vec<String> {
    let mut out = Vec::new();
    for h in 0..16u64 {
        if let Some(frames) = host.ws_sent(WsHandle(h)) {
            out.extend(frames.iter().cloned());
        }
    }
    out
}

fn extract_ack_id(frame: &str) -> Option<u64> {
    let rest = frame.strip_prefix("42")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn last_ack_id(frames: &[String], needles: &[&str]) -> Option<u64> {
    frames.iter().rev().find_map(|f| {
        if needles.iter().all(|n| f.contains(n)) {
            extract_ack_id(f)
        } else {
            None
        }
    })
}

fn count_event(frames: &[String], event: &str) -> usize {
    let needle = format!("\"{event}\"");
    frames.iter().filter(|f| f.contains(&needle)).count()
}

fn count_naming(frames: &[String], event: &str, doc_id: &str) -> usize {
    let ev = format!("\"{event}\"");
    let id = format!("\"docId\":\"{doc_id}\"");
    frames
        .iter()
        .filter(|f| f.contains(&ev) && f.contains(&id))
        .count()
}

fn join_ok(id: u64) -> String {
    format!(r#"43{id}[{{"data":{{"clientId":"c-1","success":true,"protocolVersion":1}}}}]"#)
}

fn loaded_reply(id: u64, missing: &[u8], state: &[u8], timestamp: i64) -> String {
    format!(
        r#"43{id}[{{"data":{{"missing":"{}","state":"{}","timestamp":{timestamp}}}}}]"#,
        encode_base64(missing),
        encode_base64(state)
    )
}

fn not_found_reply(id: u64) -> String {
    format!(
        r#"43{id}[{{"error":{{"status":404,"code":"DOC_NOT_FOUND","name":"DOC_NOT_FOUND","message":"doc not found"}}}}]"#
    )
}

fn join_room(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, t: i64) -> bool {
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
        .find(|f| f.contains("space:join-batch"))
        .and_then(|f| extract_ack_id(f))
        .unwrap();
    let events = session
        .on_ws_text(&mut *host, WS_URL, &join_ok(join_id), t + 200)
        .unwrap();
    events.iter().any(|e| matches!(e, PeerSyncEvent::Ready))
}

/// Join the room, then run the periodic flush of a host, which also starts pushing the unopened
/// subdocs that still have local changes.
async fn join_and_flush(
    store: &SqliteWorkspaceStore,
    session: &mut WorkspaceSession,
    host: &mut MemoryHostBridge,
    t: i64,
) -> bool {
    let joined = join_room(session, host, t);
    store
        .flush_session_mutations(session, None, t + 200)
        .await
        .unwrap();
    joined
}

fn pump(
    session: &mut WorkspaceSession,
    host: &mut MemoryHostBridge,
    answered: &mut BTreeSet<u64>,
    t: &mut i64,
    reply: &dyn Fn(&str, u64) -> Option<String>,
) -> usize {
    let mut count = 0;
    for _ in 0..16 {
        *t += 20;
        let _ = session.on_tick(&mut *host, WS_URL, *t);
        let frames = sent_frames(&*host);
        let mut progressed = false;
        for f in &frames {
            let Some(id) = extract_ack_id(f) else {
                continue;
            };
            if answered.contains(&id) {
                continue;
            }
            if let Some(resp) = reply(f, id) {
                answered.insert(id);
                *t += 5;
                let _ = session.on_ws_text(&mut *host, WS_URL, &resp, *t);
                progressed = true;
                count += 1;
            }
        }
        if !progressed {
            break;
        }
    }
    count
}

fn build_server_doc(doc_id: &str) -> PageDocSession {
    let mut doc = PageDocSession::new(doc_id, 888).unwrap();
    doc.add_block(
        "root",
        BlockSpec::Page {
            title: "Server Doc".into(),
        },
        None,
        None,
        500,
    )
    .unwrap();
    doc.add_block(
        "note-1",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        500,
    )
    .unwrap();
    doc.add_block("p-1", para("Server text"), Some("note-1"), None, 500)
        .unwrap();
    doc
}

struct InFlightRemoteStage {
    store: SqliteWorkspaceStore,
    session: WorkspaceSession,
    host: MemoryHostBridge,
    full: Vec<u8>,
    sv: Vec<u8>,
    load_ack: u64,
    dir: std::path::PathBuf,
}

async fn setup_in_flight_remote_stage(tag: &str) -> InFlightRemoteStage {
    let dir = temp_dir(tag);
    let store = open_store(&dir, "ws-proto").await;
    let mut session = open_session(&store, 702, 2_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-stage");
    assert!(join_and_flush(&store, &mut session, &mut host, 2_100).await);

    let err = store
        .open_or_hydrate_document(&mut session, REMOTE_DOC, 2_200)
        .await
        .err();
    assert_eq!(err, Some(ClientError::DocumentLoading(REMOTE_DOC.into())));
    assert!(session.is_doc_loading(REMOTE_DOC));

    let _ = session.on_tick(&mut host, WS_URL, 2_210).unwrap();
    let frames = sent_frames(&host);
    let join_ack = last_ack_id(&frames, &["space:join-batch", REMOTE_DOC]).unwrap();
    session
        .on_ws_text(&mut host, WS_URL, &join_ok(join_ack), 2_250)
        .unwrap();
    let _ = session.on_tick(&mut host, WS_URL, 2_260).unwrap();

    let frames = sent_frames(&host);
    let load_ack = last_ack_id(&frames, &["\"space:load-doc\"", REMOTE_DOC]).unwrap();

    let mut server_doc = build_server_doc(REMOTE_DOC);
    let sv_before = server_doc.encode_state_vector_v1().unwrap();
    server_doc
        .add_block(
            "remote-p-1",
            para("Typed by collaborator"),
            Some("note-1"),
            None,
            2_400,
        )
        .unwrap();
    let delta = server_doc.encode_diff_v1(&sv_before).unwrap();
    let full = server_doc.encode_update_v1().unwrap();
    let sv = server_doc.encode_state_vector_v1().unwrap();

    let broadcast = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-proto","docId":"{REMOTE_DOC}","updates":["{}"],"timestamp":2500,"editor":"peer-2"}}]"#,
        encode_base64(&delta)
    );
    session
        .on_ws_text(&mut host, WS_URL, &broadcast, 2_300)
        .unwrap();
    store
        .flush_session_mutations(&mut session, None, 2_350)
        .await
        .unwrap();

    assert!(
        store
            .storage()
            .get_doc_readonly(REMOTE_DOC)
            .await
            .unwrap()
            .is_none(),
        "broadcast delta before DocLoaded must never persist a partial row to SQLite"
    );
    assert!(!session.is_doc_loaded(REMOTE_DOC));
    assert!(session.is_doc_loading(REMOTE_DOC));

    InFlightRemoteStage {
        store,
        session,
        host,
        full,
        sv,
        load_ack,
        dir,
    }
}

#[tokio::test]
async fn in_flight_load_stages_broadcast_delta_until_full_baseline_arrives() {
    let stage = setup_in_flight_remote_stage("stage-k").await;
    stage.store.checkpoint().await.unwrap();
    stage.store.close().await;

    // Offline restart still reports DocumentLoading rather than a broken partial document.
    let store = open_store(&stage.dir, "ws-proto").await;
    let mut offline_session = open_session(&store, 703, 3_000).await;
    assert_eq!(
        store
            .open_or_hydrate_document(&mut offline_session, REMOTE_DOC, 3_100)
            .await
            .err(),
        Some(ClientError::DocumentLoading(REMOTE_DOC.into()))
    );
    assert!(!offline_session.is_doc_loaded(REMOTE_DOC));
    assert!(offline_session.is_doc_loading(REMOTE_DOC));
    store.close().await;

    // Online restart fetches the full document including the collaborator's paragraph.
    let store = open_store(&stage.dir, "ws-proto").await;
    let mut online_session = open_session(&store, 704, 4_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-k2");
    assert!(join_and_flush(&store, &mut online_session, &mut host, 4_100).await);
    assert_eq!(
        store
            .open_or_hydrate_document(&mut online_session, REMOTE_DOC, 4_300)
            .await
            .err(),
        Some(ClientError::DocumentLoading(REMOTE_DOC.into()))
    );

    let mut t = 4_400;
    let mut answered = BTreeSet::new();
    let full = stage.full.clone();
    let sv = stage.sv.clone();
    pump(
        &mut online_session,
        &mut host,
        &mut answered,
        &mut t,
        &|f, id| {
            if f.contains("space:join-batch") {
                Some(join_ok(id))
            } else if f.contains("\"space:load-doc\"") && f.contains(REMOTE_DOC) {
                Some(loaded_reply(id, &full, &sv, 9_000))
            } else {
                None
            }
        },
    );

    assert!(
        store
            .open_or_hydrate_document(&mut online_session, REMOTE_DOC, t + 100)
            .await
            .is_ok()
    );
    let snap = online_session.doc_snapshot(REMOTE_DOC).unwrap();
    for block_id in ["root", "note-1", "p-1", "remote-p-1"] {
        assert!(snap.block(block_id).is_some(), "missing block {block_id}");
    }
    store.close().await;
    let _ = std::fs::remove_dir_all(&stage.dir);
}

#[tokio::test]
async fn in_flight_load_deduplicates_repeated_open_requests() {
    let mut stage = setup_in_flight_remote_stage("stage-p").await;
    let n0 = count_naming(&sent_frames(&stage.host), "space:load-doc", REMOTE_DOC);
    assert_eq!(n0, 1);

    for i in 0..5 {
        let err = stage
            .store
            .open_or_hydrate_document(&mut stage.session, REMOTE_DOC, 2_400 + i * 16)
            .await
            .err();
        assert_eq!(err, Some(ClientError::DocumentLoading(REMOTE_DOC.into())));
        let _ = stage
            .session
            .on_tick(&mut stage.host, WS_URL, 2_405 + i * 16)
            .unwrap();
    }

    let n1 = count_naming(&sent_frames(&stage.host), "space:load-doc", REMOTE_DOC);
    assert_eq!(n1, 1, "in-flight load-doc must deduplicate 1 -> 1");

    // Deliver the single load-doc response and verify full hydration + offline persistence.
    stage
        .session
        .on_ws_text(
            &mut stage.host,
            WS_URL,
            &loaded_reply(stage.load_ack, &stage.full, &stage.sv, 9_000),
            2_600,
        )
        .unwrap();
    assert!(
        stage
            .store
            .open_or_hydrate_document(&mut stage.session, REMOTE_DOC, 2_700)
            .await
            .is_ok()
    );
    assert!(stage.session.is_doc_loaded(REMOTE_DOC));
    assert!(!stage.session.is_doc_loading(REMOTE_DOC));

    stage
        .store
        .flush_session_mutations(&mut stage.session, None, 2_800)
        .await
        .unwrap();
    stage.store.checkpoint().await.unwrap();
    stage.store.close().await;

    let store = open_store(&stage.dir, "ws-proto").await;
    let mut reopened = open_session(&store, 705, 5_000).await;
    assert!(
        store
            .open_or_hydrate_document(&mut reopened, REMOTE_DOC, 5_100)
            .await
            .is_ok()
    );
    let snap = reopened.doc_snapshot(REMOTE_DOC).unwrap();
    for block_id in ["root", "note-1", "p-1", "remote-p-1"] {
        assert!(snap.block(block_id).is_some(), "missing block {block_id}");
    }
    store.close().await;
    let _ = std::fs::remove_dir_all(&stage.dir);
}

#[tokio::test]
async fn load_doc_server_error_clears_in_flight_and_allows_retry() {
    let mut stage = setup_in_flight_remote_stage("stage-f").await;
    let err_reply = format!(
        r#"43{}[{{"error":{{"status":500,"code":"INTERNAL_SERVER_ERROR","name":"INTERNAL_SERVER_ERROR","message":"boom"}}}}]"#,
        stage.load_ack
    );
    let events = stage
        .session
        .on_ws_text(&mut stage.host, WS_URL, &err_reply, 2_600)
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, PeerSyncEvent::RequestFailed { .. }))
    );

    let n0 = count_naming(&sent_frames(&stage.host), "space:load-doc", REMOTE_DOC);
    assert_eq!(n0, 1);

    assert_eq!(
        stage
            .store
            .open_or_hydrate_document(&mut stage.session, REMOTE_DOC, 2_700)
            .await
            .err(),
        Some(ClientError::DocumentLoading(REMOTE_DOC.into()))
    );
    for i in 0..5 {
        let _ = stage
            .session
            .on_tick(&mut stage.host, WS_URL, 2_800 + i * 200)
            .unwrap();
    }
    let n1 = count_naming(&sent_frames(&stage.host), "space:load-doc", REMOTE_DOC);
    assert_eq!(n1, 2, "500 error must allow retry (1 -> 2)");

    stage.store.close().await;
    let _ = std::fs::remove_dir_all(&stage.dir);
}

#[tokio::test]
async fn load_doc_not_found_marks_missing_and_stops_retrying() {
    let dir = temp_dir("stage-n");
    let store = open_store(&dir, "ws-proto").await;
    let mut session = open_session(&store, 711, 2_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-n");
    assert!(join_and_flush(&store, &mut session, &mut host, 2_100).await);

    assert_eq!(
        store
            .open_or_hydrate_document(&mut session, "nowhere", 2_200)
            .await
            .err(),
        Some(ClientError::DocumentLoading("nowhere".into()))
    );

    let mut t = 2_300;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") && f.contains("nowhere") {
            Some(not_found_reply(id))
        } else {
            None
        }
    });

    assert!(session.is_remote_doc_missing("nowhere"));
    assert!(!session.is_doc_loading("nowhere"));
    let n0 = count_naming(&sent_frames(&host), "space:load-doc", "nowhere");
    assert_eq!(n0, 1);

    for i in 0..3 {
        let err = store
            .open_or_hydrate_document(&mut session, "nowhere", t + 20 * (i + 1))
            .await
            .err();
        assert_eq!(err, Some(ClientError::DocNotFound("nowhere".into())));
        let _ = session
            .on_tick(&mut host, WS_URL, t + 20 * (i + 1) + 5)
            .unwrap();
    }
    let n1 = count_naming(&sent_frames(&host), "space:load-doc", "nowhere");
    assert_eq!(n1, 1, "DOC_NOT_FOUND must cache MissingOnServer (1 -> 1)");

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn joined_pulls_root_doc_and_open_local_doc_pulls_remote_delta() {
    let dir = temp_dir("stage-l");
    let doc_a = {
        let store = open_store(&dir, "ws-proto").await;
        let mut session = open_session(&store, 721, 1_000).await;
        let (doc, pending) = session
            .create_document("Doc A", EditorDocMode::Page, None, 1_100)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_100)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;
        doc.id.as_str().to_string()
    };

    let store = open_store(&dir, "ws-proto").await;
    let mut session = open_session(&store, 722, 2_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-l");
    assert!(join_and_flush(&store, &mut session, &mut host, 2_100).await);
    for i in 0..5 {
        let _ = session.on_tick(&mut host, WS_URL, 2_110 + i * 20).unwrap();
    }

    let frames = sent_frames(&host);
    assert!(
        count_naming(&frames, "space:load-doc", "ws-proto") >= 1,
        "Joined must immediately pull the workspace root document"
    );

    let on_disk = store
        .storage()
        .get_doc_readonly(&doc_a)
        .await
        .unwrap()
        .unwrap()
        .bin;
    let mut peer = PageDocSession::new(&doc_a, 999).unwrap();
    peer.apply_remote_update_v1(&on_disk).unwrap();
    let sv_before = peer.encode_state_vector_v1().unwrap();
    peer.add_block(
        "remote-p-1",
        para("Offline collaborator edit"),
        Some("note-1"),
        None,
        1_900,
    )
    .unwrap();
    let missing = peer.encode_diff_v1(&sv_before).unwrap();
    let state = peer.encode_state_vector_v1().unwrap();

    assert!(
        store
            .open_or_hydrate_document(&mut session, &doc_a, 2_300)
            .await
            .is_ok()
    );
    let mut t = 2_400;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") && f.contains(doc_a.as_str()) {
            Some(loaded_reply(id, &missing, &state, 9_000))
        } else {
            None
        }
    });

    let frames = sent_frames(&host);
    assert!(
        frames
            .iter()
            .any(|f| f.contains("space:join-batch") && f.contains(doc_a.as_str())),
        "opening local doc online must join its room"
    );
    assert!(
        frames.iter().any(|f| {
            f.contains("\"space:load-doc\"")
                && f.contains(doc_a.as_str())
                && f.contains("\"stateVector\":\"")
        }),
        "opening local doc online must send load-doc with stateVector"
    );
    assert!(
        session
            .doc_snapshot(&doc_a)
            .unwrap()
            .block("remote-p-1")
            .is_some()
    );

    // Live broadcast after sync is applied and persisted.
    let sv2 = peer.encode_state_vector_v1().unwrap();
    peer.add_block(
        "remote-p-2",
        para("Typed live"),
        Some("note-1"),
        None,
        2_900,
    )
    .unwrap();
    let live = peer.encode_diff_v1(&sv2).unwrap();
    let live_frame = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-proto","docId":"{doc_a}","updates":["{}"],"timestamp":2950,"editor":"peer-2"}}]"#,
        encode_base64(&live)
    );
    session
        .on_ws_text(&mut host, WS_URL, &live_frame, t + 50)
        .unwrap();
    store
        .flush_session_mutations(&mut session, None, t + 100)
        .await
        .unwrap();
    store.checkpoint().await.unwrap();
    store.close().await;

    let store = open_store(&dir, "ws-proto").await;
    let mut reopened = open_session(&store, 723, 9_000).await;
    assert!(
        store
            .open_or_hydrate_document(&mut reopened, &doc_a, 9_100)
            .await
            .is_ok()
    );
    let snap = reopened.doc_snapshot(&doc_a).unwrap();
    assert!(snap.block("remote-p-1").is_some());
    assert!(snap.block("remote-p-2").is_some());
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn offline_create_and_edit_restores_pending_push_and_syncs_bidirectionally() {
    let dir = temp_dir("stage-u");
    let doc_u = {
        let store = open_store(&dir, "ws-proto").await;
        let mut session = open_session(&store, 731, 1_000).await;
        let (doc, pending) = session
            .create_document("Doc U", EditorDocMode::Page, None, 1_100)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_100)
            .await
            .unwrap();
        let id = doc.id.as_str().to_string();
        let bytes = session.doc_update_v1(&id).unwrap();
        let mut editor = PageDocSession::new(&id, 777).unwrap();
        editor.apply_remote_update_v1(&bytes).unwrap();
        let sv = editor.encode_state_vector_v1().unwrap();
        editor
            .add_block(
                "local-p-2",
                para("Typed offline"),
                Some("note-1"),
                None,
                1_200,
            )
            .unwrap();
        let diff = editor.encode_diff_v1(&sv).unwrap();
        assert!(session.merge_local_doc_update(&id, &diff, 1_250).unwrap());
        store
            .flush_session_mutations(&mut session, None, 1_300)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;
        id
    };

    // Part A: Server has never seen Doc U (responds DOC_NOT_FOUND) -> full Create push, then small diff.
    let store = open_store(&dir, "ws-proto").await;
    let mut session = open_session(&store, 732, 2_000).await;
    let pending_ids = session.pending_push_doc_ids();
    assert!(pending_ids.contains(&"ws-proto".to_string()));
    assert!(pending_ids.contains(&doc_u));
    let status = session.sync_status();
    assert!(matches!(
        status,
        WorkspaceSyncStatus::OfflineWithPending { .. }
    ));
    assert!(status.pending_count() >= 2);

    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-u");
    assert!(join_and_flush(&store, &mut session, &mut host, 2_100).await);
    assert!(
        store
            .open_or_hydrate_document(&mut session, &doc_u, 2_300)
            .await
            .is_ok()
    );

    let mut t = 2_400;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") {
            Some(not_found_reply(id))
        } else if f.contains("space:push-doc-update") {
            Some(format!(
                r#"43{id}[{{"data":{{"accepted":true,"timestamp":9100}}}}]"#
            ))
        } else {
            None
        }
    });

    let frames = sent_frames(&host);
    assert!(
        !session.is_remote_doc_missing(&doc_u),
        "local doc receiving DOC_NOT_FOUND must not be marked missing"
    );
    assert_eq!(
        count_naming(&frames, "space:push-doc-update", "ws-proto"),
        1
    );
    assert_eq!(count_naming(&frames, "space:push-doc-update", &doc_u), 1);

    // Subsequent online edit pushes only the small incremental diff.
    let bytes = session.doc_update_v1(&doc_u).unwrap();
    let mut editor = PageDocSession::new(&doc_u, 778).unwrap();
    editor.apply_remote_update_v1(&bytes).unwrap();
    let sv = editor.encode_state_vector_v1().unwrap();
    editor
        .add_block(
            "local-p-3",
            para("Typed online"),
            Some("note-1"),
            None,
            5_000,
        )
        .unwrap();
    let diff = editor.encode_diff_v1(&sv).unwrap();
    assert!(
        session
            .merge_local_doc_update(&doc_u, &diff, t + 3_000)
            .unwrap()
    );
    let mut t2 = t + 3_100;
    pump(&mut session, &mut host, &mut answered, &mut t2, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("space:push-doc-update") {
            Some(format!(
                r#"43{id}[{{"data":{{"accepted":true,"timestamp":9200}}}}]"#
            ))
        } else {
            None
        }
    });

    let push_lengths: Vec<usize> = sent_frames(&host)
        .into_iter()
        .filter(|f| {
            f.contains("\"space:push-doc-update\"") && f.contains(&format!("\"docId\":\"{doc_u}\""))
        })
        .map(|f| f.len())
        .collect();
    assert_eq!(push_lengths.len(), 2);
    assert!(
        push_lengths[1] < push_lengths[0],
        "online edit push ({}) must be smaller than initial full-doc push ({})",
        push_lengths[1],
        push_lengths[0]
    );

    // Flush advances peer_clocks.pushed_clock so restart has no stale pending pushes.
    store
        .flush_session_mutations(&mut session, None, t2 + 100)
        .await
        .unwrap();
    store.checkpoint().await.unwrap();
    store.close().await;

    let store = open_store(&dir, "ws-proto").await;
    let clean_session = open_session(&store, 733, 10_000).await;
    assert!(clean_session.pending_push_doc_ids().is_empty());

    // Part B: Server has an older version of Doc U + a server-only edit; local edits offline ->
    // DocLoaded(state) merges server edit and pushes only the offline local delta.
    let older_bytes = store
        .storage()
        .get_doc_readonly(&doc_u)
        .await
        .unwrap()
        .unwrap()
        .bin;
    let mut server_peer = PageDocSession::new(&doc_u, 991).unwrap();
    server_peer.apply_remote_update_v1(&older_bytes).unwrap();
    let server_sv_before = server_peer.encode_state_vector_v1().unwrap();
    server_peer
        .add_block(
            "server-p-4",
            para("Concurrent server edit"),
            Some("note-1"),
            None,
            10_100,
        )
        .unwrap();
    let server_missing = server_peer.encode_diff_v1(&server_sv_before).unwrap();
    let server_sv = server_peer.encode_state_vector_v1().unwrap();

    let mut offline_sess = open_session(&store, 734, 10_200).await;
    let _ = store
        .open_or_hydrate_document(&mut offline_sess, &doc_u, 10_250)
        .await
        .unwrap();
    let mut local_editor = PageDocSession::new(&doc_u, 779).unwrap();
    local_editor.apply_remote_update_v1(&older_bytes).unwrap();
    let local_sv = local_editor.encode_state_vector_v1().unwrap();
    local_editor
        .add_block(
            "local-p-4",
            para("Concurrent offline edit"),
            Some("note-1"),
            None,
            10_300,
        )
        .unwrap();
    let local_delta = local_editor.encode_diff_v1(&local_sv).unwrap();
    assert!(
        offline_sess
            .merge_local_doc_update(&doc_u, &local_delta, 10_350)
            .unwrap()
    );
    store
        .flush_session_mutations(&mut offline_sess, None, 10_400)
        .await
        .unwrap();
    store.checkpoint().await.unwrap();
    store.close().await;

    let store = open_store(&dir, "ws-proto").await;
    let mut bidir_sess = open_session(&store, 735, 11_000).await;
    assert!(bidir_sess.has_pending_push(&doc_u));
    let mut host2 = MemoryHostBridge::new(HostKind::Native, "inst-u2");
    assert!(join_and_flush(&store, &mut bidir_sess, &mut host2, 11_100).await);
    let _ = store
        .open_or_hydrate_document(&mut bidir_sess, &doc_u, 11_200)
        .await
        .unwrap();
    let mut t3 = 11_300;
    let mut answered2 = BTreeSet::new();
    pump(
        &mut bidir_sess,
        &mut host2,
        &mut answered2,
        &mut t3,
        &|f, id| {
            if f.contains("space:join-batch") {
                Some(join_ok(id))
            } else if f.contains("\"space:load-doc\"") && f.contains(doc_u.as_str()) {
                Some(loaded_reply(id, &server_missing, &server_sv, 11_500))
            } else if f.contains("space:push-doc-update") {
                Some(format!(
                    r#"43{id}[{{"data":{{"accepted":true,"timestamp":11600}}}}]"#
                ))
            } else {
                None
            }
        },
    );

    assert!(
        bidir_sess
            .doc_snapshot(&doc_u)
            .unwrap()
            .block("server-p-4")
            .is_some()
    );
    assert!(
        bidir_sess
            .doc_snapshot(&doc_u)
            .unwrap()
            .block("local-p-4")
            .is_some()
    );
    assert_eq!(
        count_naming(&sent_frames(&host2), "space:push-doc-update", &doc_u),
        1,
        "bidirectional DocLoaded(state) must push offline local delta"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn invalidation_broadcasts_coalesce_via_timestamps_without_load_doc_storm() {
    let dir = temp_dir("stage-i");
    let ids = {
        let store = open_store(&dir, "ws-proto").await;
        let mut session = open_session(&store, 741, 1_000).await;
        let mut ids = Vec::new();
        for (i, title) in ["Doc A", "Doc B", "Doc C"].iter().enumerate() {
            let (doc, pending) = session
                .create_document(title, EditorDocMode::Page, None, 1_100 + i as i64)
                .unwrap();
            store
                .persist_pending_updates(&pending, None, 1_100 + i as i64)
                .await
                .unwrap();
            ids.push(doc.id.as_str().to_string());
        }
        store.checkpoint().await.unwrap();
        store.close().await;
        ids
    };

    let store = open_store(&dir, "ws-proto").await;
    let mut session = open_session(&store, 742, 2_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-i");
    assert!(join_and_flush(&store, &mut session, &mut host, 2_100).await);
    for (i, id) in ids.iter().enumerate() {
        assert!(
            store
                .open_or_hydrate_document(&mut session, id, 2_200 + i as i64)
                .await
                .is_ok()
        );
    }

    let empty = [0u8, 0u8];
    let mut t = 2_300;
    let mut answered = BTreeSet::new();
    let answer_unchanged = |f: &str, id: u64| -> Option<String> {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") {
            Some(loaded_reply(id, &empty, &empty, 9_000))
        } else if f.contains("space:load-doc-timestamps") {
            Some(format!(r#"43{id}[{{"data":{{}}}}]"#))
        } else {
            None
        }
    };
    pump(
        &mut session,
        &mut host,
        &mut answered,
        &mut t,
        &answer_unchanged,
    );

    let load_before = count_event(&sent_frames(&host), "space:load-doc");
    let ts_before = count_event(&sent_frames(&host), "space:load-doc-timestamps");

    // 1. Burst of 10 invalidations within 45ms coalesces into 1 load-doc-timestamps, 0 load-doc.
    for i in 0..10 {
        let frame = format!(
            r#"42["space:broadcast-doc-invalidation",{{"spaceType":"workspace","spaceId":"ws-proto","timestamp":{}}}]"#,
            6_000 + i
        );
        t += 4;
        session.on_ws_text(&mut host, WS_URL, &frame, t).unwrap();
    }
    pump(
        &mut session,
        &mut host,
        &mut answered,
        &mut t,
        &answer_unchanged,
    );
    assert_eq!(
        count_event(&sent_frames(&host), "space:load-doc-timestamps") - ts_before,
        1,
        "burst within 50ms window must coalesce into one load-doc-timestamps"
    );
    assert_eq!(
        count_event(&sent_frames(&host), "space:load-doc") - load_before,
        0
    );

    // 2. Ten invalidations spaced 100ms apart with no advancing timestamps -> 10 timestamp checks, 0 extra load-doc.
    let ts_after_burst = count_event(&sent_frames(&host), "space:load-doc-timestamps");
    for i in 0..10 {
        let frame = format!(
            r#"42["space:broadcast-doc-invalidation",{{"spaceType":"workspace","spaceId":"ws-proto","timestamp":{}}}]"#,
            7_000 + i
        );
        t += 100;
        session.on_ws_text(&mut host, WS_URL, &frame, t).unwrap();
        t += 50;
        pump(
            &mut session,
            &mut host,
            &mut answered,
            &mut t,
            &answer_unchanged,
        );
    }
    assert_eq!(
        count_event(&sent_frames(&host), "space:load-doc-timestamps") - ts_after_burst,
        10,
        "each separated invalidation after 50ms must issue one load-doc-timestamps"
    );
    assert_eq!(
        count_event(&sent_frames(&host), "space:load-doc") - load_before,
        0,
        "unrelated invalidations must trigger zero extra load-doc frames"
    );

    // 3. One invalidation where only Doc B advanced (9500 > 9000) -> exactly 1 load-doc for Doc B.
    let doc_b = ids[1].clone();
    let doc_a = ids[0].clone();
    let inv_frame = r#"42["space:broadcast-doc-invalidation",{"spaceType":"workspace","spaceId":"ws-proto","timestamp":9500}]"#;
    t += 100;
    session.on_ws_text(&mut host, WS_URL, inv_frame, t).unwrap();
    t += 50;
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:load-doc-timestamps") {
            Some(format!(
                r#"43{id}[{{"data":{{"{doc_a}":9000,"{doc_b}":9500,"unrelated-doc":9900}}}}]"#
            ))
        } else if f.contains("\"space:load-doc\"") {
            Some(loaded_reply(id, &empty, &empty, 9_500))
        } else {
            None
        }
    });
    let frames_after = sent_frames(&host);
    assert_eq!(
        count_event(&frames_after, "space:load-doc") - load_before,
        1,
        "only the single open doc whose server timestamp advanced should be pulled"
    );
    assert_eq!(
        count_naming(&frames_after, "space:load-doc", &doc_b),
        2,
        "Doc B should have initial load-doc + 1 invalidation-triggered load-doc"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn offline_permanent_delete_replays_until_acked_and_clears_tombstone_on_flush() {
    let dir = temp_dir("stage-d");
    let doc_b = {
        let store = open_store(&dir, "ws-proto").await;
        let mut session = open_session(&store, 751, 1_000).await;
        let (doc, pending) = session
            .create_document("Doc B", EditorDocMode::Page, None, 1_100)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_100)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;
        doc.id.as_str().to_string()
    };

    {
        let store = open_store(&dir, "ws-proto").await;
        let mut session = open_session(&store, 752, 2_000).await;
        assert!(session.delete_document_permanently(&doc_b, 2_100).unwrap());
        store
            .flush_session_mutations(&mut session, None, 2_200)
            .await
            .unwrap();
        assert!(
            store
                .storage()
                .get_doc_readonly(&doc_b)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .storage()
                .list_pending_remote_delete_tombstones()
                .await
                .unwrap(),
            vec![doc_b.clone()]
        );
        store.checkpoint().await.unwrap();
        store.close().await;
    }

    // Round 1 (unacked): replays 1 delete-doc, tombstone remains.
    // Round 2 (acked): replays 1 delete-doc, flush clears tombstone to 0.
    // Round 3 (post-clear): replays 0 delete-doc frames.
    for (round, answer_delete, expected_deletes, expected_marks_after) in
        [(1, false, 1usize, 1usize), (2, true, 1, 0), (3, true, 0, 0)]
    {
        let store = open_store(&dir, "ws-proto").await;
        let mut session = open_session(&store, 752 + round as u64, 3_000).await;
        let mut host = MemoryHostBridge::new(HostKind::Native, "inst-d");
        assert!(join_and_flush(&store, &mut session, &mut host, 3_100).await);
        let mut t = 3_200;
        let mut answered = BTreeSet::new();
        pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
            if f.contains("space:join-batch") {
                Some(join_ok(id))
            } else if f.contains("space:delete-doc") && answer_delete {
                Some(format!(r#"43{id}[{{"data":{{"success":true}}}}]"#))
            } else {
                None
            }
        });
        assert_eq!(
            count_naming(&sent_frames(&host), "space:delete-doc", &doc_b),
            expected_deletes,
            "round {round} delete-doc frame count mismatch"
        );
        if round <= 2 {
            assert_eq!(
                store
                    .open_or_hydrate_document(&mut session, &doc_b, t + 50)
                    .await
                    .err(),
                Some(ClientError::DocNotFound(doc_b.clone()))
            );
        }
        store
            .flush_session_mutations(&mut session, None, t + 100)
            .await
            .unwrap();
        assert_eq!(
            store
                .storage()
                .list_pending_remote_delete_tombstones()
                .await
                .unwrap()
                .len(),
            expected_marks_after,
            "round {round} tombstone count after flush mismatch"
        );
        store.checkpoint().await.unwrap();
        store.close().await;
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn unacknowledged_permanent_delete_is_sent_again_without_page_edits_after_reconnect() {
    let dir = temp_dir("delete-reconnect");
    let store = open_store(&dir, "ws-proto").await;
    let mut session = open_session(&store, 761, 1_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-delete-reconnect");
    assert!(join_room(&mut session, &mut host, 1_100));
    let (doc, pending) = session
        .create_document("Local page", EditorDocMode::Page, None, 1_400)
        .unwrap();
    store
        .persist_pending_updates(&pending, None, 1_400)
        .await
        .unwrap();
    let id = doc.id.as_str().to_string();
    session.on_tick(&mut host, WS_URL, 1_500).unwrap();
    assert!(count_naming(&sent_frames(&host), "space:push-doc-update", &id) > 0);

    assert!(session.delete_document_permanently(&id, 1_600).unwrap());
    session.on_tick(&mut host, WS_URL, 1_700).unwrap();
    assert_eq!(
        count_naming(&sent_frames(&host), "space:delete-doc", &id),
        1
    );
    session
        .on_ws_error(&mut host, WS_URL, "transport gone", 1_800)
        .unwrap();

    let before = sent_frames(&host).len();
    assert!(join_room(&mut session, &mut host, 3_000));
    session.on_tick(&mut host, WS_URL, 3_300).unwrap();
    let messages: Vec<(String, String)> = sent_frames(&host)[before..]
        .iter()
        .filter(|frame| frame.contains(&format!("\"docId\":\"{id}\"")))
        .map(|frame| {
            let body: serde_json::Value =
                serde_json::from_str(&frame[frame.find('[').unwrap()..]).unwrap();
            (body[0].as_str().unwrap().to_owned(), frame.clone())
        })
        .collect();
    assert!(
        messages.iter().any(|(op, _)| op == "space:delete-doc"),
        "{messages:?}"
    );
    assert!(
        !messages.iter().any(|(op, _)| op == "space:push-doc-update"),
        "{messages:?}"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn fresh_empty_workspace_does_not_push_empty_root_on_join() {
    let dir = temp_dir("stage-empty-root");
    let store = open_store(&dir, "ws-empty").await;
    let mut session = open_session(&store, 761, 1_000).await;
    assert!(
        session.pending_push_doc_ids().is_empty(),
        "empty initialize_meta bootstrap must not mark root as dirty"
    );

    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-empty");
    assert!(join_and_flush(&store, &mut session, &mut host, 1_100).await);
    let mut t = 1_200;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("\"space:load-doc\"") {
            Some(not_found_reply(id))
        } else {
            None
        }
    });
    assert_eq!(
        count_naming(&sent_frames(&host), "space:push-doc-update", "ws-empty"),
        0,
        "fresh empty workspace must not push empty meta.pages=[] over remote root"
    );
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn offline_subdoc_and_doc_properties_auto_push_on_join_without_opening() {
    let dir = temp_dir("offline-auto-push-no-open");
    let doc_n = {
        let store = open_store(&dir, "ws-auto").await;
        let mut session = open_session(&store, 811, 1_000).await;
        let (created, pending) = session
            .create_document("Offline Doc", EditorDocMode::Page, None, 1_100)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_100)
            .await
            .unwrap();
        let id = created.id.as_str().to_string();
        let bytes = session.doc_update_v1(&id).unwrap();
        let mut editor = PageDocSession::new(&id, 777).unwrap();
        editor.apply_remote_update_v1(&bytes).unwrap();
        let sv = editor.encode_state_vector_v1().unwrap();
        editor
            .add_block(
                "local-p-2",
                para("Typed offline"),
                Some("note-1"),
                None,
                1_200,
            )
            .unwrap();
        let diff = editor.encode_diff_v1(&sv).unwrap();
        assert!(session.merge_local_doc_update(&id, &diff, 1_250).unwrap());
        session
            .set_doc_journal_date(&id, "2026-12-01", 1_260)
            .unwrap();
        store
            .flush_session_mutations(&mut session, None, 1_300)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;
        id
    };

    let store = open_store(&dir, "ws-auto").await;
    let mut session = open_session(&store, 812, 2_000).await;
    assert_eq!(session.loaded_doc_count(), 0);
    let seeded = session.pending_push_doc_ids();
    assert!(seeded.contains(&doc_n));
    assert!(seeded.contains(&"db$docProperties".to_string()));
    assert!(seeded.contains(&"ws-auto".to_string()));

    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-auto");
    assert!(join_room(&mut session, &mut host, 2_100));
    store
        .flush_session_mutations(&mut session, None, 2_250)
        .await
        .unwrap();
    assert_eq!(session.unopened_loaded_doc_count(), 1);
    let mut t = 2_300;
    let mut answered = BTreeSet::new();
    let answer = |f: &str, id: u64| -> Option<String> {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("space:load-doc-timestamps") {
            Some(format!(r#"43{id}[{{"data":{{}}}}]"#))
        } else if f.contains("\"space:load-doc\"") {
            Some(not_found_reply(id))
        } else if f.contains("space:push-doc-update") {
            Some(format!(
                r#"43{id}[{{"data":{{"accepted":true,"timestamp":9100}}}}]"#
            ))
        } else {
            None
        }
    };
    pump(&mut session, &mut host, &mut answered, &mut t, &answer);
    store
        .flush_session_mutations(&mut session, None, t + 10)
        .await
        .unwrap();

    let frames = sent_frames(&host);
    assert_eq!(count_naming(&frames, "space:push-doc-update", "ws-auto"), 1);
    assert_eq!(count_naming(&frames, "space:push-doc-update", &doc_n), 1);
    assert_eq!(
        count_naming(&frames, "space:push-doc-update", "db$ws-auto$docProperties"),
        1
    );
    assert!(
        session.pending_push_doc_ids().is_empty(),
        "unopened offline subdoc and db$docProperties must converge without opening UI"
    );
    assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);

    store.checkpoint().await.unwrap();
    store.close().await;
    let store = open_store(&dir, "ws-auto").await;
    let reopened = open_session(&store, 813, 60_000).await;
    assert!(reopened.pending_push_doc_ids().is_empty());
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn unpushed_subdocs_stay_on_disk_at_startup_and_push_in_bounded_batches_once_connected() {
    const DOCS: usize = 20;
    let dir = temp_dir("unpushed-lazy-batches");
    let store = open_store(&dir, "ws-lazy").await;
    let mut writer = open_session(&store, 870, 1_000).await;
    let mut doc_ids = Vec::new();
    for i in 0..DOCS {
        let (created, pending) = writer
            .create_document(&format!("Offline {i}"), EditorDocMode::Page, None, 1_100)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_100)
            .await
            .unwrap();
        doc_ids.push(created.id.as_str().to_string());
    }

    // A server that this workspace never synced with: every subdoc is unpushed, and none loads.
    let mut session = open_session(&store, 871, 2_000).await;
    let pending = session.pending_push_doc_ids();
    assert!(doc_ids.iter().all(|id| pending.contains(id)));
    assert_eq!(session.loaded_doc_count(), 0);
    assert_eq!(session.unopened_loaded_doc_count(), 0);
    store
        .flush_session_mutations(&mut session, None, 2_050)
        .await
        .unwrap();
    assert_eq!(
        session.unopened_loaded_doc_count(),
        0,
        "an offline session loads no subdoc"
    );

    // The periodic host flush after connecting loads the first batch, and each later flush
    // releases the acknowledged batch and loads the next one.
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-lazy");
    assert!(join_and_flush(&store, &mut session, &mut host, 2_100).await);
    let mut t = 2_400;
    let mut answered = BTreeSet::new();
    let mut rounds = 0;
    while doc_ids
        .iter()
        .any(|id| session.pending_push_doc_ids().contains(id))
    {
        rounds += 1;
        assert!(
            rounds <= 4,
            "unpushed subdocs must drain in bounded batches"
        );
        assert!(session.unopened_loaded_doc_count() <= 16);
        pump(&mut session, &mut host, &mut answered, &mut t, &|f, i| {
            if f.contains("space:join-batch") {
                Some(join_ok(i))
            } else if f.contains("space:load-doc-timestamps") {
                Some(format!(r#"43{i}[{{"data":{{}}}}]"#))
            } else if f.contains("\"space:load-doc\"") {
                Some(not_found_reply(i))
            } else if f.contains("space:push-doc-update") {
                Some(ack_push(i, 9_000))
            } else {
                None
            }
        });
        store
            .flush_session_mutations(&mut session, None, t)
            .await
            .unwrap();
    }
    assert_eq!(rounds, 2);
    assert_eq!(session.loaded_doc_count(), 0);
    assert_eq!(session.unopened_loaded_doc_count(), 0);
    let frames = sent_frames(&host);
    for id in &doc_ids {
        assert_eq!(
            count_naming(&frames, "space:push-doc-update", id),
            1,
            "{id}"
        );
    }
    assert_eq!(
        store
            .storage()
            .list_unpushed_doc_clocks(&test_peer_key())
            .await
            .unwrap(),
        Vec::<(String, i64)>::new()
    );
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn remotely_deleted_synced_subdoc_is_not_recreated_on_doc_not_found() {
    let dir = temp_dir("remotely-deleted-no-recreate");
    let doc_r = {
        let store = open_store(&dir, "ws-del-r").await;
        let mut session = open_session(&store, 820, 1_000).await;
        let (created, pending) = session
            .create_document("Synced Doc", EditorDocMode::Page, None, 1_300)
            .unwrap();
        store
            .persist_pending_updates(&pending, None, 1_300)
            .await
            .unwrap();
        let id = created.id.as_str().to_string();
        let mut host = MemoryHostBridge::new(HostKind::Native, "inst-del-r1");
        assert!(join_and_flush(&store, &mut session, &mut host, 1_360).await);
        let mut t = 1_400;
        let mut answered = BTreeSet::new();
        pump(&mut session, &mut host, &mut answered, &mut t, &|f, i| {
            if f.contains("space:join-batch") {
                Some(join_ok(i))
            } else if f.contains("space:load-doc-timestamps") {
                Some(format!(r#"43{i}[{{"data":{{}}}}]"#))
            } else if f.contains("\"space:load-doc\"") {
                Some(not_found_reply(i))
            } else if f.contains("space:push-doc-update") {
                Some(format!(
                    r#"43{i}[{{"data":{{"accepted":true,"timestamp":9000}}}}]"#
                ))
            } else {
                None
            }
        });
        assert_eq!(
            count_naming(&sent_frames(&host), "space:push-doc-update", &id),
            1
        );
        store
            .flush_session_mutations(&mut session, None, t + 10)
            .await
            .unwrap();
        assert!(session.pending_push_doc_ids().is_empty());
        assert_eq!(
            store
                .storage()
                .list_unpushed_doc_clocks(&test_peer_key())
                .await
                .unwrap(),
            Vec::<(String, i64)>::new(),
            "acknowledged rows written through `persist_pending_updates` must count as pushed"
        );
        store.checkpoint().await.unwrap();
        store.close().await;
        id
    };

    let store = open_store(&dir, "ws-del-r").await;
    let mut session = open_session(&store, 822, 5_000).await;
    assert!(session.pending_push_doc_ids().is_empty());
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-del-r2");
    assert!(join_and_flush(&store, &mut session, &mut host, 5_100).await);
    let _ = store
        .open_or_hydrate_document(&mut session, &doc_r, 5_300)
        .await
        .unwrap();
    let mut t = 5_400;
    let mut answered = BTreeSet::new();
    let empty = [0u8, 0u8];
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, i| {
        if f.contains("space:join-batch") {
            Some(join_ok(i))
        } else if f.contains("space:load-doc-timestamps") {
            Some(format!(r#"43{i}[{{"data":{{}}}}]"#))
        } else if f.contains("\"space:load-doc\"") && f.contains(&doc_r) {
            Some(not_found_reply(i))
        } else if f.contains("\"space:load-doc\"") {
            Some(loaded_reply(i, &empty, &empty, 9_000))
        } else if f.contains("space:push-doc-update") {
            Some(format!(
                r#"43{i}[{{"data":{{"accepted":true,"timestamp":9500}}}}]"#
            ))
        } else {
            None
        }
    });
    let frames = sent_frames(&host);
    assert_eq!(
        count_naming(&frames, "space:push-doc-update", &doc_r),
        0,
        "synced subdoc deleted on server must never be re-uploaded on DOC_NOT_FOUND"
    );
    assert!(session.is_remote_doc_missing(&doc_r));
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn join_loads_all_five_workspace_db_tables_and_invalidation_repairs_active_docs() {
    let dir = temp_dir("join-all-five-tables");
    let ids = {
        let store = open_store(&dir, "ws-tables").await;
        let mut session = open_session(&store, 831, 1_000).await;
        let mut ids = Vec::new();
        for (i, title) in ["Doc A", "Doc B"].iter().enumerate() {
            let (created, pending) = session
                .create_document(title, EditorDocMode::Page, None, 1_100 + i as i64)
                .unwrap();
            store
                .persist_pending_updates(&pending, None, 1_100 + i as i64)
                .await
                .unwrap();
            ids.push(created.id.as_str().to_string());
        }
        let ts = affine_store::sqlite::millis_to_naive_utc(2_000);
        for id in std::iter::once("ws-tables").chain(ids.iter().map(String::as_str)) {
            store
                .storage()
                .set_peer_pushed_clock(&test_peer_key(), id, ts)
                .await
                .unwrap();
        }
        store.checkpoint().await.unwrap();
        store.close().await;
        ids
    };

    let store = open_store(&dir, "ws-tables").await;
    let mut session = open_session(&store, 832, 3_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-tables");
    assert!(join_and_flush(&store, &mut session, &mut host, 3_100).await);
    let empty = [0u8, 0u8];
    let ts_payload = format!(
        r#"{{"ws-tables":9501,"{}":9502,"{}":9503,"db$ws-tables$folders":9504,"db$ws-tables$docProperties":9505,"elsewhere-new":9506}}"#,
        ids[0], ids[1]
    );
    let advanced = std::cell::Cell::new(false);
    let cold = build_server_doc(&ids[1]);
    let cold_bytes = cold.encode_update_v1().unwrap();
    let prior_cold = store
        .storage()
        .get_doc_readonly(&ids[1])
        .await
        .unwrap()
        .unwrap();
    let expected_cold =
        affine_store::sqlite::merge_updates(&[&prior_cold.bin, &cold_bytes]).unwrap();
    let cold_sv = cold.encode_state_vector_v1().unwrap();
    let answer = |f: &str, id: u64| -> Option<String> {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("space:load-doc-timestamps") {
            let inventory = if advanced.get() { &ts_payload } else { "{}" };
            Some(format!(r#"43{id}[{{"data":{inventory}}}]"#))
        } else if f.contains("\"space:load-doc\"") && f.contains(&ids[1]) {
            Some(loaded_reply(id, &cold_bytes, &cold_sv, 9_503))
        } else if f.contains("\"space:load-doc\"") {
            let timestamp = if advanced.get() { 9_505 } else { 9_000 };
            Some(loaded_reply(id, &empty, &empty, timestamp))
        } else {
            None
        }
    };
    let mut t = 3_300;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &answer);

    let f1 = sent_frames(&host);
    assert_eq!(count_naming(&f1, "space:load-doc", "ws-tables"), 1);
    for suffix in [
        "folders",
        "docProperties",
        "docCustomPropertyInfo",
        "pinnedCollections",
        "explorerIcon",
    ] {
        let wire = format!("db$ws-tables${suffix}");
        assert_eq!(
            count_naming(&f1, "space:load-doc", &wire),
            1,
            "join must immediately load {wire}"
        );
    }
    assert_eq!(count_naming(&f1, "space:load-doc", &ids[0]), 0);
    assert_eq!(count_naming(&f1, "space:load-doc", &ids[1]), 0);

    let _ = store
        .open_or_hydrate_document(&mut session, &ids[0], t + 10)
        .await
        .unwrap();
    pump(&mut session, &mut host, &mut answered, &mut t, &answer);
    let f2 = sent_frames(&host);
    assert_eq!(count_naming(&f2, "space:load-doc", &ids[0]), 1);

    advanced.set(true);
    t += 500;
    session
        .on_ws_text(
            &mut host,
            WS_URL,
            r#"42["space:broadcast-doc-invalidation",{"spaceType":"workspace","spaceId":"ws-tables","timestamp":9600}]"#,
            t,
        )
        .unwrap();
    for _ in 0..6 {
        t += 30;
        let _ = session.on_tick(&mut host, WS_URL, t);
        pump(&mut session, &mut host, &mut answered, &mut t, &answer);
    }
    let f3 = sent_frames(&host);
    let delta = |id: &str| {
        count_naming(&f3, "space:load-doc", id) - count_naming(&f2, "space:load-doc", id)
    };
    assert_eq!(delta("ws-tables"), 1);
    assert_eq!(delta(&ids[0]), 1);
    assert_eq!(delta(&ids[1]), 1);
    assert!(!session.is_doc_loaded(&ids[1]));
    store
        .flush_session_mutations(&mut session, None, t)
        .await
        .unwrap();
    let persisted = store
        .storage()
        .get_doc_readonly(&ids[1])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted.bin, expected_cold);
    assert_eq!(delta("db$ws-tables$folders"), 1);
    assert_eq!(delta("db$ws-tables$docProperties"), 1);
    assert_eq!(delta("elsewhere-new"), 0);
    assert!(session.doc_sync().entry("elsewhere-new").is_none());

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn server_only_doc_repeated_open_deduplicates_and_persists_offline() {
    let dir = temp_dir("server-only-dedup-offline");
    let server = build_server_doc(REMOTE_DOC);
    let full = server.encode_update_v1().unwrap();
    let sv = server.encode_state_vector_v1().unwrap();
    {
        let store = open_store(&dir, "ws-srv").await;
        let mut session = open_session(&store, 841, 1_000).await;
        let mut host = MemoryHostBridge::new(HostKind::Native, "inst-srv");
        assert!(join_and_flush(&store, &mut session, &mut host, 1_100).await);
        let mut t = 1_300;
        let mut answered = BTreeSet::new();
        let answer = |f: &str, id: u64| -> Option<String> {
            if f.contains("space:join-batch") {
                Some(join_ok(id))
            } else if f.contains("space:load-doc-timestamps") {
                Some(format!(r#"43{id}[{{"data":{{}}}}]"#))
            } else if f.contains("\"space:load-doc\"") && f.contains(REMOTE_DOC) {
                Some(loaded_reply(id, &full, &sv, 9_000))
            } else if f.contains("\"space:load-doc\"") {
                Some(not_found_reply(id))
            } else {
                None
            }
        };
        pump(&mut session, &mut host, &mut answered, &mut t, &answer);
        for _ in 0..5 {
            assert_eq!(
                store
                    .open_or_hydrate_document(&mut session, REMOTE_DOC, t)
                    .await
                    .err(),
                Some(ClientError::DocumentLoading(REMOTE_DOC.into()))
            );
            t += 16;
            let _ = session.on_tick(&mut host, WS_URL, t);
        }
        assert_eq!(
            count_naming(&sent_frames(&host), "space:join-batch", REMOTE_DOC),
            1
        );
        pump(&mut session, &mut host, &mut answered, &mut t, &answer);
        let _ = store
            .open_or_hydrate_document(&mut session, REMOTE_DOC, t + 5)
            .await
            .unwrap();
        assert!(
            session
                .doc_snapshot(REMOTE_DOC)
                .unwrap()
                .block("p-1")
                .is_some()
        );
        store
            .flush_session_mutations(&mut session, None, t + 10)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;
    }

    let store = open_store(&dir, "ws-srv").await;
    let mut session = open_session(&store, 842, 9_000).await;
    assert!(session.pending_push_doc_ids().is_empty());
    let _ = store
        .open_or_hydrate_document(&mut session, REMOTE_DOC, 9_100)
        .await
        .unwrap();
    assert!(
        session
            .doc_snapshot(REMOTE_DOC)
            .unwrap()
            .block("p-1")
            .is_some()
    );
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn live_ack_before_reconciliation_preserves_an_unacked_write_across_restart() {
    let dir = temp_dir("pushed-clock-watermark");
    let store = open_store(&dir, "ws-wm").await;
    let mut session = open_session(&store, 851, 1_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-wm");
    assert!(join_and_flush(&store, &mut session, &mut host, 1_050).await);
    let mut t = 1_100;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") {
            Some(not_found_reply(id))
        } else {
            None
        }
    });

    // Create doc at t=10_000 (push #1 in flight, NOT ACKed yet).
    let (created, pending) = session
        .create_document("Watermark Doc", EditorDocMode::Page, None, 10_000)
        .unwrap();
    let doc_id = created.id.as_str().to_string();
    let (page, metadata): (Vec<_>, Vec<_>) = pending
        .into_iter()
        .partition(|update| update.doc_id == doc_id);
    store
        .persist_pending_updates(&metadata, None, 10_000)
        .await
        .unwrap();
    let peer = test_peer_key();
    store
        .storage()
        .apply_session_mutations_atomic(
            &[],
            &[],
            &[],
            &page,
            &[affine_store::sqlite::UpdateStamp {
                event_ms: Some(10_000),
                held_by_peer: false,
                local_seq: Some(affine_store::LocalSeq(1)),
            }],
            None,
            Some(affine_store::sqlite::PeerProof {
                peer: &peer,
                held_rows: &[],
                held_doc_ids: &[],
                acked_seq_prefixes: &[],
            }),
            10_000,
        )
        .await
        .unwrap();
    let _ = session.on_tick(&mut host, WS_URL, 10_020);
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else {
            None
        }
    });
    let push1_ack = last_ack_id(&sent_frames(&host), &["\"space:push-doc-update\"", &doc_id])
        .expect("push #1 must be in flight");

    // Confirm and persist the first write while it is the whole local state.
    session
        .on_ws_text(
            &mut host,
            WS_URL,
            &format!(r#"43{push1_ack}[{{"data":{{"accepted":true,"timestamp":20001}}}}]"#),
            10_050,
        )
        .unwrap();
    store
        .flush_session_mutations(&mut session, None, 10_100)
        .await
        .unwrap();

    // Leave the second write unacknowledged on disk.
    let bytes = session.doc_update_v1(&doc_id).unwrap();
    let mut editor = PageDocSession::new(&doc_id, 852).unwrap();
    editor.apply_remote_update_v1(&bytes).unwrap();
    let sv = editor.encode_state_vector_v1().unwrap();
    editor
        .add_block(
            "p-t20",
            para("Newer edit at t=20"),
            Some("note-1"),
            None,
            20_000,
        )
        .unwrap();
    let diff2 = editor.encode_diff_v1(&sv).unwrap();
    assert!(
        session
            .merge_local_doc_update(&doc_id, &diff2, 20_000)
            .unwrap()
    );

    store
        .flush_session_mutations(&mut session, None, 20_100)
        .await
        .unwrap();
    store.checkpoint().await.unwrap();
    store.close().await;

    // Restart: doc_id must STILL be pending push because t=20_000 > pushed_clock(10_000)!
    let store = open_store(&dir, "ws-wm").await;
    let mut reopened = open_session(&store, 853, 30_000).await;
    assert!(
        reopened.pending_push_doc_ids().contains(&doc_id),
        "ACK of t=10_000 push must not swallow newer t=20_000 edit"
    );
    assert!(reopened.doc_sync().needs_reconcile_push(&doc_id));

    let scope = affine_store::AccountScope {
        origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "u-sync-proto".into(),
    };
    let watermark = || async {
        store
            .storage()
            .get_contiguous_seq_watermark(&scope, &doc_id)
            .await
            .unwrap()
            .unwrap()
    };
    let pushed_clock = || async {
        store
            .storage()
            .get_scoped_pushed_clock(&scope, &doc_id)
            .await
            .unwrap()
            .unwrap()
            .timestamp
            .and_utc()
            .timestamp_millis()
    };
    assert_eq!(watermark().await.contiguous_acked_seq, Some(1));
    assert_eq!(
        reopened
            .doc_sync()
            .entry(&doc_id)
            .unwrap()
            .abandoned_push_seq,
        Some(2)
    );

    let mut host2 = MemoryHostBridge::new(HostKind::Native, "inst-wm2");
    assert!(join_and_flush(&store, &mut reopened, &mut host2, 30_100).await);
    store
        .open_or_hydrate_document(&mut reopened, &doc_id, 30_310)
        .await
        .unwrap();

    let mut t2 = 30_320;
    let mut answered2 = BTreeSet::new();
    pump(
        &mut reopened,
        &mut host2,
        &mut answered2,
        &mut t2,
        &|frame, id| frame.contains("space:join-batch").then(|| join_ok(id)),
    );

    // Send and confirm an independent edit before answering the load request.
    let mut server = PageDocSession::new(&doc_id, 854).unwrap();
    server.apply_remote_update_v1(&bytes).unwrap();
    let sv_before_live = server.encode_state_vector_v1().unwrap();
    server
        .add_block("p-t30", para("Live edit"), Some("note-1"), None, 30_400)
        .unwrap();
    let diff3 = server.encode_diff_v1(&sv_before_live).unwrap();
    assert!(
        reopened
            .merge_local_doc_update(&doc_id, &diff3, 30_400)
            .unwrap()
    );
    reopened.on_tick(&mut host2, WS_URL, 30_410).unwrap();
    let frames = sent_frames(&host2);
    let load = last_ack_id(&frames, &["\"space:load-doc\"", &doc_id]).unwrap();
    let push3 = last_ack_id(&frames, &["\"space:push-doc-update\"", &doc_id]).unwrap();
    reopened
        .on_ws_text(&mut host2, WS_URL, &ack_push(push3, 30_420), 30_420)
        .unwrap();
    store
        .flush_session_mutations(&mut reopened, None, 30_430)
        .await
        .unwrap();
    assert!(
        server
            .read_page_snapshot()
            .unwrap()
            .block("p-t20")
            .is_none()
    );
    assert_eq!(pushed_clock().await, 10_000);
    let pending = watermark().await;
    assert_eq!(pending.contiguous_acked_seq, Some(1));
    assert!(pending.pending_commits.contains_key(&2));
    assert!(!reopened.doc_sync().is_push_acked(&doc_id, 3));

    // The full diff from the load includes the write the server never received.
    let remote_sv = server.encode_state_vector_v1().unwrap();
    reopened
        .on_ws_text(
            &mut host2,
            WS_URL,
            &loaded_reply(load, &[0, 0], &remote_sv, 30_440),
            30_440,
        )
        .unwrap();
    let frames = sent_frames(&host2);
    let push4 = last_ack_id(&frames, &["\"space:push-doc-update\"", &doc_id]).unwrap();
    assert_ne!(push4, push3);
    let pushes = pushed_updates_for(&frames, &doc_id);
    assert_eq!(pushes.len(), 2);
    server.apply_remote_update_v1(&pushes[1]).unwrap();
    assert!(
        server
            .read_page_snapshot()
            .unwrap()
            .block("p-t20")
            .is_some()
    );

    reopened
        .on_ws_text(&mut host2, WS_URL, &ack_push(push4, 30_500), 30_500)
        .unwrap();
    store
        .flush_session_mutations(&mut reopened, None, 30_510)
        .await
        .unwrap();
    let settled = watermark().await;
    assert_eq!(settled.contiguous_acked_seq, Some(4));
    assert!(settled.pending_commits.is_empty());
    assert_eq!(pushed_clock().await, 30_400);
    assert!(!reopened.has_pending_push(&doc_id));
    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn doc_level_permission_revoked_and_empty_remote_load_do_not_disrupt_space() {
    let dir = temp_dir("doc-perm-and-empty-load");
    let store = open_store(&dir, "ws-iso").await;
    let mut session = open_session(&store, 861, 1_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-iso");
    assert!(join_and_flush(&store, &mut session, &mut host, 1_050).await);
    let mut t = 1_100;
    let mut answered = BTreeSet::new();
    let empty = [0u8, 0u8];
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") {
            Some(loaded_reply(id, &empty, &empty, 5_000))
        } else {
            None
        }
    });

    // 1. LoadingRemote receiving empty `missing` must cleanly revert phase to Idle (not Synced).
    assert_eq!(
        store
            .open_or_hydrate_document(&mut session, "empty-remote-doc", 1_500)
            .await
            .err(),
        Some(ClientError::DocumentLoading("empty-remote-doc".into()))
    );
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") && f.contains("empty-remote-doc") {
            Some(loaded_reply(id, &empty, &empty, 5_100))
        } else {
            None
        }
    });
    assert!(
        !session.doc_sync().is_synced("empty-remote-doc"),
        "empty remote load must revert phase instead of marking unhydrated doc Synced"
    );

    // 2. Single-doc ACCESS_DENIED while Ready must clear only that doc without disconnecting space.
    let (healthy, pending) = session
        .create_document("Healthy Doc", EditorDocMode::Page, None, 2_000)
        .unwrap();
    store
        .persist_pending_updates(&pending, None, 2_000)
        .await
        .unwrap();
    let healthy_id = healthy.id.as_str().to_string();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("space:push-doc-update") && f.contains(&healthy_id) {
            Some(format!(
                r#"43{id}[{{"data":{{"accepted":true,"timestamp":6000}}}}]"#
            ))
        } else {
            None
        }
    });
    assert!(session.doc_sync().is_synced("ws-iso"));

    session
        .queue_doc_update("denied-doc", vec![1, 2, 3], 2_500)
        .unwrap();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("space:push-doc-update") && f.contains("denied-doc") {
            Some(format!(
                r#"43{id}[{{"error":{{"status":403,"code":"ACCESS_DENIED","name":"ACCESS_DENIED","message":"doc denied"}}}}]"#
            ))
        } else {
            None
        }
    });
    assert_eq!(
        session.document_peer().unwrap().state(),
        affine_store::PeerSyncState::Ready
    );
    assert!(
        session.doc_sync().is_synced("ws-iso"),
        "doc-level PermissionRevoked must not reset healthy docs via on_disconnected"
    );
    assert!(!session.has_pending_push("denied-doc"));

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[derive(Clone, Copy, Debug)]
enum ReconcileServerState {
    EmptyDiff,
    NonEmptyDiff,
    DocNotFound,
    /// Empty diff, then a live local edit pushed and acknowledged before the flush.
    LiveEditAfterEmptyDiff,
}

fn decode_base64(input: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => u32::from(c - b'A'),
        b'a'..=b'z' => u32::from(c - b'a') + 26,
        b'0'..=b'9' => u32::from(c - b'0') + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut out = Vec::new();
    for chunk in input.as_bytes().chunks(4) {
        let digits: Vec<u32> = chunk
            .iter()
            .filter(|&&c| c != b'=')
            .map(|&c| value(c))
            .collect();
        let triple = digits
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, d)| acc | (d << (18 - 6 * i)));
        out.extend(triple.to_be_bytes()[1..digits.len()].iter().copied());
    }
    out
}

fn pushed_updates_for(frames: &[String], doc_id: &str) -> Vec<Vec<u8>> {
    let id = format!("\"docId\":\"{doc_id}\"");
    frames
        .iter()
        .filter(|f| f.contains("\"space:push-doc-update\"") && f.contains(&id))
        .filter_map(|f| {
            let rest = &f[f.find("\"update\":\"")? + "\"update\":\"".len()..];
            Some(decode_base64(&rest[..rest.find('"')?]))
        })
        .collect()
}

fn ack_push(id: u64, timestamp: i64) -> String {
    format!(r#"43{id}[{{"data":{{"accepted":true,"timestamp":{timestamp}}}}}]"#)
}

#[tokio::test]
async fn pushed_clock_never_masks_shared_sqlite_edit_across_reconcile_and_live_edit() {
    const FROM_B: &str = "from-session-b";
    for scenario in [
        ReconcileServerState::EmptyDiff,
        ReconcileServerState::NonEmptyDiff,
        ReconcileServerState::DocNotFound,
        ReconcileServerState::LiveEditAfterEmptyDiff,
    ] {
        let dir = temp_dir(&format!("reconcile-shared-sqlite-{scenario:?}"));
        let store = open_store(&dir, "ws-shared-wm").await;

        // 1. Session A writes a subdoc offline at t=10_000 and persists it (pushed_clock = NULL).
        let mut writer_a = open_session(&store, 901, 1_000).await;
        let (summary, pending) = writer_a
            .create_document("Shared Doc", EditorDocMode::Page, None, 10_000)
            .unwrap();
        let doc_id = summary.id.as_str().to_string();
        let (base_state_vector, t10_state_vector, t10_update) = {
            let page = writer_a.active_doc_mut().unwrap();
            let base = page.encode_state_vector_v1().unwrap();
            page.add_block("p-t10", para("edit at t=10"), Some("note-1"), None, 10_000)
                .unwrap();
            let update = page.encode_update_v1().unwrap();
            store
                .persist_pending_updates(&pending, None, 10_000)
                .await
                .unwrap();
            store
                .persist_doc_update(&doc_id, &update, 10_000)
                .await
                .unwrap();
            (base, page.encode_state_vector_v1().unwrap(), update)
        };
        let clock_ms = |c: Option<affine_store::sqlite::DocClock>| {
            c.map(|c| c.timestamp.and_utc().timestamp_millis())
        };
        let a_clock_ms = clock_ms(store.storage().get_doc_clock(&doc_id).await.unwrap()).unwrap();

        // 2. Session A cold-starts and opens the subdoc, so it holds the t=10_000 state in memory.
        let mut session_a = open_session(&store, 902, 11_000).await;
        assert!(session_a.pending_push_doc_ids().contains(&doc_id));
        let _ = store
            .open_or_hydrate_document(&mut session_a, &doc_id, 11_000)
            .await
            .unwrap();

        // 3. Session B shares the SQLite file and writes an offline edit at t=20_000.
        let mut peer_b_page = store.load_doc_session(&doc_id, 903).await.unwrap().unwrap();
        let sv_before_b = peer_b_page.encode_state_vector_v1().unwrap();
        peer_b_page
            .add_block("p-t20", para(FROM_B), Some("note-1"), None, 20_000)
            .unwrap();
        let b_delta = peer_b_page.encode_diff_v1(&sv_before_b).unwrap();
        store
            .persist_doc_update(&doc_id, &b_delta, 20_000)
            .await
            .unwrap();
        let b_clock_ms = clock_ms(store.storage().get_doc_clock(&doc_id).await.unwrap()).unwrap();
        assert!(b_clock_ms > a_clock_ms, "{scenario:?}");

        // 4. Session A joins at t=30_000 and reconciles against the server state of this scenario.
        let mut host_a = MemoryHostBridge::new(HostKind::Native, "inst-shared-a");
        assert!(join_and_flush(&store, &mut session_a, &mut host_a, 30_000).await);
        let mut t = 30_100;
        let mut answered = BTreeSet::new();
        let empty = [0u8, 0u8];
        pump(
            &mut session_a,
            &mut host_a,
            &mut answered,
            &mut t,
            &|f, id| {
                if f.contains("space:join-batch") {
                    Some(join_ok(id))
                } else if f.contains("\"space:load-doc\"") && f.contains(&doc_id) {
                    Some(match scenario {
                        ReconcileServerState::EmptyDiff
                        | ReconcileServerState::LiveEditAfterEmptyDiff => {
                            loaded_reply(id, &empty, &t10_state_vector, 30_050)
                        }
                        ReconcileServerState::NonEmptyDiff => {
                            loaded_reply(id, &empty, &base_state_vector, 30_050)
                        }
                        ReconcileServerState::DocNotFound => not_found_reply(id),
                    })
                } else if f.contains("\"space:load-doc\"") {
                    Some(loaded_reply(id, &empty, &empty, 30_050))
                } else if f.contains("space:push-doc-update") {
                    Some(ack_push(id, 30_300))
                } else {
                    None
                }
            },
        );
        if let ReconcileServerState::LiveEditAfterEmptyDiff = scenario {
            let mut live = PageDocSession::new(&doc_id, 905).unwrap();
            live.apply_remote_update_v1(&t10_update).unwrap();
            let sv = live.encode_state_vector_v1().unwrap();
            live.add_block("p-t30", para("live at t=30"), Some("note-1"), None, 30_500)
                .unwrap();
            let live_delta = live.encode_diff_v1(&sv).unwrap();
            assert!(
                session_a
                    .merge_local_doc_update(&doc_id, &live_delta, 30_500)
                    .unwrap()
            );
            pump(
                &mut session_a,
                &mut host_a,
                &mut answered,
                &mut t,
                &|f, id| {
                    f.contains("space:push-doc-update")
                        .then(|| ack_push(id, 30_600))
                },
            );
        }
        let a_pushes = pushed_updates_for(&sent_frames(&host_a), &doc_id);
        match scenario {
            ReconcileServerState::EmptyDiff => assert!(a_pushes.is_empty(), "{scenario:?}"),
            ReconcileServerState::NonEmptyDiff
            | ReconcileServerState::DocNotFound
            | ReconcileServerState::LiveEditAfterEmptyDiff => {
                assert_eq!(a_pushes.len(), 1, "{scenario:?}");
                assert!(
                    !a_pushes[0]
                        .windows(FROM_B.len())
                        .any(|w| w == FROM_B.as_bytes()),
                    "{scenario:?}: session A must push only its own loaded state"
                );
            }
        }
        assert!(
            !session_a.pending_push_doc_ids().contains(&doc_id),
            "{scenario:?}: session A reconcile must clear its own pending push"
        );
        store
            .flush_session_mutations(&mut session_a, None, 30_400)
            .await
            .unwrap();

        // 5. `pushed_clock` must equal the clock that session A loaded, never a t=30_000 send or
        //    edit time, so session B's t=20_000 edit stays pending for a fresh session C.
        let pushed_ms = clock_ms(
            store
                .storage()
                .get_peer_pushed_clock(&test_peer_key(), &doc_id)
                .await
                .unwrap(),
        );
        assert_eq!(pushed_ms, Some(a_clock_ms), "{scenario:?}");
        if let ReconcileServerState::LiveEditAfterEmptyDiff = scenario {
            let doc_clock = store.storage().get_doc_clock(&doc_id).await.unwrap();
            assert!(clock_ms(doc_clock).unwrap() >= 30_500, "{scenario:?}");
        }

        let mut session_c = open_session(&store, 904, 31_000).await;
        assert!(
            session_c.pending_push_doc_ids().contains(&doc_id),
            "{scenario:?}: shared SQLite edit at t=20_000 must remain pending"
        );
        let mut host_c = MemoryHostBridge::new(HostKind::Native, "inst-shared-c");
        assert!(join_and_flush(&store, &mut session_c, &mut host_c, 31_100).await);
        let mut t_c = 31_200;
        let mut answered_c = BTreeSet::new();
        pump(
            &mut session_c,
            &mut host_c,
            &mut answered_c,
            &mut t_c,
            &|f, id| {
                if f.contains("space:join-batch") {
                    Some(join_ok(id))
                } else if f.contains("\"space:load-doc\"") && f.contains(&doc_id) {
                    Some(loaded_reply(id, &empty, &t10_state_vector, 31_150))
                } else if f.contains("\"space:load-doc\"") {
                    Some(loaded_reply(id, &empty, &empty, 31_150))
                } else if f.contains("space:push-doc-update") {
                    Some(ack_push(id, 31_300))
                } else {
                    None
                }
            },
        );
        let c_pushes = pushed_updates_for(&sent_frames(&host_c), &doc_id);
        assert!(
            c_pushes
                .iter()
                .any(|u| u.windows(FROM_B.len()).any(|w| w == FROM_B.as_bytes())),
            "{scenario:?}: session C must push session B's edit to the server"
        );
        assert!(
            !session_c.pending_push_doc_ids().contains(&doc_id),
            "{scenario:?}"
        );

        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[tokio::test]
async fn open_or_hydrate_preserves_unflushed_memory_updates_for_unopened_and_new_subdocs() {
    let dir = temp_dir("open-hydrate-unflushed-memory");
    let store = open_store(&dir, "ws-unflushed-open").await;

    // Case A: Offline unpushed subdoc persisted with edit 1; after restart, merge_local_doc_update
    // adds edit 2 before opening and without flushing; open_or_hydrate_document must show both.
    let mut s1 = open_session(&store, 911, 1_000).await;
    let (summary, pending) = s1
        .create_document("Unopened Base", EditorDocMode::Page, None, 2_000)
        .unwrap();
    let doc_a = summary.id.as_str().to_string();
    let delta2 = {
        let page = s1.active_doc_mut().unwrap();
        page.add_block(
            "p-e1",
            para("first offline edit"),
            Some("note-1"),
            None,
            2_000,
        )
        .unwrap();
        let edit1_full = page.encode_update_v1().unwrap();
        store
            .persist_pending_updates(&pending, None, 2_000)
            .await
            .unwrap();
        store
            .persist_doc_update(&doc_a, &edit1_full, 2_000)
            .await
            .unwrap();

        let sv1 = page.encode_state_vector_v1().unwrap();
        page.add_block(
            "p-e2",
            para("second in-memory edit"),
            Some("note-1"),
            None,
            3_000,
        )
        .unwrap();
        page.encode_diff_v1(&sv1).unwrap()
    };

    let mut s2 = open_session(&store, 912, 4_000).await;
    assert!(!s2.is_doc_loaded(&doc_a));
    assert!(s2.merge_local_doc_update(&doc_a, &delta2, 4_100).unwrap());
    let opened_a = store
        .open_or_hydrate_document(&mut s2, &doc_a, 4_200)
        .await
        .expect("unopened unpushed subdoc with unflushed delta must open cleanly");
    let snap_a = opened_a.read_page_snapshot().unwrap();
    let debug_a = format!("{snap_a:?}");
    assert!(
        debug_a.contains("first offline edit") && debug_a.contains("second in-memory edit"),
        "both persisted edit 1 and unflushed in-memory edit 2 must be visible: {debug_a}"
    );

    // Case B: Brand-new subdoc never flushed to SQLite, written only via merge_local_doc_update.
    let doc_b = "brand-new-memory-only-doc";
    let mut temp_page = PageDocSession::new(doc_b, 913).unwrap();
    temp_page
        .add_block(
            "root",
            BlockSpec::Page {
                title: "Memory Only Page".into(),
            },
            None,
            None,
            5_000,
        )
        .unwrap();
    temp_page
        .add_block("surface", BlockSpec::Surface, Some("root"), None, 5_001)
        .unwrap();
    temp_page
        .add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            5_002,
        )
        .unwrap();
    temp_page
        .add_block(
            "p-new",
            para("brand new unflushed body"),
            Some("note-1"),
            None,
            5_003,
        )
        .unwrap();
    let doc_b_bytes = temp_page.encode_update_v1().unwrap();

    assert!(
        s2.merge_local_doc_update(doc_b, &doc_b_bytes, 5_100)
            .unwrap()
    );
    let opened_b = store
        .open_or_hydrate_document(&mut s2, doc_b, 5_200)
        .await
        .expect("brand-new unflushed subdoc staged in memory must open without DocumentLoading");
    let snap_b = opened_b.read_page_snapshot().unwrap();
    assert_eq!(snap_b.title(), "Memory Only Page");
    let debug_b = format!("{snap_b:?}");
    assert!(
        debug_b.contains("brand new unflushed body"),
        "brand-new unflushed subdoc content must be readable: {debug_b}"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn reconcile_barrier_blocks_earlier_partial_delta_ack_from_advancing_pushed_clock() {
    let dir = temp_dir("reconcile-barrier");
    let store = open_store(&dir, "ws-reconcile-wm").await;

    // 1. Session 1 writes offline edit E1 at t=1_000 and persists (pushed_clock = NULL).
    let mut s1 = open_session(&store, 921, 500).await;
    let (summary, pending) = s1
        .create_document("Reconcile Barrier", EditorDocMode::Page, None, 1_000)
        .unwrap();
    let doc_id = summary.id.as_str().to_string();
    let (e2_delta, e2_only_sv) = {
        let page = s1.active_doc_mut().unwrap();
        page.add_block("p-e1", para("offline E1"), Some("note-1"), None, 1_000)
            .unwrap();
        let e1_full = page.encode_update_v1().unwrap();
        store
            .persist_pending_updates(&pending, None, 1_000)
            .await
            .unwrap();
        store
            .persist_doc_update(&doc_id, &e1_full, 1_000)
            .await
            .unwrap();

        let sv_after_e1 = page.encode_state_vector_v1().unwrap();
        page.add_block("p-e2", para("online E2"), Some("note-1"), None, 2_000)
            .unwrap();
        let e2_delta = page.encode_diff_v1(&sv_after_e1).unwrap();

        // Build a server state vector that has ONLY E2 (missing E1) for session 3 verification.
        let mut srv_doc = PageDocSession::new(&doc_id, 929).unwrap();
        srv_doc.apply_remote_update_v1(&e2_delta).unwrap();
        let e2_only_sv = srv_doc.encode_state_vector_v1().unwrap();
        (e2_delta, e2_only_sv)
    };

    // 2. Session 2 cold-starts (needs_reconcile_push = true), opens doc, and joins room.
    let mut s2 = open_session(&store, 922, 1_500).await;
    let _ = store
        .open_or_hydrate_document(&mut s2, &doc_id, 1_600)
        .await
        .unwrap();
    let mut host2 = MemoryHostBridge::new(HostKind::Native, "inst-reconcile-2");
    assert!(join_and_flush(&store, &mut s2, &mut host2, 1_700).await);

    // Answer join-batch only so DocLoaded for doc_id has NOT arrived yet.
    let mut t2 = 1_800;
    let mut answered2 = BTreeSet::new();
    let empty = [0u8, 0u8];
    pump(&mut s2, &mut host2, &mut answered2, &mut t2, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") && !f.contains(&doc_id) {
            Some(loaded_reply(id, &empty, &empty, 1_850))
        } else {
            None
        }
    });

    // 3. Before DocLoaded arrives, Session 2 writes partial delta E2 at t=2_000 (first queued push).
    assert!(
        s2.merge_local_doc_update(&doc_id, &e2_delta, 2_000)
            .unwrap()
    );
    let _ = s2.on_tick(&mut host2, WS_URL, 2_001);

    // 4. Now DocLoaded for doc_id arrives with an empty server baseline SV -> Session 2 dispatches
    //    reconcile diff (E1 + E2) as a later push. Server ACKs ONLY the first push (E2), NOT the
    //    reconcile push, simulating a crash before the reconcile push ACK returns.
    let acked_doc_pushes = std::cell::Cell::new(0usize);
    let mut server_empty_sv_doc = PageDocSession::new(&doc_id, 928).unwrap();
    server_empty_sv_doc
        .add_block("srv-marker", para("server base"), None, None, 1_900)
        .unwrap();
    let server_sv = server_empty_sv_doc.encode_state_vector_v1().unwrap();
    t2 = 2_005;
    pump(&mut s2, &mut host2, &mut answered2, &mut t2, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") && f.contains(&doc_id) {
            Some(loaded_reply(id, &empty, &server_sv, 2_005))
        } else if f.contains("space:push-doc-update") && f.contains(&doc_id) {
            let n = acked_doc_pushes.get();
            if n == 0 {
                acked_doc_pushes.set(1);
                Some(format!(
                    r#"43{id}[{{"data":{{"accepted":true,"timestamp":2010}}}}]"#
                ))
            } else {
                None
            }
        } else {
            None
        }
    });
    assert_eq!(acked_doc_pushes.get(), 1);
    assert!(
        count_naming(&sent_frames(&host2), "space:push-doc-update", &doc_id) >= 2,
        "session 2 must have dispatched both E2 delta push and cold-start reconcile push"
    );

    // Flush Session 2 and exit before the second (reconcile) push is ACKed.
    store
        .flush_session_mutations(&mut s2, None, 2_020)
        .await
        .unwrap();

    // 5. Session 3 restarts from the same SQLite DB: doc_id must STILL be pending push because
    //    the earlier E2 ACK was blocked by the reconcile barrier, and Session 3 must re-push E1.
    let mut s3 = open_session(&store, 923, 3_000).await;
    assert!(
        s3.pending_push_doc_ids().contains(&doc_id),
        "early E2 ACK must not advance pushed_clock past unacked reconcile diff containing E1"
    );
    let mut host3 = MemoryHostBridge::new(HostKind::Native, "inst-reconcile-3");
    assert!(join_and_flush(&store, &mut s3, &mut host3, 3_100).await);
    let mut t3 = 3_200;
    let mut answered3 = BTreeSet::new();
    pump(&mut s3, &mut host3, &mut answered3, &mut t3, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") && f.contains(&doc_id) {
            Some(loaded_reply(id, &empty, &e2_only_sv, 3_150))
        } else if f.contains("\"space:load-doc\"") {
            Some(loaded_reply(id, &empty, &empty, 3_150))
        } else if f.contains("space:push-doc-update") {
            Some(format!(
                r#"43{id}[{{"data":{{"accepted":true,"timestamp":3300}}}}]"#
            ))
        } else {
            None
        }
    });
    assert!(
        count_naming(&sent_frames(&host3), "space:push-doc-update", &doc_id) >= 1,
        "restarted session 3 must re-push offline E1 when server only has E2"
    );
    assert!(!s3.pending_push_doc_ids().contains(&doc_id));

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn broadcast_frame_isolates_corrupt_update_applies_neighbors_and_triggers_reconcile() {
    let dir = temp_dir("broadcast-inner-error-isolation");
    let store = open_store(&dir, "ws-bcast-err").await;
    let mut session = open_session(&store, 941, 1_000).await;
    let (created, pending) = session
        .create_document("Broadcast Isolation", EditorDocMode::Page, None, 1_050)
        .unwrap();
    store
        .persist_pending_updates(&pending, None, 1_050)
        .await
        .unwrap();
    let doc_id = created.id.as_str().to_string();

    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-bcast-err");
    assert!(join_and_flush(&store, &mut session, &mut host, 1_100).await);

    let empty = [0u8, 0u8];
    let mut t = 1_300;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") {
            Some(loaded_reply(id, &empty, &empty, 1_350))
        } else if f.contains("space:push-doc-update") {
            Some(format!(
                r#"43{id}[{{"data":{{"accepted":true,"timestamp":1360}}}}]"#
            ))
        } else {
            None
        }
    });
    assert!(session.doc_sync().is_synced(&doc_id));
    let remote_ts_before = session.doc_sync().entry(&doc_id).unwrap().remote_ts;
    let load_count_before = count_naming(&sent_frames(&host), "space:load-doc", &doc_id);

    // Build two valid remote updates from a peer replica plus one corrupt payload in between.
    let base_bytes = session.doc_update_v1(&doc_id).unwrap();
    let mut peer = PageDocSession::new(&doc_id, 9_999).unwrap();
    peer.apply_remote_update_v1(&base_bytes).unwrap();
    let sv0 = peer.encode_state_vector_v1().unwrap();
    peer.add_block(
        "remote-p1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "first valid update".into(),
        },
        Some("note-1"),
        None,
        1_400,
    )
    .unwrap();
    let valid_1 = peer.encode_diff_v1(&sv0).unwrap();

    let sv1 = peer.encode_state_vector_v1().unwrap();
    peer.add_block(
        "remote-p3",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "third valid update".into(),
        },
        Some("note-1"),
        None,
        1_410,
    )
    .unwrap();
    let valid_3 = peer.encode_diff_v1(&sv1).unwrap();
    let corrupt_2 = vec![0xffu8, 0xff, 0xff, 0xff, 0x01];

    let frame = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-bcast-err","docId":"{doc_id}","updates":["{}","{}","{}"],"timestamp":1500,"editor":"peer-2"}}]"#,
        encode_base64(&valid_1),
        encode_base64(&corrupt_2),
        encode_base64(&valid_3),
    );
    let err = session
        .on_ws_text(&mut host, WS_URL, &frame, 1_500)
        .expect_err("corrupt second update must still return first error");
    assert!(
        !err.to_string().is_empty(),
        "returned error must carry failure detail"
    );

    // Both update #1 and update #3 must have been applied despite corrupt update #2.
    let snap = session.doc_snapshot(&doc_id).unwrap();
    assert!(
        snap.block("remote-p1").is_some(),
        "first valid update in broadcast frame must be applied"
    );
    assert!(
        snap.block("remote-p3").is_some(),
        "third valid update after corrupt update must still be applied"
    );

    // Document must not be marked clean, must not advance remote_ts, and must enter reconcile state.
    assert_eq!(
        session.doc_sync().entry(&doc_id).unwrap().remote_ts,
        remote_ts_before,
        "failed broadcast frame must not advance remote_ts"
    );
    assert!(
        !session.doc_sync().is_synced(&doc_id),
        "doc must leave Synced after remote update apply failure"
    );
    assert!(
        !session.doc_sync().entry(&doc_id).unwrap().server_has_state,
        "doc must not be marked server_has_state after apply failure"
    );
    assert!(
        session.doc_sync().is_load_in_flight(&doc_id),
        "doc must trigger incremental reconcile load after apply failure"
    );
    let _ = session.on_tick(&mut host, WS_URL, 1_550);
    assert_eq!(
        count_naming(&sent_frames(&host), "space:load-doc", &doc_id),
        load_count_before + 1,
        "exactly one reconcile space:load-doc must be dispatched"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn loading_remote_staged_deltas_isolate_corrupt_item_register_page_and_dispatch_single_reconcile()
 {
    let dir = temp_dir("loading-remote-staged-error-isolation");
    let store = open_store(&dir, "ws-staged-err").await;
    let mut session = open_session(&store, 951, 1_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-staged-err");
    assert!(join_and_flush(&store, &mut session, &mut host, 1_100).await);

    let empty = [0u8, 0u8];
    let mut t = 1_200;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") {
            Some(loaded_reply(id, &empty, &empty, 1_250))
        } else {
            None
        }
    });

    // Build a server baseline plus staged updates [valid_a, corrupt_b, valid_c].
    let mut server = build_server_doc(REMOTE_DOC);
    let base_full = server.encode_update_v1().unwrap();
    let base_sv = server.encode_state_vector_v1().unwrap();
    server
        .add_block(
            "staged-a",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "staged valid A".into(),
            },
            Some("note-1"),
            None,
            1_300,
        )
        .unwrap();
    let valid_a = server.encode_diff_v1(&base_sv).unwrap();
    let sv_after_a = server.encode_state_vector_v1().unwrap();
    server
        .add_block(
            "staged-c",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "staged valid C".into(),
            },
            Some("note-1"),
            None,
            1_310,
        )
        .unwrap();
    let valid_c = server.encode_diff_v1(&sv_after_a).unwrap();
    let corrupt_b = vec![0xffu8, 0xff, 0xff, 0xff, 0x02];

    // Request absent remote doc -> enters LoadingRemote with 1 space:load-doc in flight.
    match store
        .open_or_hydrate_document(&mut session, REMOTE_DOC, 1_400)
        .await
    {
        Err(ClientError::DocumentLoading(_)) => {}
        other => panic!(
            "absent doc must return DocumentLoading, got {:?}",
            other.err()
        ),
    }
    let _ = session.on_tick(&mut host, WS_URL, 1_410);
    assert!(session.doc_sync().is_loading(REMOTE_DOC));
    let join_ack = last_ack_id(&sent_frames(&host), &["space:join-batch", REMOTE_DOC])
        .expect("expected space:join-batch frame for REMOTE_DOC");
    session
        .on_ws_text(&mut host, WS_URL, &join_ok(join_ack), 1_420)
        .unwrap();
    let _ = session.on_tick(&mut host, WS_URL, 1_430);

    let frames_before_loaded = sent_frames(&host);
    let load_count_before = count_naming(&frames_before_loaded, "space:load-doc", REMOTE_DOC);
    assert_eq!(load_count_before, 1);
    let load_req_id = last_ack_id(&frames_before_loaded, &["\"space:load-doc\"", REMOTE_DOC])
        .expect("expected in-flight space:load-doc frame for REMOTE_DOC");

    // Stage [valid_a, corrupt_b, valid_c] while LoadingRemote.
    let bcast_frame = format!(
        r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws-staged-err","docId":"{REMOTE_DOC}","updates":["{}","{}","{}"],"timestamp":1450,"editor":"peer-2"}}]"#,
        encode_base64(&valid_a),
        encode_base64(&corrupt_b),
        encode_base64(&valid_c),
    );
    session
        .on_ws_text(&mut host, WS_URL, &bcast_frame, 1_450)
        .expect("staging during LoadingRemote must not fail");

    // Deliver DocLoaded baseline -> replays staged deltas, isolates corrupt_b, registers page,
    // returns first error, and dispatches exactly 1 follow-up reconcile space:load-doc.
    let loaded_frame = loaded_reply(load_req_id, &base_full, &base_sv, 1_500);
    let replay_err = session
        .on_ws_text(&mut host, WS_URL, &loaded_frame, 1_500)
        .expect_err("corrupt staged delta must return first error");
    assert!(!replay_err.to_string().is_empty());

    let snap = session
        .doc_snapshot(REMOTE_DOC)
        .expect("hydrated page must still be registered when a staged delta is corrupt");
    assert!(
        snap.block("staged-a").is_some(),
        "valid staged delta A before corrupt B must be readable"
    );
    assert!(
        snap.block("staged-c").is_some(),
        "valid staged delta C after corrupt B must be readable"
    );
    assert!(
        !session.doc_sync().is_synced(REMOTE_DOC),
        "doc must not remain Synced after staged delta apply failure"
    );
    assert!(
        !session
            .doc_sync()
            .entry(REMOTE_DOC)
            .unwrap()
            .server_has_state,
        "doc must not be marked server_has_state after staged delta apply failure"
    );
    assert!(session.doc_sync().is_load_in_flight(REMOTE_DOC));
    let _ = session.on_tick(&mut host, WS_URL, 1_550);
    assert_eq!(
        count_naming(&sent_frames(&host), "space:load-doc", REMOTE_DOC),
        load_count_before + 1,
        "exactly one follow-up reconcile space:load-doc must be dispatched"
    );

    store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn joined_syncs_userdata_settings_and_integration_refs_and_handles_missing_tables() {
    use affine_store::workspace_db::{SettingsRow, UserdataTableName, WorkspaceDb};
    use serde_json::json;

    const WS: &str = "ws-userdata-sync";
    let dir = temp_dir("userdata-sync");
    let store = open_store(&dir, WS).await;
    let mut session = open_session(&store, 811, 1_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-userdata");

    let wire_settings = format!("userdata$u-sync-proto${WS}$settings");
    let wire_refs = format!("userdata$u-sync-proto${WS}$docIntegrationRef");
    let local_settings = UserdataTableName::Settings.local_doc_id("u-sync-proto");
    let local_refs = UserdataTableName::DocIntegrationRef.local_doc_id("u-sync-proto");

    let mut server_db = WorkspaceDb::new(WS, "u-sync-proto", 999);
    let server_settings_bin = server_db
        .upsert_userdata_row(
            UserdataTableName::Settings,
            &SettingsRow {
                key: "editor:template-docs".into(),
                value: json!({"enable": true, "page": "tpl-cloud"}),
            },
        )
        .unwrap();
    let server_settings_sv = server_db
        .userdata_table(UserdataTableName::Settings)
        .unwrap()
        .encode_state_vector_v1()
        .unwrap();

    assert!(join_and_flush(&store, &mut session, &mut host, 1_100).await);
    let mut t = 1_400;
    let mut answered = BTreeSet::new();
    pump(&mut session, &mut host, &mut answered, &mut t, &|f, id| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") && f.contains(&wire_settings) {
            Some(loaded_reply(
                id,
                &server_settings_bin,
                &server_settings_sv,
                1_500,
            ))
        } else if f.contains("\"space:load-doc\"") {
            Some(not_found_reply(id))
        } else {
            None
        }
    });

    let frames = sent_frames(&host);
    assert_eq!(
        count_naming(&frames, "space:load-doc", &wire_settings),
        1,
        "join must issue space:load-doc for Settings table"
    );
    assert_eq!(
        count_naming(&frames, "space:load-doc", &wire_refs),
        1,
        "join must issue space:load-doc for DocIntegrationRef table"
    );
    assert!(
        session.doc_sync().is_synced(&local_settings),
        "Settings must transition to Synced after server reply"
    );
    assert!(
        session.doc_sync().is_missing_on_server(&local_refs),
        "absent remote DocIntegrationRef must cache MissingOnServer cleanly without error"
    );

    store
        .flush_session_mutations(&mut session, None, 1_600)
        .await
        .unwrap();
    store.close().await;

    // Cold reopen and reconnect: persisted Settings must reload and send diff with stateVector.
    let cold_store = open_store(&dir, WS).await;
    let mut cold_session = open_session(&cold_store, 812, 2_000).await;
    {
        let dir_guard = cold_session.directory().lock_directory();
        let settings = dir_guard
            .db()
            .userdata_table(UserdataTableName::Settings)
            .expect("synced Settings must survive cold reopen");
        assert_eq!(
            settings
                .get_row::<SettingsRow>("editor:template-docs")
                .unwrap()
                .unwrap()
                .value,
            json!({"enable": true, "page": "tpl-cloud"})
        );
    }

    let mut host2 = MemoryHostBridge::new(HostKind::Native, "inst-userdata-2");
    assert!(join_and_flush(&cold_store, &mut cold_session, &mut host2, 2_100).await);
    let mut t2 = 2_400;
    let mut answered2 = BTreeSet::new();
    pump(
        &mut cold_session,
        &mut host2,
        &mut answered2,
        &mut t2,
        &|f, id| {
            if f.contains("space:join-batch") {
                Some(join_ok(id))
            } else {
                None
            }
        },
    );
    let reconnect_frames = sent_frames(&host2);
    assert!(
        reconnect_frames.iter().any(|f| {
            f.contains("\"space:load-doc\"")
                && f.contains(&wire_settings)
                && f.contains("\"stateVector\"")
        }),
        "reconnecting with persisted Settings must send diff with stateVector"
    );
    assert!(
        reconnect_frames
            .iter()
            .any(|f| f.contains("\"space:load-doc\"") && f.contains(&wire_refs)),
        "reconnecting must also request DocIntegrationRef"
    );

    cold_store.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn denied_load_can_rejoin_when_inventory_restores_access() {
    let store = SqliteWorkspaceStore::open_in_memory("ws-iso")
        .await
        .unwrap();
    let mut session = open_session(&store, 861, 1_000).await;
    let mut host = MemoryHostBridge::new(HostKind::Native, "inst-iso");
    assert!(join_and_flush(&store, &mut session, &mut host, 1_050).await);
    let mut t = 1_300;
    let mut answered = BTreeSet::new();
    let healthy = |f: &str, id: u64| {
        if f.contains("space:join-batch") {
            Some(join_ok(id))
        } else if f.contains("\"space:load-doc\"") {
            Some(loaded_reply(id, &[0, 0], &[0, 0], 5_000))
        } else if f.contains("space:load-doc-timestamps") {
            Some(format!(r#"43{id}[{{"data":{{"guard-page":5000}}}}]"#))
        } else {
            None
        }
    };
    pump(&mut session, &mut host, &mut answered, &mut t, &healthy);
    let page = "guard-page";
    let _ = store.open_or_hydrate_document(&mut session, page, t).await;
    session.on_tick(&mut host, WS_URL, t + 1).unwrap();
    let id = last_ack_id(&sent_frames(&host), &["space:join-batch", page]).unwrap();
    answered.insert(id);
    let refusal = format!(
        r#"43{id}[{{"error":{{"name":"DOC_ACTION_DENIED","status":403,"message":"access revoked","data":{{"action":"read","spaceId":"ws-iso","docId":"guard-page"}}}}}}]"#
    );
    let events = session
        .on_ws_text(&mut host, WS_URL, &refusal, t + 2)
        .unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        PeerSyncEvent::RequestFailed {
            operation: affine_store::PeerOperation::Load,
            address: Some(address),
            ..
        } if Some(address.clone()) == session.doc_address(page)
    )));
    assert!(session.catalog_invalidation().documents.contains(page));
    store
        .flush_session_mutations(&mut session, None, t + 3)
        .await
        .unwrap();
    assert!(session.catalog_invalidation().documents.is_empty());
    session.reset_sync(&[], t + 4).unwrap();
    pump(&mut session, &mut host, &mut answered, &mut t, &healthy);
    let _ = store
        .open_or_hydrate_document(&mut session, page, t + 5)
        .await;
    session.on_tick(&mut host, WS_URL, t + 6).unwrap();
    let frames = sent_frames(&host);
    let joins = frames
        .iter()
        .filter(|f| f.contains("space:join-batch") && f.contains(page))
        .count();
    assert_eq!(joins, 2);
}

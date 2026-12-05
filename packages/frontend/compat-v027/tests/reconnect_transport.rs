#![cfg(not(target_family = "wasm"))]

use affine_client::{
    ClientError, ClientResult, EditorDocMode, HostBridge, HostKind, WorkspaceSession, WsHandle,
};
use affine_compat_v027::{
    peer::LegacyDocumentPeer,
    sync::{SPACE_JOIN_BATCH, SPACE_LOAD_DOC, SPACE_PUSH_DOC_UPDATE},
};
use affine_store::{LocalSeq, PeerSyncEvent, PeerSyncState};
use std::collections::BTreeMap;

const TEST_WS_URL: &str = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";

struct FailingWsHost {
    next_ws: u64,
    fail_on_send_call: Option<usize>,
    send_calls: usize,
    sent_by_handle: BTreeMap<WsHandle, Vec<String>>,
    closed_handles: Vec<WsHandle>,
    opened_tokens: Vec<Option<String>>,
}

impl FailingWsHost {
    fn new() -> Self {
        Self {
            next_ws: 1,
            fail_on_send_call: None,
            send_calls: 0,
            sent_by_handle: BTreeMap::new(),
            closed_handles: Vec::new(),
            opened_tokens: Vec::new(),
        }
    }
}

impl HostBridge for FailingWsHost {
    fn host_kind(&self) -> HostKind {
        HostKind::Native
    }

    fn ws_connect(&mut self, _url: &str, headers: &[(String, String)]) -> ClientResult<WsHandle> {
        self.opened_tokens.push(
            headers
                .iter()
                .find(|(name, _)| name == "authorization")
                .map(|(_, value)| value.clone()),
        );
        let h = WsHandle(self.next_ws);
        self.next_ws += 1;
        self.sent_by_handle.insert(h, Vec::new());
        Ok(h)
    }

    fn ws_send(&mut self, handle: WsHandle, text: &str) -> ClientResult<()> {
        self.send_calls += 1;
        if self.fail_on_send_call == Some(self.send_calls) {
            return Err(ClientError::Host("simulated ws_send failure".into()));
        }
        self.sent_by_handle
            .entry(handle)
            .or_default()
            .push(text.to_string());
        Ok(())
    }

    fn ws_send_binary(&mut self, _handle: WsHandle, _bytes: &[u8]) -> ClientResult<()> {
        Err(ClientError::Host("unexpected binary frame".into()))
    }

    fn ws_close(&mut self, handle: WsHandle) -> ClientResult<()> {
        self.closed_handles.push(handle);
        Ok(())
    }

    fn read_credential(&self, _key: &str) -> ClientResult<Option<String>> {
        Ok(None)
    }

    fn installation_id(&self) -> String {
        "inst-test".into()
    }

    fn kv_get(&self, _key: &str) -> Option<String> {
        None
    }

    fn kv_set(&mut self, _key: &str, _value: &str) {}

    fn kv_remove(&mut self, _key: &str) {}

    fn announce_accessibility(&mut self, _message: &str) {}
}

fn extract_ack_id(frame: &str) -> Option<u64> {
    frame.strip_prefix("42")?.split('[').next()?.parse().ok()
}

fn complete_handshake(
    session: &mut WorkspaceSession,
    host: &mut FailingWsHost,
    handle: WsHandle,
    t: i64,
) -> ClientResult<Vec<PeerSyncEvent>> {
    session.on_ws_open(host, TEST_WS_URL, t + 10)?;
    session.on_ws_text(
        host,
        TEST_WS_URL,
        r#"0{"sid":"eio","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
        t + 20,
    )?;
    session.on_ws_text(host, TEST_WS_URL, r#"40{"sid":"sio"}"#, t + 30)?;
    let join_frame = host
        .sent_by_handle
        .get(&handle)
        .and_then(|frames| frames.iter().rev().find(|f| f.contains(SPACE_JOIN_BATCH)))
        .cloned()
        .expect("join frame sent on handle");
    let ack = extract_ack_id(&join_frame).expect("join ack id");
    session.on_ws_text(
        host,
        TEST_WS_URL,
        &format!(r#"43{ack}[{{"data":{{"clientId":"c","success":true,"protocolVersion":1}}}}]"#),
        t + 40,
    )
}

#[test]
fn outbound_ws_send_failure_first_and_mid_batch_reconnects_cleanly_without_stale_leak() {
    // Test both failing on the 1st post-join outbound frame (fail_offset = 1) and failing on
    // the 2nd post-join outbound frame (fail_offset = 2) inside a multi-frame batch.
    for fail_offset in [1usize, 2usize] {
        let mut host = FailingWsHost::new();
        let mut session = WorkspaceSession::new(
            "ws-out",
            "u-1",
            11,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            1_000,
        )
        .unwrap();
        LegacyDocumentPeer::bind_workspace(&mut session).unwrap();
        let (doc, _) = session
            .create_document("Sync Target", EditorDocMode::Page, None, 1_050)
            .unwrap();
        let doc_id = doc.id.as_str().to_string();

        session.connect_sync(&mut host, TEST_WS_URL, 1_100).unwrap();
        let h1 = WsHandle(1);
        // Complete EIO/SIO handshake up to join ACK, then inject ws_send failure on the
        // exact post-join frame offset where both offline pushes and load-doc frames flush.
        session.on_ws_open(&mut host, TEST_WS_URL, 1_110).unwrap();
        session
            .on_ws_text(
                &mut host,
                TEST_WS_URL,
                r#"0{"sid":"e1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
                1_120,
            )
            .unwrap();
        session
            .on_ws_text(&mut host, TEST_WS_URL, r#"40{"sid":"s1"}"#, 1_130)
            .unwrap();
        let join_ack = host.sent_by_handle[&h1]
            .iter()
            .rev()
            .find(|f| f.contains(SPACE_JOIN_BATCH))
            .and_then(|f| extract_ack_id(f))
            .unwrap();

        host.fail_on_send_call = Some(host.send_calls + fail_offset);
        let err = session
            .on_ws_text(
                &mut host,
                TEST_WS_URL,
                &format!(
                    r#"43{join_ack}[{{"data":{{"clientId":"c1","success":true,"protocolVersion":1}}}}]"#
                ),
                1_140,
            )
            .unwrap_err();
        assert!(err.to_string().contains("simulated ws_send failure"));
        assert!(
            matches!(
                session.document_peer().unwrap().state(),
                PeerSyncState::ReconnectScheduled { .. }
            ),
            "ws_send failure at offset {fail_offset} must transition to ReconnectScheduled"
        );
        assert!(
            host.closed_handles.contains(&h1),
            "failed connection handle must be closed"
        );
        let sends = host.send_calls;
        session.on_tick(&mut host, TEST_WS_URL, 1_141).unwrap();
        assert_eq!(
            host.send_calls, sends,
            "no stale outbound frames may remain"
        );

        // Reconnect on connection #2 without further send errors.
        host.fail_on_send_call = None;
        let PeerSyncState::ReconnectScheduled { next_attempt_at_ms } =
            session.document_peer().unwrap().state()
        else {
            panic!("expected ReconnectScheduled");
        };
        session
            .on_tick(&mut host, TEST_WS_URL, next_attempt_at_ms)
            .unwrap();
        let h2 = WsHandle(2);
        let h2_before_join = host.sent_by_handle[&h2].clone();
        assert!(
            !h2_before_join
                .iter()
                .any(|f| f.contains(SPACE_PUSH_DOC_UPDATE) || f.contains(SPACE_LOAD_DOC)),
            "stale frames from connection #1 must never leak onto connection #2"
        );

        complete_handshake(&mut session, &mut host, h2, next_attempt_at_ms + 10).unwrap();
        let h2_frames = host.sent_by_handle[&h2].clone();
        assert!(
            h2_frames
                .iter()
                .any(|f| f.contains(SPACE_PUSH_DOC_UPDATE) && f.contains(&doc_id)),
            "reconnected session must replay push for {doc_id} (offset {fail_offset})"
        );
        assert!(
            h2_frames
                .iter()
                .any(|f| f.contains(SPACE_LOAD_DOC) && f.contains("\"ws-out\"")),
            "reconnected session must rebuild root load-doc (offset {fail_offset})"
        );
        let subdoc_join_ack = h2_frames
            .iter()
            .rev()
            .find(|f| f.contains(SPACE_JOIN_BATCH) && f.contains(&doc_id))
            .and_then(|f| extract_ack_id(f))
            .expect("reconnected session must rebuild space:join-batch for subdoc");
        session
            .on_ws_text(
                &mut host,
                TEST_WS_URL,
                &format!(
                    r#"43{subdoc_join_ack}[{{"data":{{"clientId":"c2","success":true,"protocolVersion":1}}}}]"#
                ),
                next_attempt_at_ms + 60,
            )
            .unwrap();
        assert!(
            host.sent_by_handle[&h2]
                .iter()
                .any(|f| f.contains(SPACE_LOAD_DOC) && f.contains(&doc_id)),
            "reconnected session must rebuild subdoc load-doc after join ACK for {doc_id} (offset {fail_offset})"
        );
    }
}

fn native_cloud_session() -> WorkspaceSession {
    let mut session = WorkspaceSession::new(
        "ws-auth-lifecycle",
        "account",
        7,
        HostKind::Native,
        "affine-cloud",
        "https://app.affine.pro",
        100,
    )
    .unwrap();
    LegacyDocumentPeer::bind_workspace(&mut session).unwrap();
    session
}

fn retry_at(session: &WorkspaceSession) -> i64 {
    match session.document_peer().unwrap().state() {
        PeerSyncState::ReconnectScheduled { next_attempt_at_ms } => next_attempt_at_ms,
        state => panic!("expected reconnect timer, got {state:?}"),
    }
}

#[test]
fn reconnect_uses_new_credentials_and_signout_cancels_backoff() {
    let mut host = FailingWsHost::new();
    let mut session = native_cloud_session();
    session
        .refresh_sync_credentials(&mut host, TEST_WS_URL, Some("old".into()), 100)
        .unwrap();
    session.connect_sync(&mut host, TEST_WS_URL, 101).unwrap();
    complete_handshake(&mut session, &mut host, WsHandle(1), 102).unwrap();
    session
        .on_ws_error(&mut host, TEST_WS_URL, "transport gone", 150)
        .unwrap();
    let retry = retry_at(&session);
    session
        .refresh_sync_credentials(&mut host, TEST_WS_URL, Some("new".into()), 151)
        .unwrap();
    let foreign = "wss://other.example/socket.io/";
    assert_eq!(
        session.on_tick(&mut host, foreign, retry),
        Err(ClientError::SyncOriginMismatch)
    );
    assert_eq!(host.next_ws, 2);
    session.on_tick(&mut host, TEST_WS_URL, retry).unwrap();
    assert_eq!(
        host.opened_tokens,
        [Some("Bearer old".into()), Some("Bearer new".into())]
    );
    complete_handshake(&mut session, &mut host, WsHandle(2), retry + 1).unwrap();
    session
        .on_ws_error(&mut host, TEST_WS_URL, "transport gone", retry + 100)
        .unwrap();
    let retry = retry_at(&session);
    session
        .sign_out_sync(&mut host, TEST_WS_URL, retry - 1)
        .unwrap();
    session
        .on_ws_error(&mut host, TEST_WS_URL, "late close", retry)
        .unwrap();
    session.on_tick(&mut host, TEST_WS_URL, retry + 1).unwrap();
    assert_eq!(host.next_ws, 3);
    assert_eq!(
        session.document_peer().unwrap().state(),
        PeerSyncState::Offline
    );
    assert!(matches!(
        session.connect_sync(&mut host, TEST_WS_URL, retry + 2),
        Err(ClientError::Remote(
            affine_client::remote::RemoteError::SessionExpired
        ))
    ));
    assert_eq!(host.next_ws, 3);
}

#[test]
fn same_account_reauth_resumes_after_401_and_acks_the_pending_write() {
    let mut host = FailingWsHost::new();
    let mut session = native_cloud_session();
    session
        .refresh_sync_credentials(&mut host, TEST_WS_URL, Some("expired".into()), 100)
        .unwrap();
    session.connect_sync(&mut host, TEST_WS_URL, 101).unwrap();
    complete_handshake(&mut session, &mut host, WsHandle(1), 102).unwrap();
    session
        .create_document("Queued", EditorDocMode::Page, None, 150)
        .unwrap();
    session.on_tick(&mut host, TEST_WS_URL, 151).unwrap();
    let find_push = |host: &FailingWsHost, handle| {
        host.sent_by_handle[&handle]
            .iter()
            .find(|frame| {
                frame.contains(SPACE_PUSH_DOC_UPDATE)
                    && frame.contains(r#""docId":"ws-auth-lifecycle""#)
            })
            .and_then(|frame| extract_ack_id(frame))
            .unwrap()
    };
    let seq = LocalSeq(
        session
            .doc_sync()
            .entry("ws-auth-lifecycle")
            .unwrap()
            .last_push_seq
            .unwrap(),
    );
    let push = find_push(&host, WsHandle(1));
    let events = session.on_ws_text(&mut host, TEST_WS_URL,
        &format!(r#"43{push}[{{"error":{{"status":401,"name":"UNAUTHORIZED","message":"expired"}}}}]"#),
        152,
    ).unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PeerSyncEvent::AuthRequired { .. }))
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, PeerSyncEvent::Committed { .. }))
    );
    assert!(session.has_pending_push("ws-auth-lifecycle"));
    assert_eq!(
        session.document_peer().unwrap().state(),
        PeerSyncState::AuthRequired
    );
    session
        .refresh_sync_credentials(&mut host, TEST_WS_URL, Some("fresh".into()), 153)
        .unwrap();
    assert_eq!(
        host.opened_tokens.last(),
        Some(&Some("Bearer fresh".into()))
    );
    complete_handshake(&mut session, &mut host, WsHandle(2), 154).unwrap();
    let retried = find_push(&host, WsHandle(2));
    assert_ne!(retried, push);
    let events = session
        .on_ws_text(
            &mut host,
            TEST_WS_URL,
            &format!(r#"43{retried}[{{"data":{{"accepted":true,"timestamp":200}}}}]"#),
            200,
        )
        .unwrap();
    let address = session.doc_address("ws-auth-lifecycle").unwrap();
    assert!(events.iter().any(|event| matches!(event,
        PeerSyncEvent::Committed { receipt, .. } if receipt.address == address && receipt.seq == seq
    )));
    assert!(!session.has_pending_push("ws-auth-lifecycle"));
}

#[test]
fn sync_status_counts_one_delete_until_the_replayed_ack() {
    use affine_client::WorkspaceSyncStatus;

    let mut host = FailingWsHost::new();
    let mut session = native_cloud_session();
    session.connect_sync(&mut host, TEST_WS_URL, 101).unwrap();
    complete_handshake(&mut session, &mut host, WsHandle(1), 102).unwrap();
    let (doc, _) = session
        .create_document("To delete", EditorDocMode::Page, None, 150)
        .unwrap();
    session.on_tick(&mut host, TEST_WS_URL, 151).unwrap();
    let complete_pushes = |session: &mut WorkspaceSession, host: &mut FailingWsHost, time| {
        let pushes: Vec<_> = std::mem::take(host.sent_by_handle.get_mut(&WsHandle(1)).unwrap())
            .iter()
            .filter(|frame| frame.contains(SPACE_PUSH_DOC_UPDATE))
            .filter_map(|frame| extract_ack_id(frame))
            .collect();
        assert!(!pushes.is_empty());
        for id in pushes {
            session
                .on_ws_text(
                    host,
                    TEST_WS_URL,
                    &format!(r#"43{id}[{{"data":{{"accepted":true,"timestamp":{time}}}}}]"#),
                    time,
                )
                .unwrap();
        }
    };
    complete_pushes(&mut session, &mut host, 152);
    assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);

    let doc_id = doc.id.as_str();
    assert!(session.delete_document_permanently(doc_id, 160).unwrap());
    session.on_tick(&mut host, TEST_WS_URL, 161).unwrap();
    let pending_delete = |host: &FailingWsHost, handle| {
        host.sent_by_handle[&handle]
            .iter()
            .find(|frame| frame.contains("space:delete-doc") && frame.contains(doc_id))
            .and_then(|frame| extract_ack_id(frame))
            .unwrap()
    };
    let first = pending_delete(&host, WsHandle(1));
    complete_pushes(&mut session, &mut host, 162);
    assert_eq!(
        session.sync_status(),
        WorkspaceSyncStatus::Syncing { pending_updates: 1 }
    );
    session
        .on_ws_error(&mut host, TEST_WS_URL, "disconnected", 170)
        .unwrap();
    let retry = retry_at(&session);
    assert_eq!(
        session.sync_status(),
        WorkspaceSyncStatus::ReconnectScheduled {
            next_attempt_at_ms: retry,
            pending_updates: 1,
        }
    );
    session.on_tick(&mut host, TEST_WS_URL, retry).unwrap();
    complete_handshake(&mut session, &mut host, WsHandle(2), retry + 1).unwrap();
    let replayed = pending_delete(&host, WsHandle(2));
    assert_ne!(first, replayed);
    assert_eq!(
        session.sync_status(),
        WorkspaceSyncStatus::Syncing { pending_updates: 1 }
    );
    session
        .on_ws_text(
            &mut host,
            TEST_WS_URL,
            &format!(r#"43{replayed}[{{"data":{{"success":true}}}}]"#),
            retry + 50,
        )
        .unwrap();
    assert_eq!(session.sync_status(), WorkspaceSyncStatus::Synced);
}

//! The native cloud over a scripted HTTP tape and an in-memory Socket.IO server.

use std::{
    collections::VecDeque,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    EditorDocMode,
    auth::{
        AccountCredentials, AuthCoordinator, AuthEffect, CredentialVault, PendingRefreshRecord,
        StoredCredential, VaultError, VaultResult,
    },
    remote::{
        CatalogPort, CommentTarget, CommentsPort, MemberQuery, NotificationsPort, PageQuery,
        RemoteError, ServerProbePort, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
        WorkspaceMembersPort,
    },
};
use affine_compat_v027::http::RawHttpResponse;
use affine_desktop::cloud::{
    DesktopCloudHost, DesktopCredentialCipher, DesktopFileCredentialVault,
};
use affine_store::{AccountScope, CanonicalOrigin};
use futures::{
    channel::mpsc::{self, UnboundedReceiver, UnboundedSender},
    executor::block_on,
};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use super::{
    host::{CloudShared, NativeCloudHost},
    ports::{AccountTokens, BearerPorts, SessionNotices},
    transport::{
        ByteHttp, ByteHttpError, ByteHttpFuture, ByteRequest, ByteSocket, ByteStreamFuture,
        NativeHttp, SocketCommand, SocketEvent,
    },
    vault::BoundRecordCipher,
};

pub(super) const ORIGIN: &str = "http://127.0.0.1:3010";
pub(super) const NOW: i64 = 1_764_400_000_000;

pub(super) fn scope(user: &str) -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse(ORIGIN).expect("origin"),
        user_id: user.into(),
    }
}

pub(super) fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "affine-desktop-cloud-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the test directory");
    dir
}

pub(super) fn runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

pub(super) struct Sent {
    pub(super) method: &'static str,
    pub(super) url: String,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: Option<Value>,
}

impl Sent {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Answers each request with the next scripted response.
#[derive(Default)]
pub(super) struct Tape {
    pub(super) sent: Mutex<Vec<Sent>>,
    pub(super) replies: Mutex<VecDeque<(u16, Value)>>,
}

impl Tape {
    pub(super) fn new(replies: impl IntoIterator<Item = (u16, Value)>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into_iter().collect()),
            ..Self::default()
        })
    }
}

impl ByteHttp for Tape {
    fn open_stream(&self, request: ByteRequest) -> ByteStreamFuture {
        self.stream(request)
    }

    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        let body = request
            .body
            .as_deref()
            .and_then(|body| serde_json::from_slice(body).ok());
        self.sent.lock().expect("tape").push(Sent {
            method: request.method,
            url: request.url,
            headers: request.headers,
            body,
        });
        let reply = self.replies.lock().expect("tape").pop_front();
        Box::pin(async move {
            let (status, body) = reply.ok_or(ByteHttpError::Network)?;
            Ok(RawHttpResponse {
                status,
                headers: Vec::new(),
                body: body.to_string().into_bytes(),
            })
        })
    }
}

pub(super) fn ports(
    tape: &Arc<Tape>,
    tokens: &AccountTokens,
    notices: &SessionNotices,
) -> BearerPorts {
    BearerPorts::new(
        NativeHttp(tape.clone()),
        "install".into(),
        tokens.clone(),
        notices.clone(),
    )
}

#[test]
fn ports_bind_the_token_of_each_account_and_report_collaboration_session_errors() {
    let workspaces = json!({"data":{"workspaces":[{"id":"ws","role":"Owner","permissions":{"Workspace_CreateDoc":true}}]}});
    let tape = Tape::new([
        (200, workspaces.clone()),
        (200, workspaces),
        (401, json!({"errors":[{"message":"expired"}]})),
    ]);
    let tokens = AccountTokens::default();
    let notices = SessionNotices::default();
    tokens.lock().expect("tokens").extend([
        (scope("alice"), "alice-token".to_owned()),
        (scope("bob"), "bob-token".to_owned()),
    ]);
    let mut ports = ports(&tape, &tokens, &notices);
    for user in ["alice", "bob"] {
        let listed = block_on(ports.list_workspaces(&scope(user))).expect("list");
        assert_eq!(listed[0].id, "ws", "{user}");
    }
    // An account without a token sends nothing.
    assert_eq!(
        block_on(ports.list_workspaces(&scope("carol"))).map(|_| ()),
        Err(RemoteError::SessionExpired)
    );
    let members = block_on(ports.list_members(
        &scope("alice"),
        "ws",
        MemberQuery {
            skip: 0,
            take: 10,
            query: None,
        },
    ));
    assert_eq!(members.map(|_| ()), Err(RemoteError::SessionExpired));

    let sent = tape.sent.lock().expect("tape");
    let bearers: Vec<_> = sent
        .iter()
        .map(|sent| sent.header("authorization").unwrap_or_default())
        .collect();
    assert_eq!(
        bearers,
        [
            "Bearer alice-token",
            "Bearer bob-token",
            "Bearer alice-token"
        ]
    );
    assert!(sent.iter().all(|sent| sent.method == "POST"));
    assert!(sent.iter().all(|sent| sent.header("cookie").is_none()));
    assert_eq!(
        *notices.lock().expect("notices"),
        [(scope("alice"), None, RemoteError::SessionExpired)]
    );
}

#[test]
fn bearer_ports_forward_workspace_root_snapshot_with_account_token() {
    let tape = Tape::new([(200, json!(null))]);
    let tokens = AccountTokens::default();
    let notices = SessionNotices::default();
    tokens
        .lock()
        .expect("tokens")
        .insert(scope("alice"), "alice-token".to_owned());
    let mut ports = ports(&tape, &tokens, &notices);
    let snapshot = block_on(ports.workspace_root_snapshot(&scope("alice"), "ws-1"))
        .expect("root snapshot request");
    assert!(snapshot.is_some());
    let sent = tape.sent.lock().expect("tape");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, "GET");
    assert!(sent[0].url.ends_with("/docs/ws-1"));
    assert_eq!(sent[0].header("authorization"), Some("Bearer alice-token"));
}

#[test]
fn comments_and_notifications_ports_bind_bearer_and_record_session_notices() {
    let comments_ok = json!({
        "data": {
            "workspace": {
                "comments": {
                    "totalCount": 0,
                    "pageInfo": {"hasNextPage": false, "endCursor": null},
                    "edges": []
                }
            }
        }
    });
    let notifications_ok = json!({
        "data": {
            "currentUser": {
                "notifications": {
                    "totalCount": 0,
                    "pageInfo": {"hasNextPage": false, "endCursor": null},
                    "edges": []
                }
            }
        }
    });
    let expired = json!({"errors":[{"message":"expired"}]});
    let tape = Tape::new([
        (200, comments_ok),
        (200, notifications_ok),
        (401, expired.clone()),
        (401, expired),
    ]);
    let tokens = AccountTokens::default();
    let notices = SessionNotices::default();
    tokens.lock().expect("tokens").extend([
        (scope("alice"), "alice-token".to_owned()),
        (scope("bob"), "bob-token".to_owned()),
    ]);
    let mut ports = ports(&tape, &tokens, &notices);
    let target = CommentTarget {
        workspace_id: "ws".into(),
        doc_id: "doc".into(),
    };
    let query = PageQuery::new(None, 10);

    assert_eq!(
        block_on(ports.list_comments(&scope("alice"), &target, &query))
            .expect("list comments")
            .total_count,
        0
    );
    assert_eq!(
        block_on(ports.list_notifications(&scope("bob"), &query))
            .expect("list notifications")
            .total_count,
        0
    );
    assert_eq!(
        block_on(ports.list_comments(&scope("alice"), &target, &query)).map(|_| ()),
        Err(RemoteError::SessionExpired)
    );
    assert_eq!(
        block_on(ports.list_notifications(&scope("bob"), &query)).map(|_| ()),
        Err(RemoteError::SessionExpired)
    );

    let sent = tape.sent.lock().expect("tape");
    let bearers: Vec<_> = sent
        .iter()
        .map(|sent| sent.header("authorization").unwrap_or_default())
        .collect();
    assert_eq!(
        bearers,
        [
            "Bearer alice-token",
            "Bearer bob-token",
            "Bearer alice-token",
            "Bearer bob-token"
        ]
    );
    assert!(sent.iter().all(|sent| sent.method == "POST"));
    assert!(sent.iter().all(|sent| sent.header("cookie").is_none()));
    assert_eq!(
        *notices.lock().expect("notices"),
        [
            (scope("alice"), None, RemoteError::SessionExpired),
            (scope("bob"), None, RemoteError::SessionExpired),
        ]
    );
}

#[test]
fn the_probe_accepts_servers_from_0_27_5_and_oauth_carries_a_native_nonce() {
    let config = |version: &str| json!({"data":{"serverConfig":{"version":version,"name":"Team server","features":[]}}});
    let tape = Tape::new([
        (200, config("0.27.4")),
        (200, config("0.27.5")),
        (200, config("0.28.1")),
        (
            200,
            json!({"url":"https://accounts.example.com/auth?state=s-1&client_id=affine"}),
        ),
    ]);
    let (tokens, notices) = (AccountTokens::default(), SessionNotices::default());
    let mut ports = ports(&tape, &tokens, &notices);
    let origin = CanonicalOrigin::parse(ORIGIN).expect("origin");
    for expected in [
        Err(RemoteError::UnsupportedServerVersion),
        Ok("0.27.5".to_owned()),
        Ok("0.28.1".to_owned()),
    ] {
        let probed = block_on(ports.probe(&origin)).map(|probe| probe.version);
        assert_eq!(probed, expected);
    }
    let started = block_on(ports.start_oauth(&origin, "Google", "")).expect("start OAuth");
    assert_eq!(started.state, "s-1");
    let sent = tape.sent.lock().expect("tape");
    let oauth = sent
        .last()
        .and_then(|sent| sent.body.clone())
        .expect("body");
    assert_eq!(oauth["client"], "affine");
    assert!(
        oauth["client_nonce"]
            .as_str()
            .is_some_and(|nonce| nonce.len() == 36)
    );
    assert!(oauth.get("redirect_uri").is_none_or(Value::is_null));
    assert!(sent.iter().all(|sent| sent.url.starts_with(ORIGIN)));
}

fn credentials(user: &str, generation: u64, token: &str) -> AccountCredentials {
    AccountCredentials {
        scope: scope(user),
        generation,
        session_epoch: 1,
        session: SessionInfo {
            id: format!("{user}-session"),
            device_name: None,
            platform: None,
            app_version: None,
            last_seen_at_ms: None,
            expires_at_ms: None,
            current: true,
        },
        credential: StoredCredential::Tokens {
            access_token: token.into(),
            refresh_token: format!("{token}-refresh"),
            access_expires_at_ms: Some(NOW),
        },
        pending_refresh: None,
        session_expired: false,
    }
}

#[test]
fn the_vault_keeps_accounts_apart_across_a_restart_and_a_sign_out_removes_only_its_account() {
    let dir = fresh_dir("vault");
    let runtime = runtime();
    let vault = || {
        DesktopFileCredentialVault::new(
            dir.join("credentials"),
            Arc::new(BoundRecordCipher),
            runtime.handle().clone(),
        )
    };
    let mut first = vault();
    block_on(first.compare_and_swap(None, credentials("alice", 1, "a1"))).expect("alice");
    block_on(first.compare_and_swap(None, credentials("bob", 1, "b1"))).expect("bob");
    // The refresh attempt and the expired mark are on disk before the process stops.
    let mut pending = credentials("alice", 2, "a1");
    pending.pending_refresh = Some(PendingRefreshRecord {
        expected_generation: 1,
        session_epoch: 1,
        refresh_attempt_id: "8c1c1e4c-63f0-4c47-9a2b-5f0a3f7d3c11".into(),
    });
    block_on(first.load(&scope("alice"))).expect("load alice");
    block_on(first.compare_and_swap(Some(1), pending.clone())).expect("pending refresh");
    let mut expired = credentials("bob", 2, "b1");
    expired.session_expired = true;
    block_on(first.load(&scope("bob"))).expect("load bob");
    block_on(first.compare_and_swap(Some(1), expired.clone())).expect("expired");
    drop(first);

    let mut restarted = vault();
    assert_eq!(
        block_on(restarted.accounts()).expect("accounts"),
        [scope("alice"), scope("bob")]
    );
    assert_eq!(block_on(restarted.load(&scope("alice"))), Ok(pending));
    assert_eq!(block_on(restarted.load(&scope("bob"))), Ok(expired));
    // A stale generation of the other process loses.
    assert!(matches!(
        block_on(restarted.compare_and_swap(Some(1), credentials("alice", 2, "a2"))),
        Err(VaultError::GenerationConflict { current: Some(2) })
    ));
    block_on(restarted.remove(&scope("bob"), 2)).expect("sign out bob");
    assert_eq!(
        block_on(vault().accounts()).expect("accounts"),
        [scope("alice")]
    );
    assert_eq!(
        block_on(vault().load(&scope("bob"))).map(|_| ()),
        Err(VaultError::NotFound)
    );
    std::fs::remove_dir_all(dir).expect("clean up");
}

/// The record cipher with a record of one user that can never open, as after a lost key.
struct LostKeyOf(&'static str);

impl DesktopCredentialCipher for LostKeyOf {
    fn seal(&self, record_id: &str, bytes: &[u8]) -> VaultResult<Vec<u8>> {
        BoundRecordCipher.seal(record_id, bytes)
    }

    fn open(&self, record_id: &str, sealed: &[u8]) -> VaultResult<Vec<u8>> {
        let bytes = BoundRecordCipher.open(record_id, sealed)?;
        match String::from_utf8_lossy(&bytes).contains(self.0) {
            true => Err(VaultError::Storage("damaged credential record".into())),
            false => Ok(bytes),
        }
    }
}

#[test]
fn a_record_that_can_never_open_restores_signed_out_and_a_new_sign_in_replaces_it() {
    let dir = fresh_dir("lost-key");
    let runtime = runtime();
    let vault = |cipher: Arc<dyn DesktopCredentialCipher>| {
        DesktopFileCredentialVault::new(dir.join("credentials"), cipher, runtime.handle().clone())
    };
    let mut first = vault(Arc::new(BoundRecordCipher));
    block_on(first.compare_and_swap(None, credentials("alice", 1, "lost-alice"))).expect("alice");
    block_on(first.compare_and_swap(None, credentials("bob", 1, "b1"))).expect("bob");
    drop(first);

    let mut restarted = vault(Arc::new(LostKeyOf("lost-")));
    let mut auth = AuthCoordinator::new();
    let effects = block_on(auth.restore(&mut restarted)).expect("restore");
    assert_eq!(
        effects,
        [AuthEffect::ResumeSync {
            scope: scope("bob"),
            access_token: Some("b1".into()),
        }]
    );
    assert_eq!(
        block_on(restarted.accounts()).expect("accounts"),
        [scope("bob")]
    );
    let effects = block_on(auth.complete_sign_in(
        &mut restarted,
        SessionGrant {
            scope: scope("alice"),
            session: SessionInfo {
                id: "alice-session-2".into(),
                device_name: None,
                platform: None,
                app_version: None,
                last_seen_at_ms: None,
                expires_at_ms: None,
                current: true,
            },
            credentials: SessionCredentials::Tokens {
                access_token: "a2".into(),
                refresh_token: "a2-refresh".into(),
                access_expires_at_ms: None,
            },
        },
    ))
    .expect("sign in again");
    assert_eq!(effects.len(), 1);
    let alice = block_on(vault(Arc::new(BoundRecordCipher)).load(&scope("alice"))).expect("alice");
    assert_eq!(alice.credential.access_token(), Some("a2"));
    assert_eq!(alice.generation, 1);
    std::fs::remove_dir_all(dir).expect("clean up");
}

/// One socket of the in-memory server.
struct ServerSocket {
    url: String,
    user: Option<String>,
    commands: UnboundedReceiver<SocketCommand>,
    events: UnboundedSender<SocketEvent>,
    closed: bool,
}

/// A Socket.IO server that accepts each join and push, and refuses the token `expired`.
#[derive(Default)]
pub(super) struct Server {
    sockets: Mutex<Vec<ServerSocket>>,
    pub(super) pushed: Mutex<Vec<(String, String)>>,
}

impl ByteSocket for Server {
    fn open(
        &self,
        url: String,
        _headers: Vec<(String, String)>,
        events: UnboundedSender<SocketEvent>,
    ) -> UnboundedSender<SocketCommand> {
        let (commands, received) = mpsc::unbounded();
        let _ = events.unbounded_send(SocketEvent::Opened);
        let _ = events.unbounded_send(SocketEvent::Text(
            r#"0{"sid":"engine","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#.into(),
        ));
        self.sockets.lock().expect("server").push(ServerSocket {
            url,
            user: None,
            commands: received,
            events,
            closed: false,
        });
        commands
    }
}

impl Server {
    /// Answer every frame that the clients sent.
    pub(super) fn answer(&self) {
        let mut sockets = self.sockets.lock().expect("server");
        for socket in sockets.iter_mut() {
            while let Ok(command) = socket.commands.try_recv() {
                let SocketCommand::Text(frame) = command else {
                    socket.closed |= command == SocketCommand::Close;
                    continue;
                };
                let reply = if let Some(auth) = frame.strip_prefix("40") {
                    let auth: Value = serde_json::from_str(auth).unwrap_or_default();
                    let token = auth["token"].as_str().unwrap_or_default().to_owned();
                    if token == "expired" {
                        r#"44{"message":"expired","data":{"status":401,"name":"AUTHENTICATION_REQUIRED"}}"#.to_owned()
                    } else if token == "transient" {
                        r#"44{"message":"transient"}"#.to_owned()
                    } else {
                        socket.user = Some(token);
                        r#"40{"sid":"socket"}"#.to_owned()
                    }
                } else if let Some(request) = frame.strip_prefix("42") {
                    let start = request.find('[').expect("event");
                    let id = &request[..start];
                    let event: Value = serde_json::from_str(&request[start..]).expect("event");
                    // Answer by payload shape, so the event names stay in the adapter.
                    let payload = &event[1];
                    let data = if payload.get("update").is_some() {
                        let doc = payload["docId"].as_str().unwrap_or_default().to_owned();
                        let user = socket.user.clone().unwrap_or_default();
                        self.pushed.lock().expect("server").push((user, doc));
                        json!({"accepted":true,"timestamp":NOW})
                    } else if payload.get("docId").is_some() {
                        let error = json!({"status":404,"code":"DOC_NOT_FOUND","name":"DOC_NOT_FOUND","message":"doc not found"});
                        let _ = socket.events.unbounded_send(SocketEvent::Text(format!(
                            "43{id}{}",
                            json!([{ "error": error }])
                        )));
                        continue;
                    } else if payload.get("spaces").is_some() {
                        json!({"clientId":"c-1","success":true,"protocolVersion":1})
                    } else {
                        json!({})
                    };
                    format!("43{id}{}", json!([{ "data": data }]))
                } else {
                    continue;
                };
                let _ = socket.events.unbounded_send(SocketEvent::Text(reply));
            }
        }
    }

    pub(super) fn users(&self) -> Vec<(String, Option<String>, bool)> {
        self.sockets
            .lock()
            .expect("server")
            .iter()
            .map(|socket| (socket.url.clone(), socket.user.clone(), socket.closed))
            .collect()
    }
}

pub(super) fn shared(
    dir: &std::path::Path,
    runtime: &Runtime,
    server: &Arc<Server>,
) -> Rc<CloudShared> {
    Rc::new(CloudShared::new(
        dir.to_owned(),
        runtime.handle().clone(),
        server.clone(),
        "install".into(),
        Rc::new(|_| {}),
    ))
}

/// Tick every replica until the server has nothing more to answer. Return the account errors.
pub(super) fn settle(
    host: &mut NativeCloudHost,
    server: &Server,
) -> Vec<(AccountScope, Option<String>, RemoteError)> {
    let mut errors = Vec::new();
    for _ in 0..12 {
        errors.extend(host.tick_web_workspace(None, NOW));
        for replica in host.0.replicas.borrow_mut().values_mut() {
            replica.settle().expect("tick");
        }
        server.answer();
    }
    errors
}

pub(super) fn resume(host: &mut NativeCloudHost, user: &str, token: &str) {
    block_on(host.apply_account_effect(
        AuthEffect::ResumeSync {
            scope: scope(user),
            access_token: Some(token.into()),
        },
        NOW,
    ))
    .expect("resume");
}

#[test]
fn each_account_pushes_with_its_own_token_stops_alone_and_keeps_its_pages_after_a_restart() {
    let dir = fresh_dir("replica");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let mut host = NativeCloudHost(shared(&dir, &runtime, &server));
    resume(&mut host, "alice", "alice-token");
    resume(&mut host, "bob", "bob-token");
    let alice = block_on(host.open_workspace(&scope("alice"), "ws")).expect("open alice");
    block_on(host.open_workspace(&scope("bob"), "ws")).expect("open bob");
    assert!(settle(&mut host, &server).is_empty());
    let socket = format!("ws://127.0.0.1:3010{}", super::transport::SOCKET_PATH);
    assert_eq!(
        server.users(),
        [
            (socket.clone(), Some("alice-token".into()), false),
            (socket.clone(), Some("bob-token".into()), false),
        ]
    );

    let doc = {
        let mut session = alice.session.lock().expect("session");
        let (doc, updates) = session
            .create_document("Cloud notes", EditorDocMode::Page, None, NOW)
            .expect("create");
        session.enqueue_pending_persist_updates(updates);
        doc.id.as_str().to_owned()
    };
    assert!(block_on(host.pending_changes(&scope("alice"))).expect("pending") > 0);
    assert!(settle(&mut host, &server).is_empty());
    let pushed = server.pushed.lock().expect("server").clone();
    assert!(
        pushed.contains(&("alice-token".to_owned(), doc.clone())),
        "{pushed:?}"
    );
    assert!(pushed.iter().all(|(user, _)| user == "alice-token"));
    assert_eq!(
        block_on(host.pending_changes(&scope("alice"))).expect("pending"),
        0
    );

    // Stop sync for bob only: his socket closes and his token goes, alice keeps hers.
    block_on(host.apply_account_effect(
        AuthEffect::StopSync {
            scope: scope("bob"),
            workspace_id: None,
        },
        NOW,
    ))
    .expect("stop bob");
    let tokens: Vec<_> = host
        .0
        .tokens
        .lock()
        .expect("tokens")
        .keys()
        .cloned()
        .collect();
    assert_eq!(tokens, [scope("alice")]);
    server.answer();
    let open: Vec<_> = server
        .users()
        .into_iter()
        .map(|(_, user, closed)| (user, closed))
        .collect();
    assert_eq!(
        open,
        [
            (Some("alice-token".into()), false),
            (Some("bob-token".into()), true)
        ]
    );

    host.0.close_all().expect("close");
    let mut restarted = NativeCloudHost(shared(&dir, &runtime, &server));
    let reopened = block_on(restarted.open_workspace(&scope("alice"), "ws")).expect("reopen");
    let session = reopened.session.lock().expect("session");
    let page = session
        .directory()
        .lock_directory()
        .db()
        .root()
        .get_page(&doc);
    assert_eq!(
        page.ok().flatten().map(|page| page.title).as_deref(),
        Some("Cloud notes")
    );
    drop(session);
    restarted.0.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn a_refused_token_reports_an_expired_session_and_a_new_token_reconnects() {
    let dir = fresh_dir("expired");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let mut host = NativeCloudHost(shared(&dir, &runtime, &server));
    resume(&mut host, "alice", "expired");
    block_on(host.open_workspace(&scope("alice"), "ws")).expect("open");
    let errors = settle(&mut host, &server);
    assert_eq!(
        errors.first(),
        Some(&(scope("alice"), None, RemoteError::SessionExpired))
    );
    // A new sign-in resumes sync while a tick of the refused session still waits to run. That
    // tick reports nothing to the new session.
    let _ = host.tick_web_workspace(None, NOW);
    resume(&mut host, "alice", "fresh");
    assert_eq!(settle(&mut host, &server), []);
    let users: Vec<_> = server
        .users()
        .into_iter()
        .map(|(_, user, _)| user)
        .collect();
    assert_eq!(users.last(), Some(&Some("fresh".to_owned())));
    host.0.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn the_host_refuses_moves_and_local_copies_until_they_land() {
    let dir = fresh_dir("refused");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let mut host = NativeCloudHost(shared(&dir, &runtime, &server));
    assert!(block_on(host.prepare_migration(&scope("alice"), "local", "Local")).is_err());
    assert!(
        block_on(host.apply_account_effect(
            AuthEffect::SaveLocalCopy {
                scope: scope("alice")
            },
            NOW
        ))
        .is_err()
    );
    assert_eq!(block_on(host.oauth_redirect_uri()).expect("redirect"), "");
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn a_connect_refusal_without_a_structured_code_keeps_the_session() {
    let dir = fresh_dir("transient");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let mut host = NativeCloudHost(shared(&dir, &runtime, &server));
    resume(&mut host, "alice", "transient");
    block_on(host.open_workspace(&scope("alice"), "ws")).expect("open");
    assert!(
        !settle(&mut host, &server)
            .iter()
            .any(|(_, _, error)| *error == RemoteError::SessionExpired)
    );
    host.0.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

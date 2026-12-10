//! Exercise native refresh through the desktop ports, vault, and replica clock.

use std::{
    rc::Rc,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicI64, AtomicUsize, Ordering},
    },
};

use affine_client::{
    auth::{AccountAccess, AuthCoordinator, CredentialVault, StoredCredential},
    remote::{
        AcceptInviteOutcome, AccountPort, CatalogPort, InviteToken, RemoteError, SessionPort,
        WorkspaceMembersPort,
    },
};
use affine_compat_v027::{
    api_client::{
        ApiRequestContext, build_auth_session_refresh_request, build_get_auth_session_request,
    },
    http::RawHttpResponse,
};
use affine_desktop::cloud::DesktopCloudHost;
use futures::{channel::oneshot, executor::block_on, future::join};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use super::{
    NativeCloud, NativeCloudConfig,
    host::NativeCloudHost,
    replica_tests::create_page,
    tests::{NOW, Server, Tape, credentials, fresh_dir, resume, runtime, scope, settle},
    transport::{ByteHttp, ByteHttpError, ByteHttpFuture, ByteRequest},
    vault::BoundRecordCipher,
};

static SESSION_PATH: LazyLock<String> =
    LazyLock::new(|| build_get_auth_session_request(&ApiRequestContext::native(None)).path);
static REFRESH_PATH: LazyLock<String> = LazyLock::new(|| {
    build_auth_session_refresh_request(&ApiRequestContext::native(None), "fixture", None)
        .unwrap()
        .path
});

fn pair() -> Value {
    json!({
        "tokenType": "Bearer",
        "accessToken": "fresh",
        "refreshToken": "fresh-refresh",
        "expiresIn": 300,
        "session": { "id": "f623e009-5ff2-4b54-8145-f855c88b8b87" }
    })
}

fn catalog() -> Value {
    json!({"data":{"workspaces":[{"id":"ws","role":"Owner","permissions":{"Workspace_CreateDoc":true}}]}})
}

fn response(status: u16, body: Value) -> RawHttpResponse {
    RawHttpResponse {
        status,
        body: body.to_string().into_bytes(),
        headers: Vec::new(),
    }
}

fn cloud(
    name: &str,
    runtime: &Runtime,
    server: &Arc<Server>,
    http: Arc<dyn ByteHttp>,
    token: &str,
    expires: Option<i64>,
) -> NativeCloud {
    let mut cloud = NativeCloud::new(NativeCloudConfig {
        data_dir: fresh_dir(name),
        runtime: runtime.handle().clone(),
        http,
        sockets: server.clone(),
        cipher: Arc::new(BoundRecordCipher),
        open_url: Rc::new(|_| {}),
    })
    .unwrap();
    Rc::get_mut(&mut cloud.shared).unwrap().auth.clock = Arc::new(|| NOW);
    let shared = cloud.shared();
    let mut vault = shared.vault();
    let mut record = credentials("alice", 1, token);
    let StoredCredential::Tokens {
        access_expires_at_ms,
        ..
    } = &mut record.credential
    else {
        panic!("expected a token record");
    };
    *access_expires_at_ms = expires;
    block_on(vault.compare_and_swap(None, record)).unwrap();
    resume(&mut NativeCloudHost::new(shared), "alice", token);
    cloud
}

fn finish(cloud: NativeCloud) {
    cloud.close().unwrap();
    std::fs::remove_dir_all(&cloud.shared().data_dir).unwrap();
}

#[test]
fn http_preflight_uses_the_new_bearer_for_the_first_business_request() {
    let runtime = runtime();
    let tape = Tape::new([
        (200, pair()),
        (200, json!({"user":{"id":"alice"}})),
        (200, catalog()),
    ]);
    let cloud = cloud(
        "preflight",
        &runtime,
        &Arc::new(Server::default()),
        tape.clone(),
        "old",
        Some(NOW),
    );
    assert!(block_on(cloud.ports().list_workspaces(&scope("alice"))).is_ok());
    let sent = tape.sent.lock().unwrap();
    assert_eq!(sent.len(), 3);
    assert!(sent[0].url.ends_with(REFRESH_PATH.as_str()));
    assert!(sent[1].url.ends_with(SESSION_PATH.as_str()));
    assert_eq!(sent[2].header("authorization"), Some("Bearer fresh"));
    drop(sent);
    finish(cloud);
}

#[test]
fn nested_auth_error_retries_the_invitation_confirmation_query_only() {
    let runtime = runtime();
    let tape = Tape::new([
        (200, json!({"data":{"acceptInviteById":true}})),
        (
            200,
            json!({"data":{"getInviteInfo":null},"errors":[{"message":"expired in child",
            "path":["getInviteInfo","workspace"],"extensions":{"name":"AUTHENTICATION_REQUIRED"}}]}),
        ),
        (200, pair()),
        (200, json!({"user":{"id":"alice"}})),
        (
            200,
            json!({"data":{"getInviteInfo":{"workspace":{"id":"ws"},"status":"Accepted"}}}),
        ),
    ]);
    let cloud = cloud(
        "invite-confirmation",
        &runtime,
        &Arc::new(Server::default()),
        tape.clone(),
        "old",
        None,
    );
    let result = block_on(cloud.ports().accept_invite_outcome(
        &scope("alice"),
        &InviteToken::new("fixture"),
        Some("ws"),
    ))
    .unwrap();
    assert_eq!(
        result,
        AcceptInviteOutcome::Accepted {
            workspace_id: "ws".into()
        }
    );
    let sent = tape.sent.lock().unwrap();
    assert_eq!(sent.len(), 5);
    assert_ne!(sent[0].body, sent[1].body);
    assert_eq!(sent[1].body, sent[4].body);
    assert_eq!(sent[4].header("authorization"), Some("Bearer fresh"));
    drop(sent);
    finish(cloud);
}

struct ConcurrentHttp {
    old: AtomicUsize,
    refreshed: AtomicUsize,
    new: AtomicUsize,
    all_old_sent: Mutex<Option<oneshot::Sender<()>>>,
    refresh_sent: Mutex<Option<oneshot::Sender<()>>>,
    before_refresh: Mutex<Option<oneshot::Receiver<()>>>,
    late_unauthorized: Mutex<Option<oneshot::Receiver<()>>>,
    second_unauthorized: bool,
}

impl ByteHttp for ConcurrentHttp {
    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        if request.url.ends_with(REFRESH_PATH.as_str()) {
            self.refreshed.fetch_add(1, Ordering::Relaxed);
            self.refresh_sent
                .lock()
                .unwrap()
                .take()
                .expect("one refresh")
                .send(())
                .unwrap();
            let wait = self
                .before_refresh
                .lock()
                .unwrap()
                .take()
                .expect("one refresh");
            return Box::pin(async move {
                wait.await.map_err(|_| ByteHttpError::Network)?;
                Ok(response(200, pair()))
            });
        }
        if request.url.ends_with(SESSION_PATH.as_str()) {
            return Box::pin(async { Ok(response(200, json!({"user":{"id":"alice"}}))) });
        }
        let bearer = request
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("authorization"));
        if bearer.is_some_and(|(_, value)| value == "Bearer old") {
            let old = self.old.fetch_add(1, Ordering::Relaxed);
            let late = if old == 2 {
                self.all_old_sent
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap()
                    .send(())
                    .unwrap();
                self.late_unauthorized.lock().unwrap().take()
            } else {
                None
            };
            return Box::pin(async move {
                if let Some(wait) = late {
                    wait.await.map_err(|_| ByteHttpError::Network)?;
                }
                if old == 0 {
                    Ok(response(401, json!({})))
                } else {
                    Ok(response(
                        200,
                        json!({"errors":[{"message":"expired","extensions":{"name":"AUTHENTICATION_REQUIRED"}}]}),
                    ))
                }
            });
        }
        assert!(bearer.is_some_and(|(_, value)| value == "Bearer fresh"));
        self.new.fetch_add(1, Ordering::Relaxed);
        let status = if self.second_unauthorized { 401 } else { 200 };
        Box::pin(async move { Ok(response(status, catalog())) })
    }
}

#[test]
fn concurrent_401s_share_one_refresh_and_late_401_uses_the_committed_generation() {
    let runtime = runtime();
    for second_unauthorized in [false, true] {
        let (sent, all_old) = oneshot::channel();
        let (started, refresh_sent) = oneshot::channel();
        let (finish_refresh, wait) = oneshot::channel();
        let (release, late) = oneshot::channel();
        let http = Arc::new(ConcurrentHttp {
            old: AtomicUsize::new(0),
            refreshed: AtomicUsize::new(0),
            new: AtomicUsize::new(0),
            all_old_sent: Mutex::new(Some(sent)),
            refresh_sent: Mutex::new(Some(started)),
            before_refresh: Mutex::new(Some(wait)),
            late_unauthorized: Mutex::new(Some(late)),
            second_unauthorized,
        });
        let cloud = cloud(
            "concurrent",
            &runtime,
            &Arc::new(Server::default()),
            http.clone(),
            "old",
            None,
        );
        let alice = scope("alice");
        block_on(async {
            let mut a = cloud.ports();
            let mut b = cloud.ports();
            let mut c = cloud.ports();
            let restore = async {
                all_old.await.unwrap();
                refresh_sent.await.unwrap();
                // A second window restores while the vault holds the refresh attempt.
                NativeCloudHost::new(cloud.shared())
                    .apply_account_effect(
                        affine_client::auth::AuthEffect::ResumeSync {
                            scope: alice.clone(),
                            access_token: Some("old".into()),
                        },
                        NOW,
                    )
                    .await
                    .unwrap();
                finish_refresh.send(()).unwrap();
            };
            let (early, late, ()) = futures::future::join3(
                async {
                    let both = join(a.list_workspaces(&alice), b.list_workspaces(&alice)).await;
                    release.send(()).unwrap();
                    both
                },
                c.list_workspaces(&alice),
                restore,
            )
            .await;
            for result in [early.0, early.1, late] {
                assert_eq!(
                    result.map(|workspaces| workspaces.len()),
                    if second_unauthorized {
                        Err(RemoteError::TransientNetwork)
                    } else {
                        Ok(1)
                    }
                );
            }
        });
        assert_eq!(http.old.load(Ordering::Relaxed), 3);
        assert_eq!(http.refreshed.load(Ordering::Relaxed), 1);
        assert_eq!(http.new.load(Ordering::Relaxed), 3);
        assert!(
            !cloud
                .shared()
                .confirmed_failure(&alice, Some(1), &RemoteError::SessionExpired)
        );
        finish(cloud);
    }
}

struct GatedTape {
    tape: Arc<Tape>,
    refresh_gate: Mutex<Option<oneshot::Receiver<()>>>,
}

impl ByteHttp for GatedTape {
    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        let gate = if request.url.ends_with(REFRESH_PATH.as_str()) {
            Some(
                self.refresh_gate
                    .lock()
                    .unwrap()
                    .take()
                    .expect("one refresh in flight"),
            )
        } else {
            None
        };
        let response = self.tape.send(request);
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.await.map_err(|_| ByteHttpError::Network)?;
            }
            response.await
        })
    }
}

fn gated(tape: &Arc<Tape>) -> (Arc<GatedTape>, oneshot::Sender<()>) {
    let (release, wait) = oneshot::channel();
    (
        Arc::new(GatedTape {
            tape: tape.clone(),
            refresh_gate: Mutex::new(Some(wait)),
        }),
        release,
    )
}

fn wait_worker(host: &NativeCloudHost, scope: &affine_store::AccountScope) {
    while !host
        .0
        .auth
        .worker_finished(scope)
        .expect("the refresh worker started")
    {
        std::thread::yield_now();
    }
}

fn drive_to_socket_refresh(host: &mut NativeCloudHost, server: &Server) {
    // Open and send CONNECT, handle its refusal, then let the host start the refresh.
    for _ in 0..3 {
        assert!(host.tick_web_workspace(None, &|_, _| true, NOW).is_empty());
        for replica in host.0.replicas.borrow_mut().values_mut() {
            replica.settle().unwrap();
        }
        server.answer();
    }
}

#[test]
fn socket_rejections_share_refresh_and_resume_two_replicas_with_their_pending_writes() {
    let runtime = runtime();
    for rejected in ["expired", "transient", "near-expiry"] {
        let server = Arc::new(Server::default());
        let tape = Tape::new([(200, pair()), (200, json!({"user":{"id":"alice"}}))]);
        let expires = (rejected == "near-expiry").then_some(NOW + 60_000);
        let (http, release) = gated(&tape);
        let cloud = cloud("socket-resume", &runtime, &server, http, rejected, expires);
        let mut host = NativeCloudHost::new(cloud.shared());
        let alice = scope("alice");
        let pages: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|id| {
                let workspace = block_on(host.open_workspace(&alice, id)).unwrap();
                create_page(&workspace, id)
            })
            .collect();
        if expires.is_some() {
            assert!(server.users().is_empty());
        }
        drive_to_socket_refresh(&mut host, &server);
        release.send(()).unwrap();
        wait_worker(&host, &alice);
        // Only the regular host tick can publish the worker result.
        assert_eq!(host.0.auth.token(&alice).unwrap().access_token, rejected);
        assert!(settle(&mut host, &server).is_empty());
        assert_eq!(
            server
                .users()
                .iter()
                .filter(|(_, user, closed)| user.as_deref() == Some("fresh") && !closed)
                .count(),
            2
        );
        let pushed = server.pushed.lock().unwrap();
        assert!(pages.iter().all(|page| {
            pushed
                .iter()
                .any(|(token, doc)| token == "fresh" && doc == page)
        }));
        drop(pushed);
        assert_eq!(
            tape.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|sent| sent.url.ends_with(REFRESH_PATH.as_str()))
                .count(),
            1
        );
        assert_eq!(block_on(host.pending_changes(&alice)).unwrap(), 0);
        finish(cloud);
    }
}

#[test]
fn failed_socket_refresh_preserves_edits_and_only_permanent_refusal_stops_the_account() {
    let runtime = runtime();
    let alice = scope("alice");
    for (replies, error) in [
        (vec![], RemoteError::TransientNetwork),
        (
            vec![(503, json!({"name":"AUTH_SESSION_REVOKED"}))],
            RemoteError::TransientNetwork,
        ),
        (
            vec![(429, json!({"name":"AUTH_SESSION_REVOKED"}))],
            RemoteError::RateLimited {
                retry_after_ms: None,
            },
        ),
        (
            vec![(200, pair()), (401, json!({}))],
            RemoteError::TransientNetwork,
        ),
        (
            vec![(401, json!({"name":"AUTH_SESSION_REVOKED"}))],
            RemoteError::SessionExpired,
        ),
    ] {
        let verification_count = usize::from(replies.len() == 2);
        let server = Arc::new(Server::default());
        let tape = Tape::new(replies);
        let (http, release) = gated(&tape);
        let cloud = cloud("socket-failure", &runtime, &server, http, "expired", None);
        let mut host = NativeCloudHost::new(cloud.shared());
        let mut other_window = NativeCloudHost::new(cloud.shared());
        let workspace = block_on(host.open_workspace(&alice, "ws")).unwrap();
        let page = create_page(&workspace, "Keep this page");
        drive_to_socket_refresh(&mut host, &server);
        release.send(()).unwrap();
        wait_worker(&host, &alice);
        let expired = error == RemoteError::SessionExpired;
        let notices = if expired {
            vec![(alice.clone(), None, RemoteError::SessionExpired)]
        } else {
            Vec::new()
        };
        assert_eq!(settle(&mut host, &server), notices);
        assert_eq!(settle(&mut other_window, &server), notices);
        assert!(settle(&mut other_window, &server).is_empty());
        let mut vault = host.0.vault();
        let record = block_on(vault.load(&alice)).unwrap();
        assert_eq!(record.session_expired, expired);
        assert_eq!(record.pending_refresh.is_some(), !expired);
        let mut restored = AuthCoordinator::new();
        block_on(restored.restore(&mut vault)).unwrap();
        assert_eq!(
            restored.access(&alice),
            if expired {
                AccountAccess::ReauthRequired
            } else {
                AccountAccess::Active
            }
        );
        assert_eq!(tape.sent.lock().unwrap().len(), 1 + verification_count);
        assert!(server.pushed.lock().unwrap().is_empty());
        assert!(block_on(host.pending_changes(&alice)).unwrap() > 0);
        assert!(
            workspace
                .session
                .lock()
                .unwrap()
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&page)
                .unwrap()
                .is_some()
        );
        finish(cloud);
    }
}

#[test]
fn closing_the_last_replica_keeps_the_worker_and_tick_publishes_its_vault_commit() {
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let tape = Tape::new([(200, pair()), (200, json!({"user":{"id":"alice"}}))]);
    let (http, release) = gated(&tape);
    let cloud = cloud(
        "close-during-refresh",
        &runtime,
        &server,
        http,
        "expired",
        None,
    );
    let alice = scope("alice");
    let mut host = NativeCloudHost::new(cloud.shared());
    block_on(host.open_workspace(&alice, "ws")).unwrap();
    drive_to_socket_refresh(&mut host, &server);
    assert!(!host.0.auth.worker_finished(&alice).unwrap());
    host.close_web_workspace(&alice, "ws");
    assert!(host.0.replicas.borrow().is_empty());
    release.send(()).unwrap();
    wait_worker(&host, &alice);
    let on_disk = block_on(host.0.vault().load(&alice)).unwrap();
    assert_eq!(on_disk.credential.access_token(), Some("fresh"));
    assert_eq!(host.0.auth.token(&alice).unwrap().access_token, "expired");
    assert!(host.tick_web_workspace(None, &|_, _| true, NOW).is_empty());
    assert_eq!(host.0.auth.token(&alice).unwrap().access_token, "fresh");
    finish(cloud);
}

#[test]
fn revoke_all_returns_confirmed_expiry_for_the_bound_sign_in() {
    let runtime = runtime();
    let tape = Tape::new([
        (401, json!({})),
        (401, json!({"name":"AUTH_SESSION_REVOKED"})),
    ]);
    let cloud = cloud(
        "revoke-confirmed-expiry",
        &runtime,
        &Arc::new(Server::default()),
        tape.clone(),
        "old",
        None,
    );
    let alice = scope("alice");
    assert_eq!(
        block_on(cloud.ports().revoke_all_sessions(&alice)),
        Err(RemoteError::SessionExpired)
    );
    assert!(
        cloud
            .shared()
            .confirmed_failure(&alice, Some(1), &RemoteError::SessionExpired)
    );
    let mut host = NativeCloudHost::new(cloud.shared());
    assert_eq!(
        host.tick_web_workspace(None, &|_, _| true, NOW),
        [(alice, None, RemoteError::SessionExpired)]
    );
    assert!(host.tick_web_workspace(None, &|_, _| true, NOW).is_empty());
    assert_eq!(tape.sent.lock().unwrap().len(), 2);
    finish(cloud);
}

#[test]
fn transient_preflight_can_use_a_token_until_its_actual_expiry() {
    let runtime = runtime();
    for (expiry, sends_request) in [(NOW + 5_000, true), (NOW, false)] {
        let tape = Tape::new([(503, json!({})), (200, catalog())]);
        let cloud = cloud(
            "preflight-fallback",
            &runtime,
            &Arc::new(Server::default()),
            tape.clone(),
            "old",
            Some(expiry),
        );
        assert_eq!(
            block_on(cloud.ports().list_workspaces(&scope("alice"))).is_ok(),
            sends_request
        );
        let sent = tape.sent.lock().unwrap();
        assert_eq!(sent.len(), if sends_request { 2 } else { 1 });
        if sends_request {
            assert_eq!(sent[1].header("authorization"), Some("Bearer old"));
        }
        drop(sent);
        finish(cloud);
    }
}

#[test]
fn resume_adopts_a_newer_vault_token_and_keeps_a_healthy_connection_until_it_stops() {
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let cloud = cloud(
        "resume-newer",
        &runtime,
        &server,
        Tape::new([]),
        "old",
        None,
    );
    let alice = scope("alice");
    let mut host = NativeCloudHost::new(cloud.shared());
    block_on(host.open_workspace(&alice, "ws")).unwrap();
    assert!(settle(&mut host, &server).is_empty());
    let original = server.users();
    assert_eq!(original[0].1.as_deref(), Some("old"));
    let mut vault = host.0.vault();
    block_on(vault.load(&alice)).unwrap();
    let mut current = credentials("alice", 2, "fresh");
    if let StoredCredential::Tokens {
        access_expires_at_ms,
        ..
    } = &mut current.credential
    {
        *access_expires_at_ms = None;
    }
    block_on(vault.compare_and_swap(Some(1), current)).unwrap();
    let resume = || affine_client::auth::AuthEffect::ResumeSync {
        scope: alice.clone(),
        access_token: Some("old".into()),
    };
    block_on(host.apply_account_effect(resume(), NOW)).unwrap();
    assert!(settle(&mut host, &server).is_empty());
    assert_eq!(host.0.auth.token(&alice).unwrap().access_token, "fresh");
    assert_eq!(server.users(), original);

    block_on(host.apply_account_effect(
        affine_client::auth::AuthEffect::StopSync {
            scope: alice.clone(),
            workspace_id: Some("ws".into()),
        },
        NOW,
    ))
    .unwrap();
    block_on(host.apply_account_effect(resume(), NOW)).unwrap();
    assert!(settle(&mut host, &server).is_empty());
    assert_eq!(server.users().last().unwrap().1.as_deref(), Some("fresh"));
    finish(cloud);
}

struct DelayedRateLimit {
    started: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
    calls: AtomicUsize,
}

impl ByteHttp for DelayedRateLimit {
    fn send(&self, _request: ByteRequest) -> ByteHttpFuture {
        let first = self.calls.fetch_add(1, Ordering::Relaxed) == 0;
        let wait = first.then(|| {
            self.started
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .send(())
                .unwrap();
            self.release.lock().unwrap().take().unwrap()
        });
        Box::pin(async move {
            if let Some(wait) = wait {
                wait.await.unwrap();
                let mut limited = response(429, json!({}));
                limited.headers.push(("retry-after".into(), "5".into()));
                return Ok(limited);
            }
            Ok(response(503, json!({})))
        })
    }
}

#[test]
fn refresh_backoff_starts_when_a_delayed_response_arrives_and_caps_exponential_retries() {
    use affine_client::auth::NativeRefresh;
    let runtime = runtime();
    let (announce, started) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let http = Arc::new(DelayedRateLimit {
        started: Mutex::new(Some(announce)),
        release: Mutex::new(Some(wait)),
        calls: AtomicUsize::new(0),
    });
    let mut cloud = cloud(
        "delayed-backoff",
        &runtime,
        &Arc::new(Server::default()),
        http.clone(),
        "old",
        None,
    );
    let clock = Arc::new(AtomicI64::new(NOW));
    let clock_for_worker = clock.clone();
    Rc::get_mut(&mut cloud.shared).unwrap().auth.clock =
        Arc::new(move || clock_for_worker.load(Ordering::Acquire));
    let shared = cloud.shared();
    let alice = scope("alice");
    let stamp = shared.auth.token(&alice).unwrap().stamp;
    let renew = |now| shared.renew_token(&alice, stamp, now, NativeRefresh::Rejected);
    let (result, ()) = block_on(join(renew(NOW), async {
        started.await.unwrap();
        clock.store(NOW + 10_000, Ordering::Release);
        release.send(()).unwrap();
    }));
    assert_eq!(
        result.err(),
        Some(RemoteError::RateLimited {
            retry_after_ms: Some(5_000)
        })
    );
    assert_eq!(http.calls.load(Ordering::Relaxed), 1);
    let mut due = NOW + 15_000;
    for (count, delay) in [2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000]
        .into_iter()
        .enumerate()
    {
        assert!(block_on(renew(due - 1)).is_err());
        assert_eq!(http.calls.load(Ordering::Relaxed), count + 1);
        clock.store(due, Ordering::Release);
        assert_eq!(
            block_on(renew(due)).err(),
            Some(RemoteError::TransientNetwork)
        );
        assert_eq!(http.calls.load(Ordering::Relaxed), count + 2);
        due += delay;
    }
    finish(cloud);
}

#[cfg(test)]
mod rejection_tests {
    use super::*;

    #[test]
    fn nested_or_mixed_graphql_errors_send_the_mutation_once() {
        let runtime = runtime();
        for errors in [
            json!([{"message":"expired","path":["updateProfile","email"],
            "extensions":{"name":"AUTHENTICATION_REQUIRED"}}]),
            json!([{"message":"expired","path":["updateProfile"],
            "extensions":{"name":"AUTHENTICATION_REQUIRED"}},
            {"message":"invalid","path":["updateProfile"],"extensions":{"name":"BAD_USER_INPUT"}}]),
        ] {
            for status in [200, 401] {
                let tape = Tape::new([
                    (
                        status,
                        json!({"data":{"updateProfile":null},"errors":errors}),
                    ),
                    (200, pair()),
                    (200, json!({"user":{"id":"alice"}})),
                ]);
                let cloud = cloud(
                    "mutation-auth",
                    &runtime,
                    &Arc::new(Server::default()),
                    tape.clone(),
                    "old",
                    None,
                );
                assert!(matches!(
                    block_on(cloud.ports().rename_account(&scope("alice"), "Alice")),
                    Err(RemoteError::TransientNetwork)
                ));
                let sent = tape.sent.lock().unwrap();
                assert_eq!(sent.len(), 3);
                assert!(sent[1].url.ends_with(REFRESH_PATH.as_str()));
                assert!(sent[2].url.ends_with(SESSION_PATH.as_str()));
                drop(sent);
                finish(cloud);
            }
        }
    }

    #[test]
    fn continuous_http_refusals_back_off_after_the_replay_also_fails() {
        let runtime = runtime();
        let rejected = || (401, json!({}));
        let one_refresh = || {
            [
                rejected(),
                (200, pair()),
                (200, json!({"user": {"id": "alice"}})),
                rejected(),
            ]
        };
        let tape = Tape::new(
            one_refresh()
                .into_iter()
                .chain([rejected(), rejected()])
                .chain(one_refresh())
                .chain([rejected()])
                .chain(one_refresh()),
        );
        let mut cloud = cloud(
            "immediate-refusals",
            &runtime,
            &Arc::new(Server::default()),
            tape.clone(),
            "old",
            None,
        );
        let clock = Arc::new(AtomicI64::new(NOW));
        let host_clock = clock.clone();
        Rc::get_mut(&mut cloud.shared).unwrap().auth.clock =
            Arc::new(move || host_clock.load(Ordering::Acquire));
        let mut ports = cloud.ports();
        let alice = scope("alice");
        for (elapsed, renewals) in [(0, 1), (1, 1), (999, 1), (1000, 2), (2999, 2), (3000, 3)] {
            clock.store(NOW + elapsed, Ordering::Release);
            assert_eq!(
                block_on(ports.list_workspaces(&alice)).err(),
                Some(RemoteError::TransientNetwork)
            );
            assert_eq!(
                tape.sent
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|req| req.url.ends_with(REFRESH_PATH.as_str()))
                    .count(),
                renewals
            );
        }
        assert_eq!(tape.sent.lock().unwrap().len(), 15);
        finish(cloud);
    }

    #[test]
    fn dropping_the_desktop_host_cancels_refresh_before_the_network_replies() {
        use affine_client::auth::NativeRefresh;

        let runtime = runtime();
        let (announce, started) = oneshot::channel();
        let (mut release, wait) = oneshot::channel();
        let http = Arc::new(DelayedRateLimit {
            started: Mutex::new(Some(announce)),
            release: Mutex::new(Some(wait)),
            calls: AtomicUsize::new(0),
        });
        let cloud = cloud(
            "drop-refresh",
            &runtime,
            &Arc::new(Server::default()),
            http,
            "old",
            None,
        );
        let shared = cloud.shared();
        let alice = scope("alice");
        let stamp = shared.auth.token(&alice).unwrap().stamp;
        let flight = shared
            .start_refresh(&alice, stamp, NOW, NativeRefresh::Rejected, false)
            .unwrap();

        block_on(started).unwrap();
        let dir = shared.data_dir.clone();
        drop(shared);
        drop(cloud);
        drop(runtime);

        block_on(release.cancellation());
        assert!(matches!(
            block_on(flight),
            Err(RemoteError::TransientNetwork)
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod send_gate_tests {
    use super::*;

    #[test]
    fn a_window_that_may_not_send_starts_no_refresh_and_holds_back_no_other_window() {
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let tape = Tape::new([(200, pair()), (200, json!({"user":{"id":"alice"}}))]);
        let (http, release) = gated(&tape);
        let cloud = cloud(
            "send-gate-refresh",
            &runtime,
            &server,
            http,
            "expired",
            None,
        );
        let alice = scope("alice");
        // Two windows share the replica of `ws`. The first one waits for a sign-in.
        let (mut first, mut second) = (
            NativeCloudHost::new(cloud.shared()),
            NativeCloudHost::new(cloud.shared()),
        );
        block_on(first.open_workspace(&alice, "ws")).unwrap();
        for _ in 0..3 {
            assert!(
                first
                    .tick_web_workspace(None, &|_, _| false, NOW)
                    .is_empty()
            );
            for replica in first.0.replicas.borrow_mut().values_mut() {
                replica.settle().unwrap();
            }
            server.answer();
        }
        assert_eq!(
            first.0.auth.worker_finished(&alice),
            None,
            "a window that may not send started a refresh"
        );
        // The second window may send: the refused connection refreshes its token, while the
        // first window still may not send.
        assert!(
            first
                .tick_web_workspace(None, &|_, _| false, NOW)
                .is_empty()
        );
        drive_to_socket_refresh(&mut second, &server);
        assert_eq!(second.0.auth.worker_finished(&alice), Some(false));
        release.send(()).unwrap();
        wait_worker(&second, &alice);
        finish(cloud);
    }
}

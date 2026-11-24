//! A window shell signs in through the browser and the `affine://authentication` callback.

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{auth::AccountAccess, remote::RemoteError};
use affine_compat_v027::http::RawHttpResponse;
use affine_desktop::{DesktopShellView, cloud::DesktopSignInAction};
use affine_store::{AccountScope, CanonicalOrigin};
use futures::{
    StreamExt as _,
    channel::mpsc::{self, UnboundedReceiver, UnboundedSender},
};
use serde_json::{Value, json};
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::{
    NativeCloud, NativeCloudConfig, route_auth_link,
    transport::{
        ByteHttp, ByteHttpError, ByteHttpFuture, ByteRequest, ByteSocket, SocketCommand,
        SocketEvent,
    },
    vault::BoundRecordCipher,
};
use crate::{
    deep_link::{AuthLink, DeepLink},
    local_host::HostClock,
    session_pool::WorkspaceSessionPool,
};

const NOW_MS: i64 = 1_764_400_000_000;

/// Answers by request shape, so the wire paths stay in the adapter: the server config, the
/// sign-in preflight, the code request, the OAuth start and callback, the code or link check, the
/// native token exchange, the session, and the catalog.
#[derive(Default)]
struct Server {
    requests: Mutex<Vec<String>>,
    code_emails: Mutex<Vec<String>>,
    /// The user that the last code or link signed in, else `alice`.
    user: Mutex<Option<String>>,
}

impl ByteHttp for Server {
    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        let body: Value = request
            .body
            .as_deref()
            .and_then(|body| serde_json::from_slice(body).ok())
            .unwrap_or_default();
        self.requests
            .lock()
            .expect("requests")
            .push(format!("{} {}", request.method, request.url));
        let has = |field: &str| body.get(field).is_some();
        let query = body["query"].as_str().unwrap_or_default();
        let email = body["email"].as_str().unwrap_or_default().to_owned();
        if has("token") {
            let name = email.trim().split('@').next().unwrap_or_default();
            let name = name.to_ascii_lowercase();
            *self.user.lock().expect("user") = Some(name);
        }
        let user = self
            .user
            .lock()
            .expect("user")
            .clone()
            .unwrap_or_else(|| "alice".into());
        let reply = if has("query") {
            if query.contains("oauthProviders") {
                json!({"data":{"serverConfig":{"oauthProviders":["Google"]}}})
            } else if query.contains("serverConfig") {
                json!({"data":{"serverConfig":{"version":"0.27.5","name":"AFFiNE Cloud","features":["OAuth"]}}})
            } else if query.contains("workspaces") {
                json!({"data":{"workspaces":[{"id":"ws","role":"Owner","permissions":{"Workspace_CreateDoc":true}}]}})
            } else if query.contains("currentUser") {
                json!({"data":{"currentUser":{"id":user,"email":format!("{user}@example.com"),"avatarUrl":null,"name":user}}})
            } else {
                json!({"data":{}})
            }
        } else if request.method == "GET" {
            json!({"user":{"id":user,"email":format!("{user}@example.com")}})
        } else if has("provider") {
            json!({"url":"https://accounts.example.com/o/auth?state=s-1&client_id=affine"})
        } else if has("state") || has("token") {
            json!({"id":user,"exchangeCode":"exchange-code"})
        } else if has("email") && has("client_nonce") {
            self.code_emails
                .lock()
                .expect("code_emails")
                .push(email.clone());
            json!({"email":email})
        } else if has("email") {
            json!({"registered":true,"methods":{
                "password":{"available":false},"magicLink":{"available":true},
                "oauth":{"available":true,"providers":["Google"]},
                "passkey":{"available":false,"discoverable":false}
            }})
        } else {
            json!({
                "tokenType":"Bearer","accessToken":"alice-token","refreshToken":"alice-refresh",
                "expiresIn":3600,
                "session":{"id":"550e8400-e29b-41d4-a716-446655440000","absoluteExpiresAt":"2099-01-01T00:00:00Z"}
            })
        };
        Box::pin(async move {
            Ok::<_, ByteHttpError>(RawHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: reply.to_string().into_bytes(),
            })
        })
    }
}

/// Sockets that never open: this test signs in and reads the catalog only.
struct Offline;

impl ByteSocket for Offline {
    fn open(
        &self,
        _url: String,
        _headers: Vec<(String, String)>,
        events: UnboundedSender<SocketEvent>,
    ) -> UnboundedSender<SocketCommand> {
        let _ = events.unbounded_send(SocketEvent::Closed("offline".into()));
        mpsc::unbounded().0
    }
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "affine-desktop-shell-cloud-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct Harness {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    shells: Vec<WindowHandle<DesktopShellView>>,
    opened: Rc<RefCell<Vec<String>>>,
    server: Arc<Server>,
    pool: Rc<WorkspaceSessionPool>,
    notify_rx: RefCell<UnboundedReceiver<()>>,
}

impl Harness {
    fn new(dir: &std::path::Path, windows: usize) -> Self {
        let clock: HostClock = Rc::new(|| NOW_MS);
        let pool = WorkspaceSessionPool::open(dir, &[], clock).expect("open the pool");
        let opened = Rc::new(RefCell::new(Vec::new()));
        let runtime = pool.store.runtime_handle();
        let server = Arc::new(Server::default());
        pool.set_cloud(
            NativeCloud::new(NativeCloudConfig {
                data_dir: dir.to_owned(),
                runtime,
                http: server.clone(),
                sockets: Arc::new(Offline),
                cipher: Arc::new(BoundRecordCipher),
                open_url: {
                    let opened = opened.clone();
                    Rc::new(move |url| opened.borrow_mut().push(url.to_owned()))
                },
            })
            .expect("cloud"),
        );
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        platform.scheduler().allow_parking();
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        app.update(|cx| affine_desktop::register_desktop_fonts(cx))
            .expect("fonts");
        let (notify_tx, notify_rx) = mpsc::unbounded();
        let shells = (0..windows)
            .map(|_| {
                let boot = pool.boot(None, ThemeMode::Light).expect("boot");
                let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                };
                let notify_tx = notify_tx.clone();
                app.update(|cx| {
                    cx.open_window(options, |_, cx| {
                        cx.new(|cx| {
                            let view = boot.mount(cx).0;
                            let entity = cx.entity();
                            cx.observe(&entity, move |_, _, _| {
                                let _ = notify_tx.unbounded_send(());
                            })
                            .detach();
                            view
                        })
                    })
                })
                .expect("open a window")
            })
            .collect();
        platform.run_until_parked();
        Self {
            platform,
            app,
            shells,
            opened,
            server,
            pool,
            notify_rx: RefCell::new(notify_rx),
        }
    }

    fn read<R>(&self, shell: usize, read: impl FnOnce(&DesktopShellView) -> R) -> R {
        self.app
            .update(|cx| self.shells[shell].update(cx, |shell, _, _| read(shell)))
            .expect("the window is open")
    }

    fn update<R>(
        &self,
        shell: usize,
        act: impl FnOnce(&mut DesktopShellView, &mut ui::Context<DesktopShellView>) -> R,
    ) -> R {
        let result = self
            .app
            .update(|cx| self.shells[shell].update(cx, |shell, _, cx| act(shell, cx)))
            .expect("the window is open");
        self.platform.run_until_parked();
        result
    }

    /// Deliver a sign-in callback as the operating system does, to the windows from the front
    /// one back.
    fn route(&self, link: &AuthLink, front_to_back: [usize; 2]) -> bool {
        let windows = front_to_back.map(|shell| self.shells[shell]);
        let routed = self.app.update(|cx| route_auth_link(link, &windows, cx));
        self.platform.run_until_parked();
        routed
    }

    fn shows(&self, shell: usize, id: &str) -> bool {
        for window in self.platform.windows() {
            window.request_frame();
        }
        self.app
            .update(|cx| {
                self.shells[shell].update(cx, |_, window, _| {
                    window.frame_snapshot().elements.contains_key(id)
                })
            })
            .expect("the window is open")
    }

    /// Open the sign-in dialog of `shell` for `email` once the cloud read the vault.
    fn open_sign_in(&self, shell: usize, email: &str) {
        self.until(
            "the sign-in dialog opens",
            |harness| {
                if !harness.shows(shell, "desktop.shell.cloud_dialog") {
                    harness.update(shell, |view, cx| {
                        view.open_cloud_sign_in(None, None, email.to_owned(), cx)
                    });
                }
            },
            |harness| {
                harness.shows(shell, "desktop.shell.cloud_dialog")
                    && harness.shows(shell, "desktop.shell.cloud_oauth.0")
            },
        );
    }

    /// Run `step` and block on the test scheduler until `done` holds or the watchdog expires.
    fn until(&self, what: &str, mut step: impl FnMut(&Self), done: impl Fn(&Self) -> bool) {
        wait_until(
            what,
            &self.notify_rx,
            ui::clock_now,
            || self.platform.run_until_parked(),
            || step(self),
            || done(self),
            |wait, remaining| {
                ui::Scheduler::block(
                    self.platform.scheduler().as_ref(),
                    None,
                    wait,
                    Some(remaining),
                )
            },
            || {
                format!(
                    "requests: {:?}",
                    self.server.requests.lock().expect("requests")
                )
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn wait_until(
    what: &str,
    notify_rx: &RefCell<UnboundedReceiver<()>>,
    mut now: impl FnMut() -> std::time::Instant,
    mut pump: impl FnMut(),
    mut step: impl FnMut(),
    done: impl Fn() -> bool,
    mut block: impl FnMut(
        std::pin::Pin<&mut dyn std::future::Future<Output = ()>>,
        std::time::Duration,
    ) -> bool,
    on_timeout: impl FnOnce() -> String,
) {
    let start = now();
    let timeout = std::time::Duration::from_secs(10);
    let mut should_step = true;
    let mut notifications = 0usize;
    loop {
        while notify_rx.borrow_mut().try_recv().is_ok() {
            should_step = true;
        }
        pump();
        if should_step {
            step();
            should_step = false;
            pump();
        }
        if done() {
            return;
        }
        let elapsed = now().saturating_duration_since(start);
        let Some(remaining) = timeout.checked_sub(elapsed) else {
            let detail = on_timeout();
            panic!(
                "the shell never reached: {what} after {elapsed:?} ({notifications} notifications); {detail}"
            );
        };
        let mut rx = notify_rx.borrow_mut();
        let wait = async {
            let _ = rx.next().await;
        };
        let mut wait = std::pin::pin!(wait);
        let got_event = block(wait.as_mut(), remaining);
        drop(rx);
        if got_event {
            notifications += 1;
            should_step = true;
        }
    }
}

fn account(user: &str) -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse(
            affine_desktop::cloud::DesktopReleaseChannel::build().native_endpoint(),
        )
        .expect("origin"),
        user_id: user.into(),
    }
}

fn alice() -> AccountScope {
    account("alice")
}

fn link(method: &str, payload: Value) -> AuthLink {
    let url = format!(
        "affine://authentication?method={method}&payload={}",
        percent_encoding::utf8_percent_encode(
            &payload.to_string(),
            percent_encoding::NON_ALPHANUMERIC
        )
    );
    match DeepLink::parse(&url) {
        Some(DeepLink::Authentication { link, .. }) => link,
        other => panic!("not a sign-in callback: {other:?}"),
    }
}

fn oauth_link(state: &str) -> AuthLink {
    link("oauth", json!({"code": "c-1", "state": state}))
}

#[test]
fn a_browser_sign_in_returns_to_its_window_behind_another_and_an_expired_session_asks_again() {
    let dir = fresh_dir("oauth");
    let harness = Harness::new(&dir, 2);
    // A callback before any sign-in belongs to no window.
    assert!(!harness.route(&oauth_link("s-1"), [1, 0]));
    harness.open_sign_in(0, "");
    harness.update(0, |shell, cx| {
        shell.submit_cloud_sign_in(DesktopSignInAction::OAuth("Google".into()), cx)
    });
    harness.until(
        "the browser opens",
        |_| {},
        |harness| !harness.opened.borrow().is_empty(),
    );
    assert_eq!(
        harness.opened.borrow().as_slice(),
        ["https://accounts.example.com/o/auth?state=s-1&client_id=affine"]
    );
    // A callback with another state goes to no window.
    assert!(!harness.route(&oauth_link("s-2"), [1, 0]));
    assert_ne!(
        harness.read(0, |shell| shell.cloud_state().access(&alice())),
        AccountAccess::Active
    );
    assert!(
        harness.route(&oauth_link("s-1"), [1, 0]),
        "the window behind takes its callback"
    );
    harness.until(
        "alice signs in",
        |_| {},
        |harness| {
            harness.read(0, |shell| shell.cloud_state().access(&alice())) == AccountAccess::Active
        },
    );
    let expired = harness.update(0, |shell, cx| {
        shell.cloud_remote_error(alice(), None, RemoteError::SessionExpired, cx);
        shell.cloud_state().access(&alice())
    });
    assert_eq!(expired, AccountAccess::ReauthRequired);
    harness.pool.close().expect("close");
    drop(harness);
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn a_magic_link_goes_to_the_window_that_waits_for_its_email() {
    let dir = fresh_dir("magic");
    let harness = Harness::new(&dir, 2);
    for (shell, email) in [(0, "alice@example.com"), (1, "bob@example.com")] {
        harness.open_sign_in(shell, email);
        harness.update(shell, |view, cx| {
            view.submit_cloud_sign_in(DesktopSignInAction::Email(email.into()), cx)
        });
        harness.until(
            "the code goes out",
            |_| {},
            |harness| harness.read(shell, |view| view.accepts_magic_link(email)),
        );
    }
    assert_eq!(
        harness
            .server
            .code_emails
            .lock()
            .expect("code_emails")
            .as_slice(),
        ["alice@example.com", "bob@example.com"]
    );
    let bob_link = link(
        "magic-link",
        json!({"email": "Bob@Example.com ", "token": "123456"}),
    );
    // Alice's window is in front and waits for another email.
    assert!(harness.route(&bob_link, [0, 1]));
    harness.until(
        "bob signs in",
        |_| {},
        |harness| {
            harness.read(1, |view| view.cloud_state().access(&account("bob")))
                == AccountAccess::Active
        },
    );
    assert!(harness.read(0, |view| view.accepts_magic_link("alice@example.com")));
    assert_ne!(
        harness.read(0, |view| view.cloud_state().access(&alice())),
        AccountAccess::Active
    );
    harness.pool.close().expect("close");
    drop(harness);
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn wait_until_keeps_notification_emitted_during_pump_after_step_returns_early() {
    let (tx, rx) = mpsc::unbounded();
    let rx = RefCell::new(rx);
    let base = ui::clock_now();
    let pump_calls = std::cell::Cell::new(0usize);
    let step_calls = std::cell::Cell::new(0usize);
    let ready = std::cell::Cell::new(false);
    wait_until(
        "ready",
        &rx,
        || base,
        || {
            let n = pump_calls.get() + 1;
            pump_calls.set(n);
            if n == 2 {
                tx.unbounded_send(()).expect("send");
            }
        },
        || {
            let n = step_calls.get() + 1;
            step_calls.set(n);
            if n == 2 {
                ready.set(true);
            }
        },
        || ready.get(),
        |wait, _| {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(wait.poll(&mut cx).is_ready());
            true
        },
        || String::new(),
    );
    assert_eq!(step_calls.get(), 2);
    assert!(ready.get());
}

#[test]
fn wait_until_ignores_early_false_blocks_without_replaying_step_until_clock_expires() {
    let (_tx, rx) = mpsc::unbounded();
    let rx = RefCell::new(rx);
    let base = ui::clock_now();
    let elapsed = std::cell::Cell::new(std::time::Duration::ZERO);
    let step_calls = std::cell::Cell::new(0usize);
    let block_calls = std::cell::Cell::new(0usize);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wait_until(
            "never",
            &rx,
            || base + elapsed.get(),
            || {},
            || step_calls.set(step_calls.get() + 1),
            || false,
            |_, _| {
                let n = block_calls.get() + 1;
                block_calls.set(n);
                let delta = if n < 3 {
                    std::time::Duration::from_secs(1)
                } else {
                    std::time::Duration::from_secs(9)
                };
                elapsed.set(elapsed.get() + delta);
                false
            },
            || "detail".into(),
        );
    }));
    let err = result.expect_err("must time out");
    let msg = err
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| err.downcast_ref::<&str>().copied())
        .unwrap_or_default();
    assert!(msg.contains("the shell never reached: never"), "{msg}");
    assert!(msg.contains("(0 notifications)"), "{msg}");
    assert_eq!(step_calls.get(), 1);
    assert_eq!(block_calls.get(), 3);
}

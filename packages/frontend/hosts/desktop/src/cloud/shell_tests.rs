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
use futures::channel::mpsc::{self, UnboundedSender};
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
/// OAuth start and callback, the native token exchange, the session, and the catalog.
#[derive(Default)]
struct Server {
    requests: Mutex<Vec<String>>,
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
        let reply = if has("query") {
            if query.contains("oauthProviders") {
                json!({"data":{"serverConfig":{"oauthProviders":["Google"]}}})
            } else if query.contains("serverConfig") {
                json!({"data":{"serverConfig":{"version":"0.27.5","name":"AFFiNE Cloud","features":["OAuth"]}}})
            } else if query.contains("workspaces") {
                json!({"data":{"workspaces":[{"id":"ws","role":"Owner","permissions":{"Workspace_CreateDoc":true}}]}})
            } else if query.contains("currentUser") {
                json!({"data":{"currentUser":{"id":"alice","email":"lin@example.com","avatarUrl":null,"name":"Lin"}}})
            } else {
                json!({"data":{}})
            }
        } else if request.method == "GET" {
            json!({"user":{"id":"alice","email":"lin@example.com"}})
        } else if has("provider") {
            json!({"url":"https://accounts.example.com/o/auth?state=s-1&client_id=affine"})
        } else if has("state") {
            json!({"id":"alice","exchangeCode":"exchange-code"})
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
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        app.update(|cx| affine_desktop::register_desktop_fonts(cx))
            .expect("fonts");
        let shells = (0..windows)
            .map(|_| {
                let boot = pool.boot(None, ThemeMode::Light).expect("boot");
                let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                };
                app.update(|cx| cx.open_window(options, |_, cx| cx.new(|cx| boot.mount(cx).0)))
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
        }
    }

    fn read<R>(&self, read: impl FnOnce(&DesktopShellView) -> R) -> R {
        self.app
            .update(|cx| self.shells[0].update(cx, |shell, _, _| read(shell)))
            .expect("the window is open")
    }

    fn update<R>(
        &self,
        act: impl FnOnce(&mut DesktopShellView, &mut ui::Context<DesktopShellView>) -> R,
    ) -> R {
        let result = self
            .app
            .update(|cx| self.shells[0].update(cx, |shell, _, cx| act(shell, cx)))
            .expect("the window is open");
        self.platform.run_until_parked();
        result
    }

    /// Deliver a sign-in callback as the operating system does, with the second window in
    /// front of the first one, which started the sign-in.
    fn route(&self, state: &str) -> bool {
        let windows = [self.shells[1], self.shells[0]];
        let routed = self
            .app
            .update(|cx| route_auth_link(&oauth_link(state), &windows, cx));
        self.platform.run_until_parked();
        routed
    }

    fn shows(&self, id: &str) -> bool {
        for window in self.platform.windows() {
            window.request_frame();
        }
        self.app
            .update(|cx| {
                self.shells[0].update(cx, |_, window, _| {
                    window.frame_snapshot().elements.contains_key(id)
                })
            })
            .expect("the window is open")
    }

    /// Run `step` and the UI until `done` holds. The vault answers on the store runtime, so the
    /// shell waits for it outside the UI scheduler.
    fn until(&self, what: &str, mut step: impl FnMut(&Self), done: impl Fn(&Self) -> bool) {
        for _ in 0..100_000 {
            step(self);
            self.platform.run_until_parked();
            if done(self) {
                return;
            }
            std::thread::yield_now();
        }
        let requests = self.server.requests.lock().expect("requests").clone();
        panic!("the shell never reached: {what}; requests: {requests:?}");
    }
}

fn alice() -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse(
            affine_desktop::cloud::DesktopReleaseChannel::build().native_endpoint(),
        )
        .expect("origin"),
        user_id: "alice".into(),
    }
}

fn oauth_link(state: &str) -> AuthLink {
    let payload = json!({"code": "c-1", "state": state}).to_string();
    let url = format!(
        "affine://authentication?method=oauth&payload={}",
        percent_encoding::utf8_percent_encode(&payload, percent_encoding::NON_ALPHANUMERIC)
    );
    match DeepLink::parse(&url) {
        Some(DeepLink::Authentication { link, .. }) => link,
        other => panic!("not a sign-in callback: {other:?}"),
    }
}

#[test]
fn a_browser_sign_in_returns_to_its_window_behind_another_and_an_expired_session_asks_again() {
    let dir = fresh_dir("oauth");
    let harness = Harness::new(&dir, 2);
    // A callback before any sign-in belongs to no window.
    assert!(!harness.route("s-1"));
    // The dialog opens once the cloud read the vault.
    harness.until(
        "the sign-in dialog opens",
        |harness| {
            harness.update(|shell, cx| shell.open_cloud_sign_in(None, None, String::new(), cx))
        },
        |harness| harness.shows("desktop.shell.cloud_dialog"),
    );
    harness.until(
        "the browser opens",
        |harness| {
            if harness.opened.borrow().is_empty() {
                harness.update(|shell, cx| {
                    shell.submit_cloud_sign_in(DesktopSignInAction::OAuth("Google".into()), cx)
                });
            }
        },
        |harness| !harness.opened.borrow().is_empty(),
    );
    assert_eq!(
        harness.opened.borrow().as_slice(),
        ["https://accounts.example.com/o/auth?state=s-1&client_id=affine"]
    );
    // A callback with another state goes to no window.
    assert!(!harness.route("s-2"));
    assert_ne!(
        harness.read(|shell| shell.cloud_state().access(&alice())),
        AccountAccess::Active
    );
    assert!(harness.route("s-1"), "the window behind takes its callback");
    harness.until(
        "alice signs in",
        |_| {},
        |harness| {
            harness.read(|shell| shell.cloud_state().access(&alice())) == AccountAccess::Active
        },
    );
    let expired = harness.update(|shell, cx| {
        shell.cloud_remote_error(alice(), None, RemoteError::SessionExpired, cx);
        shell.cloud_state().access(&alice())
    });
    assert_eq!(expired, AccountAccess::ReauthRequired);
    harness.pool.close().expect("close");
    drop(harness);
    std::fs::remove_dir_all(dir).expect("clean up");
}

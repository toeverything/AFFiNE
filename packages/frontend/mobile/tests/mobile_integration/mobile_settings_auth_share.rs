//! End-to-end headless integration tests for Mobile Settings (top Account card, grouped cards,
//! signed-in Sign out), SignInSheet (inline email validation, dynamic OAuth providers, password
//! visibility toggle, Forgot password code flow, deterministic 60s resend cooldown, back keeping
//! email, self-hosted entry), ShareSheet (local workspace Enable AFFiNE Cloud + multi-mode Copy
//! link without Export tab), and Search (Cancel return, grouped Docs/Collections/Tags, quick
//! Create doc).

use std::{
    cell::RefCell,
    future::ready,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Poll, Waker},
    time::Duration,
};

use affine_client::{
    DEFAULT_CLOUD_SERVER_ID, DirectKind, HostKind, Origin, SignInStep, WorkspaceSession,
    remote::{
        CaptchaProof, LoginExchange, LoginMethod, LoginPreflight, OAuthStart, RefreshAttempt,
        RemoteError, RemoteFuture, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_mobile::{
    Locale, MobileAppState, MobileRoute, MobileSheet, MobileShellView, MobileTab,
    MobileWorkspaceBridge, register_mobile_fonts, seed_showcase_state,
    state::{MobileCloudHost, SignInField},
};
use affine_store::{AccountScope, CanonicalOrigin};

use super::cloud_shell::MemoryVault;
use ui::{
    Application, Bounds, EntityInputHandler, HeadlessPlatform, WindowBounds, WindowHandle,
    WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

struct TestApp {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    window_handle: WindowHandle<MobileShellView>,
    headless_win: ui::HeadlessWindow,
}

impl TestApp {
    fn launch_with_state(width: u32, height: u32, state: affine_mobile::MobileAppState) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();

        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("register mobile fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .expect("open headless mobile window");
            *handle_out.borrow_mut() = Some(win);
        });

        let window_handle = handle_cell
            .borrow_mut()
            .take()
            .expect("window handle initialized");
        let headless_win = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window registered");

        Self {
            platform,
            app,
            window_handle,
            headless_win,
        }
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut ui::Context<MobileShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| self.window_handle.update(cx, |v, _, cx| f(v, cx)))
            .expect("update shell");
        self.platform.run_until_parked();
        out
    }

    fn read<R>(&self, f: impl FnOnce(&MobileShellView) -> R) -> R {
        self.app
            .update(|cx| self.window_handle.update(cx, |v, _, _| f(v)))
            .expect("read shell")
    }

    fn has_element(&self, id: &str) -> bool {
        self.headless_win.request_frame();
        self.app
            .update(|cx| {
                self.window_handle.update(cx, |_, window, _| {
                    window.frame_snapshot().elements.contains_key(id)
                })
            })
            .expect("read snapshot")
    }

    fn click_id(&self, id: &str) {
        self.headless_win.request_frame();
        let pt = self
            .app
            .update(|cx| {
                self.window_handle.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let el = snap.elements.get(id).unwrap_or_else(|| {
                        panic!(
                            "element `{id}` missing from FrameSnapshot (keys: {:?})",
                            snap.elements.keys().collect::<Vec<_>>()
                        )
                    });
                    point(
                        px(el.bounds.x + el.bounds.width * 0.5),
                        px(el.bounds.y + el.bounds.height * 0.5),
                    )
                })
            })
            .expect("read snapshot");
        self.headless_win.simulate_click(pt);
        self.platform.run_until_parked();
        self.platform.advance_clock(Duration::from_millis(400));
        self.platform.run_until_parked();
        self.headless_win.request_frame();
    }
}

struct PendingReply<T> {
    reply: Option<Result<T, RemoteError>>,
    waker: Option<Waker>,
}

impl<T: 'static> PendingReply<T> {
    fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            reply: None,
            waker: None,
        }))
    }

    fn wait(pending: Arc<Mutex<Self>>) -> RemoteFuture<'static, T> {
        Box::pin(std::future::poll_fn(move |cx| {
            let mut pending = pending.lock().unwrap();
            if let Some(reply) = pending.reply.take() {
                Poll::Ready(reply)
            } else {
                pending.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }))
    }

    fn resolve(pending: &Mutex<Self>, reply: Result<T, RemoteError>) {
        let waker = {
            let mut pending = pending.lock().unwrap();
            pending.reply = Some(reply);
            pending.waker.take().expect("request must be pending")
        };
        waker.wake();
    }
}

struct CountingSessionPort {
    preflight_calls: Arc<AtomicUsize>,
    code_calls: Arc<AtomicUsize>,
    methods: Vec<LoginMethod>,
    pending_preflight: Option<Arc<Mutex<PendingReply<LoginPreflight>>>>,
    pending_oauth: Option<Arc<Mutex<PendingReply<OAuthStart>>>>,
    magic_link_nonces: Option<Arc<Mutex<Vec<Option<String>>>>>,
    passwords: Option<Arc<Mutex<Vec<String>>>>,
}

impl SessionPort for CountingSessionPort {
    fn preflight<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        self.preflight_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(pending) = self.pending_preflight.take() {
            return PendingReply::wait(pending);
        }
        Box::pin(ready(Ok(LoginPreflight {
            attempt_id: "att-1".to_string(),
            methods: self.methods.clone(),
        })))
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        self.code_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(ready(Ok("code-att-1".to_string())))
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        client_nonce: Option<&'a str>,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        if let Some(log) = &self.magic_link_nonces {
            log.lock().unwrap().push(client_nonce.map(str::to_owned));
        }
        Box::pin(ready(Ok(())))
    }

    fn start_oauth<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        provider: &'a str,
        _redirect_uri: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        if let Some(pending) = self.pending_oauth.take() {
            return PendingReply::wait(pending);
        }
        Box::pin(ready(Ok(OAuthStart {
            authorization_url: format!("{}/oauth/{provider}", origin.as_str()),
            state: "st-1".to_string(),
        })))
    }

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        if let (Some(log), LoginExchange::Password { password, .. }) = (&self.passwords, exchange) {
            log.lock().unwrap().push(password);
        }
        Box::pin(ready(Ok(SessionGrant {
            scope: AccountScope {
                origin: origin.clone(),
                user_id: "lin".to_string(),
            },
            session: SessionInfo {
                id: "sess-1".to_string(),
                device_name: Some("Mobile".to_string()),
                ..Default::default()
            },
            credentials: SessionCredentials::Tokens {
                access_token: "tok".to_string(),
                refresh_token: "ref".to_string(),
                access_expires_at_ms: Some(1_900_000_000_000),
            },
        })))
    }

    fn refresh<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(ready(Err(RemoteError::SessionExpired)))
    }

    fn sign_out<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _session_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn revoke_all_sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(ready(Ok(())))
    }

    fn sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(ready(Ok(Vec::new())))
    }
}

struct CountingCloudHost {
    port: CountingSessionPort,
    oauth_authorizations: Option<Arc<AtomicUsize>>,
}

impl MobileCloudHost for CountingCloudHost {
    fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
        Some(&mut self.port)
    }

    fn on_oauth_authorize(&mut self, _provider: &str, _url: &str) {
        if let Some(count) = &self.oauth_authorizations {
            count.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[test]
fn settings_account_card_direct_sign_in_and_grouped_sections() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.open_settings();
    let app = TestApp::launch_with_state(390, 844, state);

    assert!(app.has_element("mobile.settings.row.account"));
    assert!(app.has_element("mobile.settings.row.appearance"));
    assert!(app.has_element("mobile.settings.row.font_style"));
    assert!(app.has_element("mobile.settings.row.language"));
    assert!(app.has_element("mobile.settings.row.workspace"));
    assert!(app.has_element("mobile.settings.row.plans_teams"));
    assert!(!app.has_element("mobile.settings.row.editor"));
    assert!(app.has_element("mobile.settings.row.experimental"));
    assert!(app.has_element("mobile.settings.group.9"));
    assert!(!app.has_element("mobile.settings.sign_out_btn"));

    // Font style opens the picker sheet (`Sans`, `Serif`, `Mono`) and applies the chosen option.
    app.click_id("mobile.settings.row.font_style");
    assert_eq!(
        app.read(|v| v.state.active_sheet),
        MobileSheet::FontStylePicker
    );
    app.update(|v, cx| {
        v.state.settle_animations(300.0);
        cx.notify();
    });
    app.click_id("mobile.sheet.setting.font_style.serif");
    assert_eq!(
        app.read(|v| v.state.settings.editor_font_style),
        playground::EditorFontStyle::Serif
    );
    assert_eq!(app.read(|v| v.state.active_sheet), MobileSheet::None);
    app.update(|v, cx| {
        v.state.settle_animations(700.0);
        cx.notify();
    });

    // Signed-out Account card click directly opens SignInSheet without intermediate hop.
    app.click_id("mobile.settings.row.account");
    assert_eq!(app.read(|v| v.state.active_sheet), MobileSheet::SignIn);

    // Signed-in state shows Account card, Editor version, Others links, and bottom Sign out once scrolled.
    app.update(|v, cx| {
        v.state.close_sheet(500.0);
        v.state.settle_animations(900.0);
        let origin = CanonicalOrigin::parse(v.state.cloud.official_cloud_url()).expect("origin");
        let scope = AccountScope {
            origin,
            user_id: "lin".to_string(),
        };
        v.state
            .register_signed_in_account(scope, "lin@example.com", "Pro", 900.0);
        v.state.settings_scroll_y = 500.0;
        cx.notify();
    });
    assert!(app.has_element("mobile.settings.row.editor_version"));
    assert!(app.has_element("mobile.settings.row.support_rate"));
    assert!(app.has_element("mobile.settings.row.support_invite"));
    assert!(app.has_element("mobile.settings.row.others_discord"));
    assert!(app.has_element("mobile.settings.row.others_github"));
    assert!(app.has_element("mobile.settings.row.others_website"));
    assert!(app.has_element("mobile.settings.row.others_privacy"));
    assert!(app.has_element("mobile.settings.row.others_terms"));
    assert!(app.has_element("mobile.settings.sign_out_btn"));
}

#[test]
fn sign_in_email_validation_blocks_invalid_and_dynamic_oauth_providers() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state
        .cloud
        .registry
        .add_probed_self_hosted_server(
            "self-1",
            "https://cloud.example.com",
            &affine_client::remote::ServerProbe {
                name: "Self".into(),
                version: "0.27.5".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: Some(vec![
                    affine_client::OAuthProvider::GitHub,
                    affine_client::OAuthProvider::Oidc,
                ]),
                config: None,
            },
        )
        .expect("add server");
    state.cloud.select_server("self-1");
    state.open_sign_in_sheet(None, None, None, 0.0);
    state.settle_animations(500.0);

    let preflight_calls = Arc::new(AtomicUsize::new(0));
    let code_calls = Arc::new(AtomicUsize::new(0));
    let app = TestApp::launch_with_state(390, 844, state);
    app.update(|v, _| {
        v.set_cloud_host(Box::new(CountingCloudHost {
            port: CountingSessionPort {
                preflight_calls: Arc::clone(&preflight_calls),
                code_calls: Arc::clone(&code_calls),
                methods: vec![LoginMethod::Password],
                pending_preflight: None,
                pending_oauth: None,
                magic_link_nonces: None,
                passwords: None,
            },
            oauth_authorizations: None,
        }));
    });

    // Dynamic OAuth buttons match server oauthProviders.
    assert!(app.has_element("mobile.sheet.sign_in.oauth.github"));
    assert!(app.has_element("mobile.sheet.sign_in.oauth.oidc"));
    assert!(!app.has_element("mobile.sheet.sign_in.oauth.google"));
    assert!(!app.has_element("mobile.sheet.sign_in.oauth.apple"));
    assert!(app.has_element("mobile.sheet.sign_in.add_server_btn"));

    // Invalid emails are rejected inline with zero preflight requests.
    for bad in ["not-an-email", "lin@localhost", "lin..a@example.com"] {
        app.update(|v, cx| {
            v.state.cloud.email_field.set(bad);
            v.state.cloud.sign_in_error = None;
            cx.notify();
        });
        app.click_id("mobile.sheet.sign_in.continue_btn");
        assert!(
            app.read(|v| v.state.cloud.sign_in_error.is_some()),
            "expected inline error for {bad:?}"
        );
        assert_eq!(preflight_calls.load(Ordering::SeqCst), 0);
    }

    // Valid email proceeds to password step.
    app.update(|v, cx| {
        v.state.cloud.email_field.set("lin@example.com");
        cx.notify();
    });
    app.click_id("mobile.sheet.sign_in.continue_btn");
    assert_eq!(preflight_calls.load(Ordering::SeqCst), 1);
    assert!(app.read(|v| matches!(
        v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
        Some(SignInStep::EnteringPassword { email }) if email == "lin@example.com"
    )));
    assert!(app.has_element("mobile.sheet.sign_in.toggle_password_btn"));
    assert!(app.has_element("mobile.sheet.sign_in.forgot_password_btn"));

    // Forgot password triggers SignInFlow::request_code into EnteringCode with Code focus & 60s cooldown.
    app.click_id("mobile.sheet.sign_in.toggle_password_btn");
    assert!(app.read(|v| v.state.cloud.sign_in_password_visible));
    app.click_id("mobile.sheet.sign_in.forgot_password_btn");
    assert_eq!(code_calls.load(Ordering::SeqCst), 1);
    assert!(app.read(|v| matches!(
        v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
        Some(SignInStep::EnteringCode { email, .. }) if email == "lin@example.com"
    )));
    assert_eq!(
        app.read(|v| v.state.cloud.sign_in_focused_field),
        SignInField::Code
    );
    assert!(!app.read(|v| v.state.cloud.sign_in_password_visible));
    assert!(app.has_element("mobile.sheet.sign_in.resend_btn"));

    // Early resend during 60s cooldown is blocked; after 61s idle, first tap sends code #2.
    app.click_id("mobile.sheet.sign_in.resend_btn");
    assert_eq!(code_calls.load(Ordering::SeqCst), 1);
    app.platform.advance_clock(Duration::from_secs(61));
    app.platform.run_until_parked();
    app.click_id("mobile.sheet.sign_in.resend_btn");
    assert_eq!(code_calls.load(Ordering::SeqCst), 2);

    // Going back to email preserves the typed email address.
    app.click_id("mobile.sheet.sign_in.change_email_btn");
    assert_eq!(
        app.read(|v| v.state.cloud.email_field.text.clone()),
        "lin@example.com"
    );
    assert!(app.read(|v| matches!(
        v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
        Some(SignInStep::Idle)
    )));
}

#[test]
fn sign_in_a11y_omits_oauth_nodes_when_server_disables_oauth() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state
        .cloud
        .registry
        .add_probed_self_hosted_server(
            "self-no-oauth",
            "https://private.example.com",
            &affine_client::remote::ServerProbe {
                name: "Private".into(),
                version: "0.27.5".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: Some(Vec::new()),
                config: None,
            },
        )
        .expect("add server");
    state.cloud.select_server("self-no-oauth");
    state.open_sign_in_sheet(None, None, None, 0.0);
    state.settle_animations(500.0);

    let app = TestApp::launch_with_state(390, 844, state);
    app.headless_win.request_frame();
    let oauth_nodes: Vec<String> = app.read(|v| {
        v.published_a11y_tree()
            .nodes
            .keys()
            .filter(|k| k.starts_with("mobile.sheet.sign_in.oauth."))
            .cloned()
            .collect()
    });
    assert!(
        oauth_nodes.is_empty(),
        "expected 0 OAuth a11y nodes, got {oauth_nodes:?}"
    );
}

#[test]
fn share_sheet_local_cross_doc_mode_isolation_and_cloud_fallback_guard() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    state.open_sheet(MobileSheet::Share, 0.0);
    state.settle_animations(500.0);

    let app = TestApp::launch_with_state(390, 844, state);
    app.click_id("mobile.sheet.share.local_mode.edgeless");
    app.click_id("mobile.sheet.share.copy_local_link_btn");
    let first = app
        .app
        .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("read clipboard");
    assert_eq!(
        first.as_str(),
        "affine://workspace/ws-mobile-rust/doc-arch?mode=edgeless"
    );
    assert!(app.read(|v| {
        v.state
            .collab
            .is_local_share_copied("ws-mobile-rust", "doc-arch")
    }));

    // Switching to another Page document resets mode to Page (omitting `?mode=page`) and clears copied.
    app.update(|v, cx| {
        v.state
            .open_doc("doc-sync", Origin::Direct(DirectKind::Home));
        v.state.open_sheet(MobileSheet::Share, 600.0);
        v.state.settle_animations(1000.0);
        cx.notify();
    });
    assert!(!app.read(|v| {
        v.state
            .collab
            .is_local_share_copied("ws-mobile-rust", "doc-sync")
    }));
    app.click_id("mobile.sheet.share.copy_local_link_btn");
    let second = app
        .app
        .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("read clipboard");
    assert_eq!(
        second.as_str(),
        "affine://workspace/ws-mobile-rust/doc-sync"
    );

    // Cloud workspace with `collab.share == None` never falls back into Enable AFFiNE Cloud.
    app.update(|v, cx| {
        v.state.active_workspace_mut().summary.is_cloud = true;
        v.state.collab.share = None;
        cx.notify();
    });
    assert!(!app.has_element("mobile.sheet.share.enable_cloud_btn"));
}

#[test]
fn search_create_doc_persists_to_bridge_and_respects_write_fence() {
    for fenced in [true, false] {
        let state = seed_showcase_state(Locale::Ar, ThemeMode::Dark, "2026-11-25");
        let app = TestApp::launch_with_state(390, 844, state);
        let title = "خطة المشروع";
        app.update(|v, cx| {
            let session = WorkspaceSession::new(
                "ws-mobile-rust",
                "lin",
                201,
                HostKind::Native,
                "local",
                "https://app.affine.pro",
                100,
            )
            .expect("session");
            v.attach_workspace_bridge(MobileWorkspaceBridge::new(session), 200)
                .expect("attach bridge");
            v.state.switch_tab(MobileTab::Search, 220.0);
            if fenced {
                v.state.cloud.local_write_fenced_ws_id =
                    Some(v.state.active_workspace_id().to_string());
            }
            v.state.search_query = title.into();
            cx.notify();
        });
        assert_eq!(app.has_element("mobile.search.create_doc_btn"), !fenced);
        assert_eq!(
            app.read(|v| {
                v.published_a11y_tree()
                    .nodes
                    .contains_key("mobile.search.create_doc_btn")
            }),
            !fenced
        );
        if !fenced {
            app.click_id("mobile.search.create_doc_btn");
            let detached = app.update(|v, _| {
                v.take_workspace_bridge(4000)
                    .expect("take")
                    .expect("bridge")
            });
            let saved: Vec<String> = detached
                .session()
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .expect("list pages")
                .into_iter()
                .map(|p| p.title)
                .collect();
            assert!(
                saved.iter().any(|s| s == title),
                "expected persisted title `{title}` in {saved:?}"
            );
        }
    }
}

#[test]
fn search_a11y_publishes_groups_cancel_and_create_in_arabic_rtl() {
    let mut state = seed_showcase_state(Locale::Ar, ThemeMode::Dark, "2026-11-25");
    let query = "مشروع";
    let ws = state.active_workspace_mut();
    ws.doc_mut("doc-arch").expect("doc").title = format!("{query} فريق");
    ws.collections.first_mut().expect("col").name = format!("{query} مجموعة");
    ws.tags.first_mut().expect("tag").1 = format!("{query} وسم");
    state.switch_tab(MobileTab::Search, 0.0);
    state.search_query = query.into();

    let app = TestApp::launch_with_state(430, 932, state);
    app.headless_win.request_frame();
    let nodes: Vec<String> = app.read(|v| {
        v.published_a11y_tree()
            .nodes
            .keys()
            .filter(|k| k.starts_with("mobile.search."))
            .cloned()
            .collect()
    });
    for prefix in [
        "mobile.search.hit.",
        "mobile.search.collection.",
        "mobile.search.tag.",
        "mobile.search.create_doc_btn",
        "mobile.search.cancel_btn",
    ] {
        assert!(
            nodes.iter().any(|k| k.starts_with(prefix)),
            "missing `{prefix}` in a11y nodes: {nodes:?}"
        );
    }
}

#[test]
fn share_sheet_local_workspace_enable_cloud_and_copy_link_without_export() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    state.open_sheet(MobileSheet::Share, 0.0);
    state.settle_animations(500.0);

    let app = TestApp::launch_with_state(390, 844, state);
    assert!(app.has_element("mobile.sheet.share.enable_cloud_btn"));
    assert!(app.has_element("mobile.sheet.share.local_mode.page"));
    assert!(app.has_element("mobile.sheet.share.local_mode.edgeless"));
    assert!(app.has_element("mobile.sheet.share.copy_local_link_btn"));
    assert!(!app.has_element("mobile.sheet.share.export_tab"));

    // Tapping Enable AFFiNE Cloud routes signed-out user to SignInSheet.
    app.click_id("mobile.sheet.share.enable_cloud_btn");
    assert_eq!(app.read(|v| v.state.active_sheet), MobileSheet::SignIn);
}

#[test]
fn search_cancel_grouped_results_and_create_doc_from_query() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.switch_tab(MobileTab::Search, 0.0);
    state.search_query = "Sync".to_string();

    let app = TestApp::launch_with_state(390, 844, state);
    assert!(app.has_element("mobile.search.cancel_btn"));
    assert!(app.has_element("mobile.search.results"));
    assert!(app.has_element("mobile.search.create_doc_btn"));

    // Clicking "Create doc" creates and opens a new doc with that exact title.
    app.click_id("mobile.search.create_doc_btn");
    let created_title = app.read(|v| {
        v.state
            .page_doc_id()
            .and_then(|id| v.state.doc_by_id(id))
            .map(|d| d.title.clone())
    });
    assert_eq!(created_title.as_deref(), Some("Sync"));

    // Returning to Search and tapping Cancel clears the query and navigates back.
    app.update(|v, cx| {
        v.state.switch_tab(MobileTab::Search, 600.0);
        v.state.search_query = "Offline".to_string();
        cx.notify();
    });
    app.click_id("mobile.search.cancel_btn");
    assert!(app.read(|v| v.state.search_query.is_empty()));
    assert_ne!(app.read(|v| v.state.route.clone()), MobileRoute::Search);
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test]
async fn search_create_doc_touch_and_a11y_persist_across_sqlite_cold_reopen() {
    use affine_client::SqliteWorkspaceStore;
    use affine_mobile::MobileA11yAction;

    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-search-create-reopen-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).expect("create temp sqlite dir");

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-search-reopen")
        .await
        .expect("open sqlite store");
    let session = store
        .load_workspace_session(
            "u-search",
            8081,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_000,
        )
        .await
        .expect("load workspace session");

    let mut state = seed_showcase_state(Locale::Ar, ThemeMode::Dark, "2026-11-25");
    affine_mobile::show_session_workspace(&mut state, &session);
    let app = TestApp::launch_with_state(390, 844, state);
    app.update(|v, cx| {
        v.attach_workspace_bridge(MobileWorkspaceBridge::new(session), 1_100)
            .expect("attach bridge");
        v.state.switch_tab(MobileTab::Search, 1_200.0);
        cx.notify();
    });

    // 1. Write-fenced workspace: both touch UI and screen-reader Activate must refuse writes.
    let fenced_title = "خطة محمية";
    app.update(|v, cx| {
        v.state.cloud.local_write_fenced_ws_id = Some(v.state.active_workspace_id().to_string());
        v.state.search_query = fenced_title.to_string();
        cx.notify();
    });
    assert!(
        !app.has_element("mobile.search.create_doc_btn"),
        "write-fenced search must not render touch create button"
    );
    assert!(
        !app.read(|v| v
            .published_a11y_tree()
            .nodes
            .contains_key("mobile.search.create_doc_btn")),
        "write-fenced search must not publish semantic create button"
    );
    let fenced_a11y_handled = app.update(|v, cx| {
        v.perform_a11y_action(
            "mobile.search.create_doc_btn",
            MobileA11yAction::Activate,
            cx,
        )
    });
    assert!(
        !fenced_a11y_handled,
        "write-fenced a11y create must return false"
    );
    let fenced_touch_doc = app.update(|v, _| v.create_doc_action(None, 1_250.0));
    assert!(
        fenced_touch_doc.is_empty(),
        "write-fenced touch create must return empty id"
    );
    let pages_while_fenced = app.read(|v| {
        v.workspace_bridge()
            .expect("bridge")
            .session()
            .directory()
            .lock_directory()
            .db()
            .root()
            .list_pages()
            .expect("list pages")
    });
    assert!(
        pages_while_fenced.is_empty(),
        "write-fenced workspace must perform zero directory writes"
    );

    // 2. Unfenced touch click creates and persists an Arabic-titled document.
    let touch_title = "خطة المشروع";
    app.update(|v, cx| {
        v.state.cloud.local_write_fenced_ws_id = None;
        v.state.search_query = touch_title.to_string();
        cx.notify();
    });
    assert!(app.has_element("mobile.search.create_doc_btn"));
    assert!(app.read(|v| {
        v.published_a11y_tree()
            .nodes
            .contains_key("mobile.search.create_doc_btn")
    }));
    app.click_id("mobile.search.create_doc_btn");
    let touch_doc_id = app
        .read(|v| v.state.page_doc_id().map(str::to_owned))
        .expect("touch click must open created doc");

    // 3. Unfenced screen-reader Activate creates and persists via the same bridged write path.
    let a11y_title = "ملاحظات الاجتماع";
    app.update(|v, cx| {
        v.state.switch_tab(MobileTab::Search, 2_000.0);
        v.state.search_query = a11y_title.to_string();
        cx.notify();
    });
    assert!(app.has_element("mobile.search.create_doc_btn"));
    assert!(app.read(|v| {
        v.published_a11y_tree()
            .nodes
            .contains_key("mobile.search.create_doc_btn")
    }));
    let a11y_handled = app.update(|v, cx| {
        v.perform_a11y_action(
            "mobile.search.create_doc_btn",
            MobileA11yAction::Activate,
            cx,
        )
    });
    assert!(a11y_handled, "a11y Activate on create_doc_btn must succeed");
    let a11y_doc_id = app
        .read(|v| v.state.page_doc_id().map(str::to_owned))
        .expect("a11y Activate must open created doc");
    assert_ne!(a11y_doc_id, touch_doc_id);

    // 4. Flush -> close original bridge & SQLite store -> cold-reopen fresh store & session.
    let mut detached = app
        .update(|v, _| v.take_workspace_bridge(4_000).expect("bridge present"))
        .expect("detach bridge");
    let written = store
        .flush_session_mutations(detached.session_mut(), None, 4_100)
        .await
        .expect("flush mutations to sqlite");
    assert!(written > 0, "search-created docs must flush to sqlite");
    store.checkpoint().await.expect("checkpoint sqlite");
    store.close().await;
    drop(detached);
    drop(app);

    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-search-reopen")
        .await
        .expect("cold-reopen sqlite store");
    let reloaded_session = reopened
        .load_workspace_session(
            "u-search",
            9091,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            5_000,
        )
        .await
        .expect("cold-reopen workspace session");
    let reloaded_pages = reloaded_session
        .directory()
        .lock_directory()
        .db()
        .root()
        .list_pages()
        .expect("list reloaded pages");

    assert!(
        reloaded_pages
            .iter()
            .any(|p| p.id.as_str() == touch_doc_id && p.title == touch_title),
        "touch-created doc ({touch_doc_id}, {touch_title}) must survive SQLite cold reopen; got {reloaded_pages:?}"
    );
    assert!(
        reloaded_pages
            .iter()
            .any(|p| p.id.as_str() == a11y_doc_id && p.title == a11y_title),
        "a11y-created doc ({a11y_doc_id}, {a11y_title}) must survive SQLite cold reopen; got {reloaded_pages:?}"
    );
    assert!(
        !reloaded_pages.iter().any(|p| p.title == fenced_title),
        "write-fenced title must not appear after cold reopen"
    );

    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[test]
fn render_optional_visual_evidence_when_requested() {
    let Ok(out_dir) = std::env::var("P3_M3A_EXTRA_SHOTS") else {
        return;
    };
    let out_path = std::path::PathBuf::from(out_dir);
    std::fs::create_dir_all(&out_path).expect("create shots dir");

    let save_shot = |name: &str, state: affine_mobile::MobileAppState| {
        let platform = HeadlessPlatform::new(390, 844, 2.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("register mobile fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(390.0), px(844.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .expect("open window");
            *handle_out.borrow_mut() = Some(win);
        });
        let win_handle = handle_cell.borrow_mut().take().expect("window handle");
        let headless_win = platform.windows().into_iter().next().expect("headless win");
        headless_win.request_frame();
        let img = app
            .update(|cx| {
                win_handle.update(cx, |_, window, _| window.render_to_image().expect("render"))
            })
            .expect("update");
        img.save(out_path.join(name)).expect("save png");
    };

    for (theme, suffix) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let mut settings = seed_showcase_state(Locale::En, theme, "2026-11-25");
        settings.open_settings();
        save_shot(&format!("settings-{suffix}.png"), settings);

        let mut sign_in_err = seed_showcase_state(Locale::En, theme, "2026-11-25");
        sign_in_err.open_sign_in_sheet(None, None, None, 0.0);
        sign_in_err.cloud.email_field.set("not-an-email");
        sign_in_err.cloud.sign_in_error = Some("Please enter a valid email address.".to_string());
        sign_in_err.settle_animations(500.0);
        save_shot(&format!("sign-in-error-{suffix}.png"), sign_in_err);

        let mut share_local = seed_showcase_state(Locale::En, theme, "2026-11-25");
        share_local.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        share_local.open_sheet(MobileSheet::Share, 0.0);
        share_local
            .collab
            .mark_local_share_copied("ws-mobile-rust", "doc-arch");
        share_local.settle_animations(500.0);
        save_shot(&format!("share-local-{suffix}.png"), share_local);
    }
}

#[test]
fn sign_in_preflight_receipts_follow_the_sheet_that_submitted_them() {
    let verification_code = || {
        Ok(LoginPreflight {
            attempt_id: "preflight-1".into(),
            methods: vec![LoginMethod::VerificationCode],
        })
    };
    for (scenario, reply, reopen, resubmit) in [
        ("old success", verification_code(), true, false),
        ("old error", Err(RemoteError::TransientNetwork), true, false),
        ("close only", verification_code(), false, false),
        ("new submission", verification_code(), true, true),
    ] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_settings();
        let app = TestApp::launch_with_state(390, 844, state);
        let pending = PendingReply::new();
        let preflight_calls = Arc::new(AtomicUsize::new(0));
        let code_calls = Arc::new(AtomicUsize::new(0));
        app.update(|v, _| {
            v.set_cloud_host(Box::new(CountingCloudHost {
                port: CountingSessionPort {
                    preflight_calls: Arc::clone(&preflight_calls),
                    code_calls: Arc::clone(&code_calls),
                    methods: vec![LoginMethod::VerificationCode],
                    pending_preflight: Some(Arc::clone(&pending)),
                    pending_oauth: None,
                    magic_link_nonces: None,
                    passwords: None,
                },
                oauth_authorizations: None,
            }));
        });

        app.click_id("mobile.settings.row.account");
        app.update(|v, cx| {
            v.state.cloud.email_field.set("old@example.com");
            cx.notify();
        });
        app.click_id("mobile.sheet.sign_in.continue_btn");
        assert_eq!(preflight_calls.load(Ordering::SeqCst), 1, "{scenario}");
        assert!(
            app.read(|v| v.state.cloud.cloud_request_in_flight),
            "{scenario}"
        );

        app.update(|v, cx| {
            v.state.close_sheet(0.0);
            v.state.settle_animations(1_000.0);
            cx.notify();
        });
        if reopen {
            app.click_id("mobile.settings.row.account");
            app.update(|v, cx| {
                v.state.cloud.email_field.set("new@example.com");
                cx.notify();
            });
        }

        PendingReply::resolve(&pending, reply);
        app.platform.run_until_parked();

        app.read(|v| {
            let cloud = &v.state.cloud;
            assert!(!cloud.cloud_request_in_flight, "{scenario}");
            assert_eq!(cloud.sign_in_error, None, "{scenario}");
            assert_eq!(
                cloud.sign_in_focused_field,
                SignInField::Email,
                "{scenario}"
            );
            if reopen {
                assert_eq!(v.state.active_sheet, MobileSheet::SignIn, "{scenario}");
                assert_eq!(cloud.email_field.text, "new@example.com", "{scenario}");
                assert_eq!(
                    cloud.sign_in_flow.as_ref().map(|flow| flow.step()),
                    Some(&SignInStep::Idle),
                    "{scenario}"
                );
            } else {
                assert_eq!(v.state.active_sheet, MobileSheet::None, "{scenario}");
                assert!(cloud.sign_in_flow.is_none(), "{scenario}");
            }
        });

        if resubmit {
            app.click_id("mobile.sheet.sign_in.continue_btn");
            assert_eq!(preflight_calls.load(Ordering::SeqCst), 2, "{scenario}");
            assert_eq!(code_calls.load(Ordering::SeqCst), 2, "{scenario}");
            app.read(|v| {
                let cloud = &v.state.cloud;
                assert!(!cloud.cloud_request_in_flight, "{scenario}");
                assert_eq!(cloud.sign_in_error, None, "{scenario}");
                assert_eq!(cloud.sign_in_focused_field, SignInField::Code, "{scenario}");
                assert!(matches!(
                    cloud.sign_in_flow.as_ref().map(|flow| flow.step()),
                    Some(SignInStep::EnteringCode { email, .. }) if email == "new@example.com"
                ));
            });
        }
    }
}

#[test]
fn shell_ime_reads_and_clears_the_active_fields_utf16_marked_range() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.route = MobileRoute::Search;
    state.search_query.clear();
    let app = TestApp::launch_with_state(390, 844, state);
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, window, cx| {
                let cases = [
                    (MobileSheet::None, SignInField::Email),
                    (MobileSheet::SignIn, SignInField::Email),
                    (MobileSheet::SignIn, SignInField::Password),
                    (MobileSheet::SignIn, SignInField::Code),
                    (MobileSheet::SignIn, SignInField::Captcha),
                    (MobileSheet::AddServer, SignInField::Email),
                    (MobileSheet::Members, SignInField::Email),
                ];
                for (sheet, field) in cases {
                    v.state.active_sheet = sheet;
                    v.state.cloud.sign_in_focused_field = field;
                    assert_eq!(v.marked_text_range(window, cx), None, "{sheet:?} {field:?}");
                    v.replace_and_mark_text_in_range(None, "中🐈", None, window, cx);
                    assert_eq!(
                        v.marked_text_range(window, cx),
                        Some(0..3),
                        "{sheet:?} {field:?}"
                    );
                }

                for sheet in [MobileSheet::DocActions, MobileSheet::WorkspaceSelector] {
                    v.state.active_sheet = sheet;
                    assert_eq!(v.marked_text_range(window, cx), None, "{sheet:?}");
                    v.replace_and_mark_text_in_range(None, "hidden", None, window, cx);
                    v.unmark_text(window, cx);
                    assert_eq!(v.state.search_query, "中🐈", "{sheet:?}");
                }

                // Keep each composition active while switching fields, then clear one at a time.
                for (sheet, field) in cases.into_iter().rev() {
                    v.state.active_sheet = sheet;
                    v.state.cloud.sign_in_focused_field = field;
                    assert_eq!(
                        v.marked_text_range(window, cx),
                        Some(0..3),
                        "{sheet:?} {field:?}"
                    );
                    v.unmark_text(window, cx);
                    assert_eq!(v.marked_text_range(window, cx), None, "{sheet:?} {field:?}");
                }
            })
        })
        .expect("exercise shell input handler");
}

#[test]
fn sign_in_replies_follow_the_server_that_submitted_them() {
    const SELF_HOSTED: &str = "self-1";
    const SELF_HOSTED_URL: &str = "https://cloud.example.com";

    #[derive(Clone, Copy, Debug)]
    enum Reply {
        OAuth,
        Code,
        Error,
    }

    let code_reply = || LoginPreflight {
        attempt_id: "preflight-1".into(),
        methods: vec![LoginMethod::VerificationCode],
    };
    let selections: [(&[&str], bool); 3] = [
        (&[DEFAULT_CLOUD_SERVER_ID], false),
        (&[DEFAULT_CLOUD_SERVER_ID, SELF_HOSTED], false),
        (&[SELF_HOSTED], true),
    ];
    for (servers, reply_is_current) in selections {
        for reply in [Reply::OAuth, Reply::Code, Reply::Error] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            state
                .cloud
                .registry
                .add_probed_self_hosted_server(
                    SELF_HOSTED,
                    SELF_HOSTED_URL,
                    &affine_client::remote::ServerProbe {
                        name: "Self".into(),
                        version: "0.27.5".into(),
                        captcha_required: false,
                        capabilities: None,
                        oauth_providers: Some(vec![affine_client::OAuthProvider::GitHub]),
                        config: None,
                    },
                )
                .expect("add test server");
            state.cloud.select_server(SELF_HOSTED);
            state.open_sign_in_sheet(None, None, None, 0.0);
            state.cloud.email_field.set("old@example.com");
            state.settle_animations(500.0);

            let app = TestApp::launch_with_state(390, 844, state);
            let email = PendingReply::new();
            let oauth = PendingReply::new();
            let authorizations = Arc::new(AtomicUsize::new(0));
            let preflight_calls = Arc::new(AtomicUsize::new(0));
            app.update(|v, _| {
                v.set_cloud_host(Box::new(CountingCloudHost {
                    port: CountingSessionPort {
                        preflight_calls: Arc::clone(&preflight_calls),
                        code_calls: Arc::new(AtomicUsize::new(0)),
                        methods: vec![LoginMethod::VerificationCode],
                        pending_preflight: (!matches!(reply, Reply::OAuth))
                            .then(|| Arc::clone(&email)),
                        pending_oauth: matches!(reply, Reply::OAuth).then(|| Arc::clone(&oauth)),
                        magic_link_nonces: None,
                        passwords: None,
                    },
                    oauth_authorizations: Some(Arc::clone(&authorizations)),
                }));
            });

            app.click_id(match reply {
                Reply::OAuth => "mobile.sheet.sign_in.oauth.github",
                _ => "mobile.sheet.sign_in.continue_btn",
            });
            assert!(app.read(|v| v.state.cloud.cloud_request_in_flight));
            for server in servers {
                app.click_id(&format!("mobile.sheet.sign_in.server.{server}"));
                app.read(|v| {
                    assert_eq!(v.state.cloud.selected_server_id, *server);
                    assert!(v.state.cloud.cloud_request_in_flight);
                });
            }

            match reply {
                Reply::OAuth => PendingReply::resolve(
                    &oauth,
                    Ok(OAuthStart {
                        authorization_url: format!("{SELF_HOSTED_URL}/oauth/github"),
                        state: "oauth-state".into(),
                    }),
                ),
                Reply::Code => PendingReply::resolve(&email, Ok(code_reply())),
                Reply::Error => PendingReply::resolve(&email, Err(RemoteError::TransientNetwork)),
            }
            app.platform.run_until_parked();

            let scenario = format!("{servers:?} {reply:?}");
            assert_eq!(
                authorizations.load(Ordering::SeqCst),
                usize::from(reply_is_current && matches!(reply, Reply::OAuth)),
                "{scenario}"
            );
            app.read(|v| {
                let cloud = &v.state.cloud;
                assert!(!cloud.cloud_request_in_flight, "{scenario}");
                assert_eq!(
                    cloud.sign_in_error.is_some(),
                    reply_is_current && matches!(reply, Reply::Error),
                    "{scenario}"
                );
                let flow = cloud.sign_in_flow.as_ref().expect("sign-in flow");
                match (reply_is_current, reply) {
                    (true, Reply::OAuth) => assert!(
                        matches!(flow.step(), SignInStep::WaitingOAuth { state, .. } if state == "oauth-state"),
                        "{scenario}"
                    ),
                    (true, Reply::Code) => assert!(
                        matches!(flow.step(), SignInStep::EnteringCode { email, .. } if email == "old@example.com"),
                        "{scenario}"
                    ),
                    _ => assert_eq!(flow.step(), &SignInStep::Idle, "{scenario}"),
                }
                let expected_focus = if reply_is_current && matches!(reply, Reply::Code) {
                    SignInField::Code
                } else {
                    SignInField::Email
                };
                assert_eq!(cloud.sign_in_focused_field, expected_focus, "{scenario}");
            });

            if !reply_is_current {
                let before = preflight_calls.load(Ordering::SeqCst);
                app.update(|v, cx| {
                    v.state.cloud.email_field.set("new@example.com");
                    cx.notify();
                });
                app.click_id("mobile.sheet.sign_in.continue_btn");
                assert_eq!(
                    preflight_calls.load(Ordering::SeqCst),
                    before + 1,
                    "{scenario}"
                );
                app.read(|v| {
                    let cloud = &v.state.cloud;
                    let flow = cloud.sign_in_flow.as_ref().expect("new sign-in flow");
                    let server = cloud.selected_server_entry().expect("selected server");
                    assert_eq!(
                        flow.origin(),
                        &CanonicalOrigin::parse(&server.base_url).unwrap()
                    );
                    assert!(
                        matches!(
                            flow.step(),
                            SignInStep::EnteringCode { email, .. } if email == "new@example.com"
                        ),
                        "{scenario}"
                    );
                    assert_eq!(cloud.sign_in_focused_field, SignInField::Code, "{scenario}");
                    assert!(!cloud.cloud_request_in_flight, "{scenario}");
                });
            }
        }
    }
}

#[test]
fn sign_in_magic_link_resend_sends_fresh_csprng_client_nonce_on_native() {
    use affine_client::PlatformKind;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-07");
    state.cloud.set_platform(PlatformKind::Ios);
    state.open_sign_in_sheet(None, None, None, 0.0);
    state.settle_animations(500.0);

    let magic_link_nonces = Arc::new(Mutex::new(Vec::new()));
    let app = TestApp::launch_with_state(390, 844, state);
    app.update(|v, cx| {
        v.set_cloud_host(Box::new(CountingCloudHost {
            port: CountingSessionPort {
                preflight_calls: Arc::new(AtomicUsize::new(0)),
                code_calls: Arc::new(AtomicUsize::new(0)),
                methods: vec![LoginMethod::Password],
                pending_preflight: None,
                pending_oauth: None,
                magic_link_nonces: Some(Arc::clone(&magic_link_nonces)),
                passwords: None,
            },
            oauth_authorizations: None,
        }));
        v.state.cloud.email_field.set("lin@example.com");
        cx.notify();
    });

    app.click_id("mobile.sheet.sign_in.continue_btn");
    assert!(app.read(|v| matches!(
        v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
        Some(SignInStep::EnteringPassword { email }) if email == "lin@example.com"
    )));

    // Initial magic-link send through MobileAppState on native sets a CSPRNG client_nonce.
    app.update(|v, cx| {
        let now_ms = v.clock_ms(cx) as i64;
        let mut port = CountingSessionPort {
            preflight_calls: Arc::new(AtomicUsize::new(0)),
            code_calls: Arc::new(AtomicUsize::new(0)),
            methods: vec![LoginMethod::Password],
            pending_preflight: None,
            pending_oauth: None,
            magic_link_nonces: Some(Arc::clone(&magic_link_nonces)),
            passwords: None,
        };
        rt.block_on(v.state.resend_magic_link_with_port(&mut port, now_ms))
            .expect("initial magic link");
        cx.notify();
    });
    assert!(app.has_element("mobile.sheet.sign_in.resend_btn"));

    // Wait past the 60s resend cooldown, repaint so the button re-enables, and click resend.
    app.platform.advance_clock(Duration::from_secs(61));
    app.update(|_, cx| cx.notify());
    app.click_id("mobile.sheet.sign_in.resend_btn");

    let recorded = magic_link_nonces.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    let first = recorded[0].as_deref().expect("first native nonce");
    let second = recorded[1].as_deref().expect("second native nonce");
    assert_eq!(first.len(), 36);
    assert_eq!(second.len(), 36);
    assert_ne!(first, second);
    assert!(app.read(|v| matches!(
        v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
        Some(SignInStep::WaitingMagicLink { client_nonce: Some(nonce), .. }) if nonce == second
    )));

    // Web platform clears the prior origin's sign-in flow and keeps `client_nonce` as `None`.
    app.update(|v, cx| {
        v.state.cloud.set_platform(PlatformKind::Web);
        assert!(v.state.cloud.sign_in_flow.is_none());
        v.state.open_sign_in_sheet(None, None, None, 124_000.0);
        v.state.cloud.email_field.set("lin@example.com");
        cx.notify();
    });
    app.click_id("mobile.sheet.sign_in.continue_btn");
    assert!(app.read(|v| matches!(
        v.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
        Some(SignInStep::EnteringPassword { email }) if email == "lin@example.com"
    )));
    app.update(|v, _| {
        let mut port = CountingSessionPort {
            preflight_calls: Arc::new(AtomicUsize::new(0)),
            code_calls: Arc::new(AtomicUsize::new(0)),
            methods: vec![LoginMethod::Password],
            pending_preflight: None,
            pending_oauth: None,
            magic_link_nonces: Some(Arc::clone(&magic_link_nonces)),
            passwords: None,
        };
        rt.block_on(v.state.resend_magic_link_with_port(&mut port, 125_000))
            .expect("web magic link resend");
    });
    let recorded = magic_link_nonces.lock().unwrap().clone();
    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[2], None);
}

#[test]
fn sign_in_and_add_server_fields_and_submit_buttons_clear_the_keyboard() {
    const WIDTH: u32 = 402;
    const HEIGHT: u32 = 874;
    const SAFE_TOP: f32 = 62.0;
    const IME_BOTTOM: f32 = 334.0;
    for (sheet, ids) in [
        (
            MobileSheet::AddServer,
            [
                "mobile.sheet.add_server.url_field",
                "mobile.sheet.add_server.connect_btn",
            ],
        ),
        (
            MobileSheet::SignIn,
            [
                "mobile.sheet.sign_in.email_field",
                "mobile.sheet.sign_in.continue_btn",
            ],
        ),
    ] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        if sheet == MobileSheet::AddServer {
            assert!(state.open_add_server_sheet(None, 0.0));
        } else {
            state.open_sign_in_sheet(None, None, None, 0.0);
        }
        state.settle_animations(1_000.0);
        let app = TestApp::launch_with_state(WIDTH, HEIGHT, state);
        app.update(|v, cx| {
            v.set_insets_override(Some(ui::WindowInsets {
                safe_area: ui::Edges {
                    top: px(SAFE_TOP),
                    bottom: px(34.0),
                    ..ui::Edges::default()
                },
                ime: ui::Edges {
                    bottom: px(IME_BOTTOM),
                    ..ui::Edges::default()
                },
                ..ui::WindowInsets::default()
            }));
            cx.notify();
        });
        for _ in 0..3 {
            app.headless_win.request_frame();
            app.platform.run_until_parked();
        }
        let bounds = app
            .app
            .update(|cx| {
                app.window_handle.update(cx, |v, window, _| {
                    let snap = window.frame_snapshot();
                    ids.map(|id| {
                        let frame = snap.elements[id].bounds;
                        let node = v.published_a11y_tree.nodes[id].bounds;
                        [(frame.y, frame.height), (node.y, node.height)]
                    })
                })
            })
            .expect("read bounds");
        for (id, rects) in ids.iter().zip(bounds) {
            for (y, height) in rects {
                assert!(
                    y >= SAFE_TOP && y + height <= HEIGHT as f32 - IME_BOTTOM,
                    "{sheet:?} {id}: {y}..{} is not between the safe area and the keyboard",
                    y + height
                );
            }
        }
    }
}

#[test]
fn add_server_and_sign_in_fields_submit_on_enter_and_return_and_paste_one_line() {
    struct PasswordHost {
        port: CountingSessionPort,
        vault: MemoryVault,
    }
    impl MobileCloudHost for PasswordHost {
        fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
            Some(&mut self.port)
        }

        fn session_and_vault(
            &mut self,
        ) -> Option<(
            &mut dyn SessionPort,
            &mut dyn affine_client::CredentialVault,
        )> {
            Some((&mut self.port, &mut self.vault))
        }
    }

    let key_enter = |app: &TestApp| {
        app.headless_win
            .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse("enter").expect("keystroke"),
                is_held: false,
                prefer_character_input: false,
            }));
        app.platform.run_until_parked();
        app.headless_win.request_frame();
    };
    let type_text = |app: &TestApp, text: &str| {
        app.app
            .update(|cx| {
                app.window_handle.update(cx, |v, window, cx| {
                    let len = v.text_length_utf16(window, cx).unwrap_or(0);
                    v.replace_text_in_range(Some(0..len), text, window, cx);
                })
            })
            .expect("type");
        app.platform.run_until_parked();
    };
    for submit in ["enter", "\n", "\r", "\r\n"] {
        // `Add server`: a pasted line break becomes a space, and the return adds the server.
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        assert!(state.open_add_server_sheet(None, 0.0));
        state.settle_animations(500.0);
        let app = TestApp::launch_with_state(390, 844, state);
        app.headless_win.request_frame();
        type_text(&app, "https://paste.example.com\r\n");
        assert_eq!(
            app.read(|v| v.state.cloud.server_url_field.text.clone()),
            "https://paste.example.com",
            "{submit:?}"
        );
        if submit == "enter" {
            key_enter(&app);
        } else {
            type_text(&app, submit);
        }
        app.read(|v| {
            assert_eq!(v.state.active_sheet, MobileSheet::SignIn, "{submit:?}");
            assert!(
                v.state
                    .cloud
                    .registry
                    .list()
                    .iter()
                    .any(|entry| entry.base_url.starts_with("https://paste.example.com")),
                "{submit:?}"
            );
        });

        // `Sign in`: the return sends the email and the password steps, as their buttons do, and
        // a pasted line break drops out of the email and the password.
        let passwords = Arc::new(Mutex::new(Vec::new()));
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_sign_in_sheet(None, None, None, 0.0);
        state.settle_animations(500.0);
        let preflight_calls = Arc::new(AtomicUsize::new(0));
        let app = TestApp::launch_with_state(390, 844, state);
        app.update(|v, _| {
            v.set_cloud_host(Box::new(PasswordHost {
                port: CountingSessionPort {
                    preflight_calls: Arc::clone(&preflight_calls),
                    code_calls: Arc::new(AtomicUsize::new(0)),
                    methods: vec![LoginMethod::Password],
                    pending_preflight: None,
                    pending_oauth: None,
                    magic_link_nonces: None,
                    passwords: Some(Arc::clone(&passwords)),
                },
                vault: MemoryVault::default(),
            }));
        });
        app.headless_win.request_frame();
        type_text(&app, "lin@example.com\n");
        assert_eq!(
            app.read(|v| v.state.cloud.email_field.text.clone()),
            "lin@example.com",
            "{submit:?}"
        );
        assert_eq!(preflight_calls.load(Ordering::SeqCst), 0, "{submit:?}");
        if submit == "enter" {
            key_enter(&app);
        } else {
            type_text(&app, submit);
        }
        app.platform.run_until_parked();
        assert_eq!(preflight_calls.load(Ordering::SeqCst), 1, "{submit:?}");
        app.read(|v| {
            assert!(
                matches!(
                    v.state.cloud.sign_in_step(),
                    Some(SignInStep::EnteringPassword { email }) if email == "lin@example.com"
                ),
                "{submit:?}: {:?}",
                v.state.cloud.sign_in_step()
            );
            assert_eq!(v.state.cloud.sign_in_error, None, "{submit:?}");
        });
        app.headless_win.request_frame();
        type_text(&app, "secret\r\n");
        assert_eq!(
            app.read(|v| v.state.cloud.password_field.text.clone()),
            "secret",
            "{submit:?}"
        );
        if submit == "enter" {
            key_enter(&app);
        } else {
            type_text(&app, submit);
        }
        app.platform.run_until_parked();
        assert_eq!(*passwords.lock().unwrap(), ["secret"], "{submit:?}");
    }
}

/// The primary pair of `button.css.ts` in `0.27.5` is `button/primary` under
/// `button/pureWhiteText` in both themes, and the selected journal day uses the same pair.
#[test]
fn primary_buttons_and_selected_journal_day_paint_button_primary_under_white_in_both_themes() {
    const TODAY: &str = "2026-11-25";
    fn open(state: &mut MobileAppState, sheet: MobileSheet) {
        state.open_sheet(sheet, 0.0);
        state.settle_animations(500.0);
    }
    fn sign_in_alice(state: &mut MobileAppState) -> AccountScope {
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".into(),
        };
        state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
        scope
    }
    /// The relative luminance of WCAG 2.
    fn luminance(color: ui_tokens::Rgba) -> f32 {
        let linear = |channel: u8| {
            let value = f32::from(channel) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }
    type Setup = fn(&mut MobileAppState);
    let cases: [(&str, Setup); 9] = [
        ("mobile.sheet.sign_in.continue_btn", |s| {
            open(s, MobileSheet::SignIn)
        }),
        ("mobile.sheet.notifications.sign_in", |s| {
            open(s, MobileSheet::Notifications)
        }),
        ("mobile.sheet.enable_cloud.start_btn", |s| {
            sign_in_alice(s);
            let id = s.active_workspace_id().to_string();
            s.start_enable_cloud_for_workspace(&id, None, 0.0);
            s.settle_animations(500.0);
        }),
        ("mobile.sheet.account.sign_in_btn", |s| {
            open(s, MobileSheet::Account)
        }),
        ("mobile.sheet.share.enable_cloud_btn", |s| {
            s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            open(s, MobileSheet::Share);
        }),
        ("mobile.sheet.add_server.connect_btn", |s| {
            open(s, MobileSheet::AddServer);
            s.cloud.server_url_field.text = "https://affine.example.com".into();
        }),
        ("mobile.sheet.sign_out.wait_btn", |s| {
            let scope = sign_in_alice(s);
            s.request_sign_out(&scope, 3, 0.0);
            s.settle_animations(500.0);
        }),
        ("mobile.page.not_found_back_btn", |s| {
            s.route = MobileRoute::Page("doc-does-not-exist".into());
        }),
        ("mobile.page.journal_strip.day.2026-11-25", |s| {
            s.open_doc("doc-journal", Origin::Direct(DirectKind::Home));
        }),
    ];
    for (theme, tokens) in [
        (ThemeMode::Light, &ui_tokens::LIGHT_THEME),
        (ThemeMode::Dark, &ui_tokens::DARK_THEME),
    ] {
        let fill = tokens.color("--affine-v2-button-primary").unwrap();
        let label = tokens.color("--affine-v2-button-pureWhiteText").unwrap();
        // The pair of `0.27.5` gives 3.17:1.
        let contrast = (luminance(label) + 0.05) / (luminance(fill) + 0.05);
        assert!((contrast - 3.17).abs() < 0.01, "{theme:?}: {contrast}");
        for (id, setup) in cases {
            let mut state = seed_showcase_state(Locale::En, theme, TODAY);
            setup(&mut state);
            let app = TestApp::launch_with_state(390, 844, state);
            assert!(app.has_element(id), "{theme:?} {id}");
            let (paint, white) = app
                .app
                .update(|cx| {
                    app.window_handle.update(cx, |_, window, _| {
                        let element = window.frame_snapshot().elements[id].clone();
                        let image = window.render_to_image().unwrap();
                        let white = image
                            .enumerate_pixels()
                            .filter(|(x, y, pixel)| {
                                element.bounds.contains_point(*x as f32, *y as f32)
                                    && pixel.0[..3]
                                        .iter()
                                        .zip([label.r, label.g, label.b])
                                        .all(|(a, b)| a.abs_diff(b) <= 12)
                            })
                            .count();
                        (element.paint, white)
                    })
                })
                .unwrap();
            assert_eq!(
                paint.and_then(|paint| paint.bg_rgba),
                Some([fill.r, fill.g, fill.b, fill.a]),
                "{theme:?} {id}"
            );
            assert!(white >= 4, "{theme:?} {id}: {white} label pixels");
        }
    }
}

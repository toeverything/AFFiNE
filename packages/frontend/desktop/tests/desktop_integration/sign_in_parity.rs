//! Desktop sign-in parity through the shell, renderer and host ports.

use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};

use affine_client::{
    ClientError,
    auth::{AccountCredentials, AuthEffect, CredentialVault, VaultError, VaultFuture},
    enable_cloud::SourceFuture,
    host::PlatformKind,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, LoginExchange, LoginMethod, LoginPreflight,
        OAuthStart, Quota, RefreshAttempt, RemoteError, RemoteFuture, RemoteWorkspace, ServerProbe,
        ServerProbePort, SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_desktop::{
    DesktopAppState, DesktopShellView,
    cloud::{
        DesktopAuthCallback, DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace,
        DesktopMigration, DesktopSignInAction as Action, ExternalUrlObserver,
    },
    register_desktop_fonts,
};
use affine_store::{AccountScope, CanonicalOrigin};
use anyhow::{Context as _, Result};
use serde_json::json;
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, FrameSnapshot,
    HeadlessPlatform, HeadlessWindow, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, PlatformWindow, ScrollDelta,
    ScrollEvent, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const EMAIL: &str = "desktop.shell.cloud_email";
const PASSWORD: &str = "desktop.shell.cloud_password";
const CODE: &str = "desktop.shell.cloud_code";
const ERROR: &str = "desktop.shell.cloud_error";
const RESEND: &str = "desktop.shell.cloud_resend";
const ADD: &str = "desktop.shell.cloud_add_server";
const BACK: &str = "desktop.shell.cloud_back";
const MODAL: &str = "desktop.shell.cloud_dialog";
const VISIBILITY: &str = "desktop.shell.cloud_password_visibility";

#[derive(Default)]
struct Server {
    methods: Vec<LoginMethod>,
    providers: Vec<&'static str>,
    probes: usize,
    preflights: usize,
    mails: usize,
    exchanges: usize,
    captcha: bool,
    fail_send: bool,
    fail_probe: bool,
    pending_send: Option<tokio::sync::oneshot::Receiver<()>>,
    last_password: Option<String>,
    last_code: Option<String>,
    last_probe_origin: Option<String>,
}

#[derive(Clone, Default)]
struct Host(Rc<RefCell<Server>>);

fn unsupported<T>() -> RemoteFuture<'static, T> {
    Box::pin(async { Err(RemoteError::ReadOnly) })
}

impl SessionPort for Host {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        let mut server = self.0.borrow_mut();
        server.preflights += 1;
        let methods = server.methods.clone();
        Box::pin(async move {
            Ok(LoginPreflight {
                attempt_id: "preflight".into(),
                methods,
            })
        })
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        proof: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        let mut server = self.0.borrow_mut();
        server.mails += 1;
        assert!(!server.captcha || proof.is_some());
        let pending = server.pending_send.take();
        let failure = server.fail_send;
        Box::pin(async move {
            if let Some(pending) = pending {
                pending.await.map_err(|_| RemoteError::TransientNetwork)?;
            }
            if failure {
                Err(RemoteError::TransientNetwork)
            } else {
                Ok("email-attempt".into())
            }
        })
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<&'a str>,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        unsupported()
    }
    fn start_oauth<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        unsupported()
    }
    fn exchange<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        let mut server = self.0.borrow_mut();
        server.exchanges += 1;
        match exchange {
            LoginExchange::Password { password, .. } => {
                server.last_password = Some(password);
            }
            LoginExchange::VerificationCode { code, attempt_id } => {
                assert_eq!(code, "012345");
                assert_eq!(attempt_id, "email-attempt");
                server.last_code = Some(code);
            }
            _ => {}
        }
        Box::pin(async { Err(RemoteError::SessionExpired) })
    }
    fn refresh<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        unsupported()
    }
    fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        unsupported()
    }
    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        unsupported()
    }
}

unsupported_settings_ports!(Host);

impl ServerProbePort for Host {
    fn probe<'a>(&'a mut self, origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        let mut server = self.0.borrow_mut();
        server.probes += 1;
        server.last_probe_origin = Some(origin.as_str().to_owned());
        if server.fail_probe {
            return Box::pin(async { Err(RemoteError::TransientNetwork) });
        }
        let providers: &[&str] = if origin.as_str() == "https://app.affine.pro" {
            &server.providers
        } else {
            &["OIDC"]
        };
        let config = json!({ "name": "AFFiNE Cloud", "oauthProviders": providers });
        let captcha_required = server.captcha;
        Box::pin(async move {
            Ok(ServerProbe {
                name: "AFFiNE Cloud".into(),
                version: "0.27.5".into(),
                captcha_required,
                capabilities: None,
                oauth_providers: None,
                config: Some(config),
            })
        })
    }
}

impl CatalogPort for Host {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        unsupported()
    }
    fn create_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        unsupported()
    }
    fn delete_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        unsupported()
    }
    fn account_profile<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, AccountProfile> {
        unsupported()
    }
    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        unsupported()
    }
}

impl CredentialVault for Host {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn load<'a>(&'a mut self, _: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async { Err(VaultError::NotFound) })
    }
    fn compare_and_swap(&mut self, _: Option<u64>, _: AccountCredentials) -> VaultFuture<'_, ()> {
        Box::pin(async { Err(VaultError::NotFound) })
    }
    fn remove<'a>(&'a mut self, _: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
        Box::pin(async { Err(VaultError::NotFound) })
    }
}

impl DesktopCloudHost for Host {
    fn apply_account_effect(&mut self, _: AuthEffect, _: i64) -> SourceFuture<'_, ()> {
        Box::pin(async { Err(ClientError::Store("Unexpected account effect.".into())) })
    }
    fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async { Ok(0) })
    }
    fn open_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        Box::pin(async { Err(RemoteError::ReadOnly.into()) })
    }
    fn prepare_migration<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async { Err(RemoteError::ReadOnly.into()) })
    }
    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        Box::pin(async { Err(RemoteError::ReadOnly.into()) })
    }
    fn open_authorization_url<'a>(&'a mut self, _: &'a str, _: &'a str) -> SourceFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly.into()) })
    }
}

struct Session {
    app: ApplicationHandle,
    platform: Rc<HeadlessPlatform>,
    window: HeadlessWindow,
    shell: WindowHandle<DesktopShellView>,
    host: Host,
    opened_urls: Rc<RefCell<Vec<String>>>,
}

impl Session {
    fn new(width: u32, height: u32, theme: ThemeMode, host: Host) -> Result<Self> {
        Self::with_platform_kind(width, height, theme, PlatformKind::Desktop, host)
    }

    fn with_platform_kind(
        width: u32,
        height: u32,
        theme: ThemeMode,
        platform_kind: PlatformKind,
        host: Host,
    ) -> Result<Self> {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let opened_urls: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded_urls = opened_urls.clone();
        let origin = CanonicalOrigin::parse("https://app.affine.pro")?;
        let controller = DesktopCloud::new(
            platform_kind,
            origin,
            Box::new(host.clone()),
            Box::new(host.clone()),
            Box::new(host.clone()),
        );
        let shell = app.update(|app| {
            app.set_global(ExternalUrlObserver(Box::new(move |url| {
                recorded_urls.borrow_mut().push(url.to_owned());
            })));
            register_desktop_fonts(app)?;
            app.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
                    ))),
                    ..Default::default()
                },
                |_, app| {
                    app.new(|cx| {
                        let state = DesktopAppState::seed_showcase(theme, "2026-11-28");
                        let mut shell = DesktopShellView::new(state, cx);
                        shell.attach_cloud(controller, cx);
                        shell
                    })
                },
            )
        })?;
        platform.run_until_parked();
        let window = platform
            .windows()
            .into_iter()
            .next()
            .context("Missing shell window")?;
        let session = Self {
            app,
            platform,
            window,
            shell,
            host,
            opened_urls,
        };
        session.open("")?;
        Ok(session)
    }

    fn open(&self, email: &str) -> Result<()> {
        self.app.update(|app| {
            self.shell.update(app, |shell, _, cx| {
                shell.open_cloud_sign_in(None, None, email.to_owned(), cx)
            })
        })?;
        self.platform.run_until_parked();
        Ok(())
    }

    fn action(&self, action: Action) -> Result<()> {
        self.app.update(|app| {
            self.shell
                .update(app, |shell, _, cx| shell.submit_cloud_sign_in(action, cx))
        })?;
        self.platform.run_until_parked();
        Ok(())
    }

    fn frame(&self) -> Result<FrameSnapshot> {
        self.window.request_frame();
        self.app.update(|app| {
            self.shell
                .update(app, |_, window, _| window.frame_snapshot().clone())
        })
    }

    fn click(&self, id: &str) -> Result<()> {
        let frame = self.frame()?;
        let bounds = frame
            .elements
            .get(id)
            .with_context(|| format!("Missing {id}"))?
            .bounds;
        self.window.simulate_click(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ));
        self.platform.run_until_parked();
        Ok(())
    }

    fn click_point(&self, x: f32, y: f32) {
        let position = point(px(x), px(y));
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        self.window.request_frame();
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn key(&self, key: &'static str) -> Result<()> {
        self.app.update(|app| {
            AnyWindowHandle::from(self.shell).update(app, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse(key).expect("valid test key"), cx);
            })
        })?;
        self.platform.run_until_parked();
        Ok(())
    }

    fn press_key(&self, key: &'static str) -> Result<()> {
        let keystroke = Keystroke::parse(key).expect("valid test key");
        self.window
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }));
        self.window
            .dispatch_input(PlatformInput::KeyUp(KeyUpEvent { keystroke }));
        self.platform.run_until_parked();
        Ok(())
    }

    fn input<T>(&self, use_input: impl FnOnce(&mut ui::PlatformInputHandler) -> T) -> Result<T> {
        self.window.request_frame();
        let mut window = self.window.clone();
        let mut input = window
            .take_input_handler()
            .context("Missing input handler")?;
        let result = use_input(&mut input);
        window.set_input_handler(input);
        Ok(result)
    }

    fn label(&self, id: &str) -> Result<String> {
        self.frame()?
            .elements
            .get(id)
            .and_then(|element| element.text.clone())
            .with_context(|| format!("Missing label for {id}"))
    }

    fn save(&self, path: &Path) -> Result<()> {
        self.window.request_frame();
        let image = self.app.update(|app| {
            self.shell
                .update(app, |_, window, _| window.render_to_image())
        })??;
        image.save(path)?;
        Ok(())
    }

    fn set_language(&self, lang: &str) -> Result<()> {
        self.app.update(|app| {
            self.shell.update(app, |shell, _, cx| {
                shell.state.display_language = lang.to_owned();
                cx.notify();
            })
        })?;
        self.platform.run_until_parked();
        Ok(())
    }
}

fn session(server: Server) -> Result<Session> {
    Session::new(
        1280,
        800,
        ThemeMode::Light,
        Host(Rc::new(RefCell::new(server))),
    )
}

#[test]
fn raw_email_validation_precedes_all_submission_requests() -> Result<()> {
    let session = session(Server::default())?;
    for (email, valid) in [
        ("a+b@example.com", true),
        ("\"a b\"@example.com", true),
        ("中文@example.com", true),
        ("a@[999.1.2.3]", true),
        ("a@-x.com", true),
        ("a..b@example.com", false),
        (" a@example.com", false),
        ("a@example.com ", false),
        ("a@localhost", false),
        ("a@x.c", false),
        ("a@中文.com", false),
        ("", false),
    ] {
        let (probes, preflights) = {
            let server = session.host.0.borrow();
            (server.probes, server.preflights)
        };
        session.action(Action::Email(email.into()))?;
        assert!(session.frame()?.elements.contains_key(EMAIL));
        let server = session.host.0.borrow();
        assert_eq!(
            server.preflights - preflights,
            usize::from(valid),
            "{email:?}"
        );
        if !valid {
            assert_eq!(server.probes, probes, "{email:?}");
            assert_eq!(session.label(ERROR)?, "Invalid email");
        }
        assert_eq!(server.mails, 0);
    }
    Ok(())
}

#[test]
fn password_takes_priority_and_empty_capabilities_send_no_mail() -> Result<()> {
    use LoginMethod::{MagicLink, Password};
    let session = session(Server::default())?;
    for (methods, step, mails) in [
        (vec![Password, MagicLink], PASSWORD, 0),
        (vec![Password], PASSWORD, 0),
        (vec![MagicLink], CODE, 1),
        (vec![], EMAIL, 0),
    ] {
        *session.host.0.borrow_mut() = Server {
            methods,
            ..Default::default()
        };
        session.open("")?;
        session.action(Action::Email("lin@example.com".into()))?;
        assert!(session.frame()?.elements.contains_key(step), "{step}");
        assert_eq!(session.host.0.borrow().mails, mails);
        assert_eq!(session.host.0.borrow().preflights, 1);
    }
    Ok(())
}

#[test]
fn providers_keep_server_order_and_match_form_width() -> Result<()> {
    let mut without_providers = None;
    for providers in [
        vec![],
        vec!["Google", "GitHub", "Apple"],
        vec!["Apple", "OIDC", "Google"],
    ] {
        let session = session(Server {
            providers: providers.clone(),
            ..Default::default()
        })?;
        let frame = session.frame()?;
        let email = &frame.elements[EMAIL].bounds;
        let mut end = 0.0;
        for (index, provider) in providers.iter().enumerate() {
            let row = &frame.elements[&format!("desktop.shell.cloud_oauth.{index}")];
            assert_eq!(
                row.text.as_deref(),
                Some(format!("Continue with {provider}").as_str())
            );
            assert!((email.width - row.bounds.width).abs() < 1.0);
            assert!(row.bounds.y > end);
            end = row.bounds.y + row.bounds.height;
        }
        assert!(
            !frame
                .elements
                .contains_key(&format!("desktop.shell.cloud_oauth.{}", providers.len()))
        );
        assert_eq!(
            frame.elements.contains_key("desktop.shell.cloud_or"),
            !providers.is_empty()
        );
        assert!(frame.elements[ADD].interactive);
        let height = frame.elements[MODAL].bounds.height;
        if providers.is_empty() {
            assert!(
                (height - 550.0).abs() <= 2.5,
                "Email-only modal height {height}"
            );
            without_providers = Some(height);
        } else {
            let base = without_providers.context("Render the email-only case first")?;
            assert!(height > base, "4-provider modal height {height} <= {base}");
            assert!(height <= 652.0, "Modal maxHeight exceeded: {height}");
        }
    }
    Ok(())
}

#[test]
fn password_toggle_preserves_input_identity_selection_and_preedit() -> Result<()> {
    let session = session(Server {
        methods: vec![LoginMethod::Password, LoginMethod::MagicLink],
        ..Default::default()
    })?;
    session.action(Action::Email("lin@example.com".into()))?;
    session.click(PASSWORD)?;
    let secret = "sample-pass🔒";
    session.input(|input| {
        input.replace_text_in_range(None, secret);
        input.replace_and_mark_text_in_range(Some(0..0), "組", Some(0..1));
    })?;
    let input_state = || {
        session.input(|input| {
            (
                input.focus_id(),
                input
                    .selected_text_range(false)
                    .map(|selection| selection.range),
                input.marked_text_range(),
                input.text_for_range(0..6, &mut None),
            )
        })
    };
    let before = input_state()?;
    assert!(before.0.is_some() && before.2.is_some());
    assert_eq!(before.3.as_deref(), Some("••••••"));
    session.click(VISIBILITY)?;
    assert_eq!(session.label(VISIBILITY)?, "Hide password");
    assert_eq!(input_state()?, before);
    session.click(VISIBILITY)?;
    assert_eq!(session.label(VISIBILITY)?, "Show password");
    assert_eq!(input_state()?, before);
    assert!(!serde_json::to_string(&session.frame()?)?.contains(secret));
    assert!(session.frame()?.elements[PASSWORD].focused);
    Ok(())
}

#[test]
fn resend_uses_the_scheduler_and_a_failed_send_starts_no_cooldown() -> Result<()> {
    let session = session(Server {
        methods: vec![LoginMethod::MagicLink],
        fail_send: true,
        ..Default::default()
    })?;
    session.action(Action::Email("lin@example.com".into()))?;
    assert!(session.frame()?.elements.contains_key(EMAIL));
    assert!(!session.frame()?.elements.contains_key(RESEND));
    session.host.0.borrow_mut().fail_send = false;
    session.action(Action::Email("lin@example.com".into()))?;
    assert_eq!(session.host.0.borrow().mails, 2);
    let mut last = 0;
    for (at, label) in [
        (0, "Resend in 60s"),
        (1, "Resend in 60s"),
        (59_000, "Resend in 1s"),
        (59_999, "Resend in 1s"),
        (60_000, "Resend code"),
    ] {
        session
            .platform
            .advance_clock(Duration::from_millis(at - last));
        last = at;
        assert_eq!(session.label(RESEND)?, label);
        assert_eq!(session.frame()?.elements[RESEND].interactive, at == 60_000);
        if at < 60_000 {
            session.action(Action::SendCode)?;
            assert_eq!(session.host.0.borrow().mails, 2);
        }
    }
    session.click(RESEND)?;
    assert_eq!(session.host.0.borrow().mails, 3);
    session.action(Action::Code("０１２３４５".into()))?;
    assert_eq!(session.host.0.borrow().exchanges, 0);
    session.action(Action::Code("012345".into()))?;
    assert_eq!(session.host.0.borrow().exchanges, 1);
    Ok(())
}

#[test]
fn captcha_gates_mail_and_late_completion_keeps_a_closed_dialog_closed() -> Result<()> {
    let (send, pending) = tokio::sync::oneshot::channel();
    let session = session(Server {
        methods: vec![LoginMethod::MagicLink],
        captcha: true,
        pending_send: Some(pending),
        ..Default::default()
    })?;
    session.action(Action::Email("lin@example.com".into()))?;
    assert!(
        session
            .frame()?
            .elements
            .contains_key("desktop.shell.captcha")
    );
    assert_eq!(session.host.0.borrow().mails, 0);
    session.app.update(|app| {
        session.shell.update(app, |shell, _, cx| {
            shell
                .apply_auth_callback(
                    DesktopAuthCallback::Captcha(CaptchaProof::Turnstile {
                        token: "test-token".into(),
                    }),
                    cx,
                )
                .expect("captcha callback belongs to the current page")
                .detach();
        })
    })?;
    session.platform.run_until_parked();
    assert_eq!(session.host.0.borrow().mails, 1);
    session.click("desktop.shell.cloud_close")?;
    send.send(()).expect("pending mail");
    session.platform.run_until_parked();
    assert!(!session.frame()?.elements.contains_key(MODAL));
    session.open("new@example.com")?;
    session.platform.advance_clock(Duration::from_secs(61));
    assert!(session.frame()?.elements.contains_key(EMAIL));
    assert!(!session.frame()?.elements.contains_key(RESEND));
    Ok(())
}

#[test]
fn reopening_while_mail_is_pending_preserves_the_new_flow() -> Result<()> {
    for succeeds in [true, false] {
        let (send, pending) = tokio::sync::oneshot::channel();
        let session = session(Server {
            methods: vec![LoginMethod::MagicLink],
            pending_send: Some(pending),
            ..Default::default()
        })?;
        session.action(Action::Email("old@example.com".into()))?;
        assert_eq!(session.host.0.borrow().mails, 1);
        session.click("desktop.shell.cloud_close")?;
        assert!(!session.frame()?.elements.contains_key(MODAL));
        session.open("new@example.com")?;
        let frame = session.frame()?;
        assert!(frame.elements.contains_key(EMAIL));
        assert!(!frame.elements.contains_key(CODE));
        if succeeds {
            send.send(()).expect("pending mail");
        } else {
            drop(send);
        }
        session.platform.run_until_parked();
        let frame = session.frame()?;
        assert!(!frame.elements.contains_key(ERROR));
        assert!(!frame.elements.contains_key(CODE));
        assert_eq!(
            session
                .input(|input| input.text_for_range(0..250, &mut None))?
                .as_deref(),
            Some("new@example.com")
        );
        session.key("enter")?;
        assert!(session.frame()?.elements.contains_key(CODE));
        assert_eq!(session.host.0.borrow().mails, 2);
    }
    Ok(())
}

#[test]
fn initial_focus_and_tab_return_reveal_email_in_a_short_viewport() -> Result<()> {
    let host = Host(Rc::new(RefCell::new(Server {
        providers: vec!["Google", "GitHub", "Apple", "OIDC"],
        ..Default::default()
    })));
    let session = Session::new(390, 320, ThemeMode::Light, host)?;
    let check_visible = |stage: &str, frame: FrameSnapshot| {
        let input = &frame.elements[EMAIL];
        let viewport = input.content_mask;
        assert!(input.focused, "{stage}: {input:?}");
        assert!(input.bounds.y >= viewport.y);
        assert!(input.bounds.y + input.bounds.height <= viewport.y + viewport.height);
    };
    check_visible("initial", session.frame()?);
    session.key("shift-tab")?;
    assert!(!session.frame()?.elements[EMAIL].focused);
    let position = point(px(195.0), px(160.0));
    session
        .window
        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Default::default(),
        }));
    session
        .window
        .dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(600.0))),
            touch_phase: ui::TouchPhase::Moved,
            ..Default::default()
        }));
    let frame = session.frame()?;
    let input = &frame.elements[EMAIL];
    assert!(
        input.bounds.y + input.bounds.height > input.content_mask.y + input.content_mask.height
    );
    for _ in 0..8 {
        session.key("tab")?;
        let frame = session.frame()?;
        if frame.elements[EMAIL].focused {
            check_visible("tab return", frame);
            return Ok(());
        }
    }
    anyhow::bail!("Tab did not return to the email field");
}

#[test]
fn back_restores_the_draft_from_password_code_and_add_server() -> Result<()> {
    let session = session(Server {
        methods: vec![LoginMethod::Password, LoginMethod::MagicLink],
        ..Default::default()
    })?;
    let email = "lin@example.com";
    session.click(EMAIL)?;
    session.input(|input| input.replace_text_in_range(None, email))?;
    session.click(ADD)?;
    assert!(
        session
            .frame()?
            .elements
            .contains_key("desktop.shell.cloud_origin")
    );
    // The `0.27.5` sign-in dialog is `persistent`: `Escape` keeps the server step.
    session.key("escape")?;
    assert!(
        session
            .frame()?
            .elements
            .contains_key("desktop.shell.cloud_origin")
    );
    session.click(BACK)?;
    assert_eq!(
        session
            .input(|input| input.text_for_range(0..250, &mut None))?
            .as_deref(),
        Some(email)
    );
    session.key("enter")?;
    session.click(BACK)?;
    assert_eq!(
        session
            .input(|input| input.text_for_range(0..250, &mut None))?
            .as_deref(),
        Some(email)
    );
    session.key("enter")?;
    session.click("desktop.shell.cloud_send_link")?;
    session.click(BACK)?;
    assert_eq!(
        session
            .input(|input| input.text_for_range(0..250, &mut None))?
            .as_deref(),
        Some(email)
    );
    session.click(ADD)?;
    session.input(|input| input.replace_text_in_range(None, "https://notes.example.com/"))?;
    session.key("enter")?;
    assert_eq!(
        session.label("desktop.shell.cloud_oauth.0")?,
        "Continue with OIDC"
    );
    assert!(
        !session
            .frame()?
            .elements
            .contains_key("desktop.shell.cloud_oauth.1")
    );
    assert_eq!(
        session
            .input(|input| input.text_for_range(0..250, &mut None))?
            .as_deref(),
        Some(email)
    );
    Ok(())
}

#[test]
fn short_viewports_scroll_to_the_footer() -> Result<()> {
    for (width, height) in [(640, 480), (390, 320)] {
        let host = Host(Rc::new(RefCell::new(Server {
            providers: vec!["Google", "GitHub", "Apple", "OIDC"],
            ..Default::default()
        })));
        let session = Session::new(width, height, ThemeMode::Light, host)?;
        let frame = session.frame()?;
        let panel = frame.elements[MODAL].bounds;
        assert!(panel.height <= height as f32 - 32.0);
        let footer = "desktop.shell.cloud_privacy";
        let position = point(px(width as f32 / 2.0), px(height as f32 / 2.0));
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }));
        for _ in 0..2 {
            session
                .window
                .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.0), px(-360.0))),
                    touch_phase: ui::TouchPhase::Moved,
                    ..Default::default()
                }));
            session.platform.run_until_parked();
            session.window.request_frame();
        }
        let frame = session.frame()?;
        let link = &frame.elements[footer];
        assert!(link.bounds.y + link.bounds.height <= panel.y + panel.height);
        assert!(link.bounds.y >= panel.y);
        assert!(link.interactive);
    }
    Ok(())
}

#[test]
#[ignore = "set AFFINE_SIGN_IN_EVIDENCE to capture the offscreen gallery"]
fn render_sign_in_evidence() -> Result<()> {
    let out = std::env::var("AFFINE_SIGN_IN_EVIDENCE")?;
    let out = Path::new(&out);
    std::fs::create_dir_all(out)?;
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let host = Host(Rc::new(RefCell::new(Server {
            methods: vec![LoginMethod::Password, LoginMethod::MagicLink],
            providers: vec!["Google", "GitHub", "Apple"],
            ..Default::default()
        })));
        let session = Session::new(1280, 800, theme, host)?;
        session.save(&out.join(format!("after-email-{name}.png")))?;
        session.click("Continue with email")?;
        session.save(&out.join(format!("after-email-error-{name}.png")))?;
        session.click(EMAIL)?;
        session.input(|input| input.replace_text_in_range(None, "lin@example.com"))?;
        session.save(&out.join(format!("after-email-filled-{name}.png")))?;
        session.click(ADD)?;
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(32.0), px(32.0)),
                pressed_button: None,
                modifiers: Default::default(),
            }));
        session.save(&out.join(format!("after-selfhosted-{name}.png")))?;
        session.click("desktop.shell.cloud_origin")?;
        session.input(|input| input.replace_text_in_range(None, "https://selfhost.example.com"))?;
        session.click("Add server")?;
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(32.0), px(32.0)),
                pressed_button: None,
                modifiers: Default::default(),
            }));
        session.save(&out.join(format!("after-selfhosted-login-{name}.png")))?;
        session.click(BACK)?;
        session.action(Action::Email("lin@example.com".into()))?;
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(32.0), px(32.0)),
                pressed_button: None,
                modifiers: Default::default(),
            }));
        session.save(&out.join(format!("after-password-{name}.png")))?;
        session.click("desktop.shell.cloud_send_link")?;
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(32.0), px(32.0)),
                pressed_button: None,
                modifiers: Default::default(),
            }));
        session.save(&out.join(format!("after-magic-link-{name}.png")))?;
    }
    let host = Host(Rc::new(RefCell::new(Server {
        providers: vec!["Google", "GitHub", "Apple", "OIDC"],
        ..Default::default()
    })));
    Session::new(390, 320, ThemeMode::Light, host)?.save(&out.join("short-sign-in-focus.png"))?;
    Ok(())
}

#[test]
fn sign_in_visual_geometry_legal_copy_and_empty_email_validation() -> Result<()> {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let host = Host(Rc::new(RefCell::new(Server {
            methods: vec![LoginMethod::Password, LoginMethod::MagicLink],
            providers: vec!["Google", "GitHub", "Apple"],
            ..Default::default()
        })));
        let session = Session::new(1280, 800, theme, host)?;
        let frame = session.frame()?;
        let panel = frame.elements[MODAL].bounds;
        assert!(
            (panel.width - 400.0).abs() <= 1.0,
            "modal width {}",
            panel.width
        );
        assert!(
            (548.0..=652.0).contains(&panel.height),
            "modal height {} out of 550..=650 range",
            panel.height
        );
        let legal = &frame.elements["desktop.shell.cloud_legal_text"];
        assert!(
            legal.bounds.x >= panel.x + 36.0
                && legal.bounds.x + legal.bounds.width <= panel.x + panel.width - 36.0,
            "legal footer clipped or outside 40px inset: {:?} vs {:?}",
            legal.bounds,
            panel
        );
        let legal_text = session.label("desktop.shell.cloud_legal_text")?;
        assert!(legal_text.contains("Terms of Conditions and Privacy Policy."));
        assert!(!legal_text.contains("Privacy Policy ."));

        let skip_divider = &frame.elements["desktop.shell.cloud_skip_divider"];
        let continue_local = &frame.elements["desktop.shell.cloud_continue_local"];
        assert!(
            legal.bounds.y + legal.bounds.height <= skip_divider.bounds.y,
            "legal footer should sit above skip divider"
        );
        assert!(
            skip_divider.bounds.y + skip_divider.bounds.height <= continue_local.bounds.y,
            "skip divider should sit above continue local link"
        );

        session.click("Continue with email")?;
        assert_eq!(session.label(ERROR)?, "Invalid email");
    }
    Ok(())
}

#[test]
fn legal_links_ignore_corner_mouse_clicks_and_open_on_glyph_or_keyboard() -> Result<()> {
    let session = session(Server {
        providers: vec!["Google", "GitHub", "Apple"],
        ..Default::default()
    })?;
    let frame = session.frame()?;
    let legal = frame.elements["desktop.shell.cloud_legal_text"].bounds;

    // 1. Clicking corners and anchor div centers via mouse must not open URLs.
    let terms_bounds = frame.elements["desktop.shell.cloud_terms"].bounds;
    let privacy_bounds = frame.elements["desktop.shell.cloud_privacy"].bounds;
    for (x, y) in [
        (legal.x + 6.0, legal.y + legal.height - 6.0),
        (legal.x + legal.width - 6.0, legal.y + legal.height - 6.0),
        (legal.x + 12.0, legal.y + 8.0),
        (
            terms_bounds.x + terms_bounds.width / 2.0,
            terms_bounds.y + terms_bounds.height / 2.0,
        ),
        (
            privacy_bounds.x + privacy_bounds.width / 2.0,
            privacy_bounds.y + privacy_bounds.height / 2.0,
        ),
    ] {
        session.click_point(x, y);
    }
    assert!(
        session.opened_urls.borrow().is_empty(),
        "corner/anchor mouse clicks unexpectedly opened: {:?}",
        session.opened_urls.borrow()
    );

    // 2. Clicking the actual rendered link glyphs opens Terms and Privacy.
    let mut x = legal.x + 36.0;
    while x <= legal.x + legal.width - 36.0 {
        for y in [legal.y + legal.height * 0.50, legal.y + legal.height * 0.83] {
            session.click_point(x, y);
        }
        x += 8.0;
    }
    {
        let opened = session.opened_urls.borrow();
        assert!(
            opened.iter().any(|u| u == "https://affine.pro/terms"),
            "glyph click did not open terms (legal={legal:?}): {opened:?}"
        );
        assert!(
            opened.iter().any(|u| u == "https://affine.pro/privacy"),
            "glyph click did not open privacy (legal={legal:?}): {opened:?}"
        );
    }

    // 3. Keyboard Tab focus + Enter/Space activates terms and privacy anchors.
    session.opened_urls.borrow_mut().clear();
    let mut focused_terms = false;
    for _ in 0..16 {
        session.key("tab")?;
        if session.frame()?.elements["desktop.shell.cloud_terms"].focused {
            focused_terms = true;
            break;
        }
    }
    assert!(focused_terms, "Tab did not reach desktop.shell.cloud_terms");
    session.press_key("enter")?;
    assert_eq!(
        session.opened_urls.borrow().as_slice(),
        &["https://affine.pro/terms".to_owned()]
    );

    session.key("tab")?;
    assert!(
        session.frame()?.elements["desktop.shell.cloud_privacy"].focused,
        "Tab did not reach desktop.shell.cloud_privacy"
    );
    session.press_key("space")?;
    assert_eq!(
        session.opened_urls.borrow().as_slice(),
        &[
            "https://affine.pro/terms".to_owned(),
            "https://affine.pro/privacy".to_owned(),
        ]
    );
    Ok(())
}

#[test]
fn hosted_idle_sign_in_hides_skip_section_and_shows_back() -> Result<()> {
    let session = session(Server {
        providers: vec!["Google", "GitHub"],
        ..Default::default()
    })?;
    session.click(ADD)?;
    session.click("desktop.shell.cloud_origin")?;
    session.input(|input| input.replace_text_in_range(None, "https://selfhost.example.com"))?;
    session.click("Add server")?;

    let frame = session.frame()?;
    assert!(frame.elements.contains_key(EMAIL));
    assert!(
        !frame
            .elements
            .contains_key("desktop.shell.cloud_skip_divider")
    );
    assert!(
        !frame
            .elements
            .contains_key("desktop.shell.cloud_continue_local")
    );
    assert!(
        !frame
            .elements
            .contains_key("desktop.shell.cloud_add_server")
    );
    assert!(
        !frame
            .elements
            .contains_key("desktop.shell.cloud_legal_text")
    );
    assert!(frame.elements.contains_key(BACK));
    assert_eq!(session.label(BACK)?, "Back");

    session.click(BACK)?;
    let frame = session.frame()?;
    assert!(
        frame
            .elements
            .contains_key("desktop.shell.cloud_skip_divider")
    );
    assert!(
        frame
            .elements
            .contains_key("desktop.shell.cloud_continue_local")
    );
    Ok(())
}

#[test]
fn web_desktop_idle_sign_in_localizes_skip_hint_in_zh_hans() -> Result<()> {
    let host = Host(Rc::new(RefCell::new(Server {
        providers: vec!["Google", "GitHub"],
        ..Default::default()
    })));
    let session =
        Session::with_platform_kind(1280, 800, ThemeMode::Light, PlatformKind::Web, host)?;
    session.set_language("zh-Hans")?;
    let frame = session.frame()?;
    assert!(frame.elements.contains_key("desktop.shell.cloud_skip_hint"));
    assert_eq!(
        session.label("desktop.shell.cloud_skip_hint")?,
        "想要将数据保留在本地吗？"
    );
    Ok(())
}

#[test]
fn sign_in_modal_switches_en_zh_hans_and_fr_while_keeping_english_snapshot_ids() -> Result<()> {
    let session = session(Server {
        methods: vec![LoginMethod::Password, LoginMethod::MagicLink],
        providers: vec!["Google", "GitHub"],
        ..Default::default()
    })?;

    for (lang, title, email_lbl, email_ph, email_btn, add_srv, local, terms, privacy) in [
        (
            "en",
            "Sign in to AFFiNE",
            "Email",
            "Enter your email address",
            "Continue with email",
            "Connect to your AFFiNE server",
            "Start AFFiNE without an account",
            "Terms of Conditions",
            "Privacy Policy",
        ),
        (
            "zh-Hans",
            "登录 AFFiNE",
            "电子邮件",
            "请输入电子邮件地址",
            "以电子邮件继续",
            "连接到你的 AFFiNE 服务器",
            "略过登录直接启动AFFiNE",
            "条件条款",
            "隐私政策",
        ),
        (
            "fr",
            "Se connecter à AFFiNE",
            "Email",
            "Rentrer votre adresse mail",
            "Se connecter avec une adresse mail",
            "Se connecter à votre serveur AFFiNE",
            "Démarrer AFFiNE sans compte",
            "Conditions générales d'utilisation",
            "Politique de confidentialité",
        ),
    ] {
        session.set_language(lang)?;
        let frame = session.frame()?;
        for id in [
            MODAL,
            "desktop.shell.cloud_title",
            "desktop.shell.cloud_oauth.0",
            "desktop.shell.cloud_or",
            EMAIL,
            "desktop.shell.cloud_email.label",
            "Continue with email",
            ADD,
            "desktop.shell.cloud_continue_local",
            "desktop.shell.cloud_terms",
            "desktop.shell.cloud_privacy",
        ] {
            assert!(frame.elements.contains_key(id), "missing {id} for {lang}");
        }
        assert_eq!(session.label("desktop.shell.cloud_title")?, title);
        assert_eq!(
            session.label("desktop.shell.cloud_oauth.0")?,
            "Continue with Google"
        );
        assert_eq!(session.label("desktop.shell.cloud_or")?, "or");
        assert_eq!(session.label("desktop.shell.cloud_email.label")?, email_lbl);
        assert_eq!(session.label(EMAIL)?, email_ph);
        assert_eq!(session.label("Continue with email")?, email_btn);
        assert_eq!(session.label(ADD)?, add_srv);
        assert_eq!(session.label("desktop.shell.cloud_continue_local")?, local);
        assert_eq!(session.label("desktop.shell.cloud_terms")?, terms);
        assert_eq!(session.label("desktop.shell.cloud_privacy")?, privacy);
    }

    // Password page
    session.action(Action::Email("lin@example.com".into()))?;
    for (lang, pw_lbl, pw_btn, forgot, magic, back) in [
        (
            "en",
            "Password",
            "Sign in to AFFiNE",
            "Forgot password",
            "Sign in with magic link",
            "Back",
        ),
        (
            "zh-Hans",
            "密码",
            "登录 AFFiNE",
            "忘记密码",
            "使用魔法链接登录",
            "返回首页",
        ),
        (
            "fr",
            "Mot de passe",
            "Se connecter à AFFiNE",
            "Mot de passe oublié",
            "Se connecter avec le lien magique",
            "Retour à l'accueil",
        ),
    ] {
        session.set_language(lang)?;
        let frame = session.frame()?;
        assert!(frame.elements.contains_key(PASSWORD));
        assert!(frame.elements.contains_key("Sign in"));
        assert_eq!(session.label("desktop.shell.cloud_password.label")?, pw_lbl);
        assert_eq!(session.label(PASSWORD)?, pw_lbl);
        assert_eq!(session.label("Sign in")?, pw_btn);
        assert_eq!(
            session.label("desktop.shell.cloud_forgot_password")?,
            forgot
        );
        assert_eq!(session.label("desktop.shell.cloud_send_link")?, magic);
        assert_eq!(session.label(BACK)?, back);
    }

    // Code page
    session.click("desktop.shell.cloud_send_link")?;
    for (lang, code_lbl, code_btn, resend, use_pw) in [
        (
            "en",
            "Verification code",
            "Continue with code",
            "Resend in 60s",
            "sign in with password",
        ),
        (
            "zh-Hans",
            "验证码",
            "输入验证码",
            "在 60 秒后重新发送",
            "密码登录",
        ),
        (
            "fr",
            "Code de vérification",
            "Continuer avec le code",
            "Renvoyer dans 60 secondes",
            "connectez-vous avec votre mot de passe",
        ),
    ] {
        session.set_language(lang)?;
        let frame = session.frame()?;
        assert!(frame.elements.contains_key(CODE));
        assert!(frame.elements.contains_key("Verify code"));
        assert_eq!(session.label("desktop.shell.cloud_code.label")?, code_lbl);
        assert_eq!(session.label(CODE)?, code_lbl);
        assert_eq!(session.label("Verify code")?, code_btn);
        assert_eq!(session.label(RESEND)?, resend);
        assert_eq!(session.label("desktop.shell.cloud_use_password")?, use_pw);
    }

    // Add self-hosted server page
    session.click(BACK)?;
    session.click(ADD)?;
    for (lang, title, url_lbl, btn, back) in [
        (
            "en",
            "Self-hosted AFFiNE",
            "AFFiNE Server URL",
            "Connect",
            "Back",
        ),
        (
            "zh-Hans",
            "自托管 AFFiNE",
            "AFFiNE 服务器地址",
            "连接",
            "返回首页",
        ),
        (
            "fr",
            "AFFiNE auto-hébergé",
            "URL du serveur AFFiNE",
            "Se connecter",
            "Retour à l'accueil",
        ),
    ] {
        session.set_language(lang)?;
        let frame = session.frame()?;
        assert!(frame.elements.contains_key("desktop.shell.cloud_origin"));
        assert!(frame.elements.contains_key("Add server"));
        assert_eq!(session.label("desktop.shell.cloud_title")?, title);
        assert_eq!(session.label("desktop.shell.cloud_origin.label")?, url_lbl);
        assert_eq!(
            session.label("desktop.shell.cloud_origin")?,
            "https://your-server.com"
        );
        assert_eq!(session.label("Add server")?, btn);
        assert_eq!(session.label(BACK)?, back);
    }
    Ok(())
}

#[test]
fn hot_language_switch_preserves_password_code_and_server_drafts_in_place() -> Result<()> {
    // 1. Password draft preserved across zh-Hans -> fr
    let session = session(Server {
        methods: vec![LoginMethod::Password, LoginMethod::MagicLink],
        ..Default::default()
    })?;
    session.set_language("zh-Hans")?;
    session.action(Action::Email("lin@example.com".into()))?;
    session.click(PASSWORD)?;
    let pw_draft = "keep-my-pass-42";
    session.input(|input| input.replace_text_in_range(None, pw_draft))?;
    assert_eq!(session.label("desktop.shell.cloud_password.label")?, "密码");
    assert_eq!(session.label(PASSWORD)?, "密码");
    assert_eq!(session.label("Sign in")?, "登录 AFFiNE");
    assert!(session.frame()?.elements["Sign in"].interactive);

    session.set_language("fr")?;
    assert_eq!(
        session.label("desktop.shell.cloud_password.label")?,
        "Mot de passe"
    );
    assert_eq!(session.label(PASSWORD)?, "Mot de passe");
    assert_eq!(
        session.label("desktop.shell.cloud_forgot_password")?,
        "Mot de passe oublié"
    );
    assert_eq!(session.label("Sign in")?, "Se connecter à AFFiNE");
    assert!(session.frame()?.elements["Sign in"].interactive);
    assert_eq!(
        session
            .input(|input| input.text_for_range(0..pw_draft.len(), &mut None))?
            .as_deref(),
        Some("•••••••••••••••")
    );
    session.click("Sign in")?;
    assert_eq!(
        session.host.0.borrow().last_password.as_deref(),
        Some(pw_draft)
    );

    // 2. 6-digit code draft preserved across zh-Hans -> fr
    session.set_language("zh-Hans")?;
    session.open("")?;
    session.action(Action::Email("lin@example.com".into()))?;
    session.click("desktop.shell.cloud_send_link")?;
    session.click(CODE)?;
    let code_draft = "012345";
    session.input(|input| input.replace_text_in_range(None, code_draft))?;
    assert_eq!(session.label("desktop.shell.cloud_code.label")?, "验证码");
    assert_eq!(session.label(CODE)?, "验证码");
    assert_eq!(session.label("Verify code")?, "输入验证码");
    assert!(session.frame()?.elements["Verify code"].interactive);

    session.set_language("fr")?;
    assert_eq!(
        session.label("desktop.shell.cloud_code.label")?,
        "Code de vérification"
    );
    assert_eq!(session.label(CODE)?, "Code de vérification");
    assert_eq!(session.label("Verify code")?, "Continuer avec le code");
    assert!(session.frame()?.elements["Verify code"].interactive);
    assert_eq!(
        session
            .input(|input| input.text_for_range(0..32, &mut None))?
            .as_deref(),
        Some(code_draft)
    );
    session.click("Verify code")?;
    assert_eq!(
        session.host.0.borrow().last_code.as_deref(),
        Some(code_draft)
    );

    // 3. Self-hosted server URL draft preserved across zh-Hans -> fr
    session.set_language("zh-Hans")?;
    session.open("")?;
    session.click(ADD)?;
    session.click("desktop.shell.cloud_origin")?;
    let server_draft = "https://notes.example.com";
    session.input(|input| input.replace_text_in_range(None, server_draft))?;
    assert_eq!(
        session.label("desktop.shell.cloud_origin.label")?,
        "AFFiNE 服务器地址"
    );
    assert_eq!(session.label("Add server")?, "连接");
    assert!(session.frame()?.elements["Add server"].interactive);

    session.set_language("fr")?;
    assert_eq!(
        session.label("desktop.shell.cloud_origin.label")?,
        "URL du serveur AFFiNE"
    );
    assert_eq!(session.label("Add server")?, "Se connecter");
    assert_eq!(session.label(BACK)?, "Retour à l'accueil");
    assert!(session.frame()?.elements["Add server"].interactive);
    assert_eq!(
        session
            .input(|input| input.text_for_range(0..128, &mut None))?
            .as_deref(),
        Some(server_draft)
    );
    session.click("Add server")?;
    assert_eq!(
        session.host.0.borrow().last_probe_origin.as_deref(),
        Some(server_draft)
    );
    Ok(())
}

#[test]
fn add_server_probe_failure_localizes_and_hot_switches_in_place() -> Result<()> {
    let session = session(Server::default())?;
    session.set_language("zh-Hans")?;
    session.click(ADD)?;
    session.click("desktop.shell.cloud_origin")?;
    session.input(|input| input.replace_text_in_range(None, "https://selfhost.example.com"))?;
    session.host.0.borrow_mut().fail_probe = true;
    session.click("Add server")?;
    assert_eq!(session.label(ERROR)?, "无法连接至服务器。");

    session.set_language("fr")?;
    assert_eq!(
        session.label(ERROR)?,
        "Impossible de se connecter au serveur."
    );

    // Local endpoint syntax errors are preserved without being masked by server_error.
    session.open("")?;
    session.click(ADD)?;
    session.click("desktop.shell.cloud_origin")?;
    session.input(|input| input.replace_text_in_range(None, "not-a-valid-url"))?;
    session.click("Add server")?;
    assert!(session.label(ERROR)?.contains("invalid server URL"));
    Ok(())
}

#[test]
#[ignore = "set AFFINE_SIGN_IN_ZH_EVIDENCE to capture zh-Hans light and dark screenshots"]
fn render_zh_hans_sign_in_evidence() -> Result<()> {
    let out = std::env::var("AFFINE_SIGN_IN_ZH_EVIDENCE")?;
    let out = Path::new(&out);
    std::fs::create_dir_all(out)?;
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let host = Host(Rc::new(RefCell::new(Server {
            methods: vec![LoginMethod::Password, LoginMethod::MagicLink],
            providers: vec!["Google", "GitHub", "Apple"],
            ..Default::default()
        })));
        let session = Session::new(1280, 800, theme, host)?;
        session.set_language("zh-Hans")?;
        session.save(&out.join(format!("sign-in-zh-hans-{name}.png")))?;
    }
    Ok(())
}

//! Check when the desktop shell reads the sign-in server configuration.

use std::{cell::RefCell, rc::Rc};

use affine_client::{
    ClientError,
    auth::{
        AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    host::PlatformKind,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, LoginExchange, LoginMethod, LoginPreflight,
        OAuthStart, Quota, RefreshAttempt, RemoteError, RemoteFuture, RemoteWorkspace, ServerProbe,
        ServerProbePort, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_desktop::{
    DesktopAppState, DesktopShellView,
    cloud::{
        DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration,
        DesktopSignInAction as Action,
    },
    register_desktop_fonts,
};
use affine_store::{AccountScope, CanonicalOrigin};
use anyhow::{Context as _, Result};
use serde_json::json;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const OAUTH: &str = "desktop.shell.cloud_oauth.0";
const MODAL: &str = "desktop.shell.cloud_dialog";
const ERROR: &str = "desktop.shell.cloud_error";

#[derive(Default)]
struct Server {
    probes: usize,
    probe_origins: Vec<CanonicalOrigin>,
    profiles: usize,
    catalogs: usize,
    preflights: usize,
    next_probe: Option<tokio::sync::oneshot::Receiver<bool>>,
    stored: Option<AccountCredentials>,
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
        self.0.borrow_mut().preflights += 1;
        Box::pin(async {
            Ok(LoginPreflight {
                attempt_id: "preflight".into(),
                methods: vec![LoginMethod::Password],
            })
        })
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        unsupported()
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
        origin: &'a CanonicalOrigin,
        exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        assert!(matches!(exchange, LoginExchange::Password { .. }));
        Box::pin(async move {
            Ok(SessionGrant {
                scope: AccountScope {
                    origin: origin.clone(),
                    user_id: "lin".into(),
                },
                session: SessionInfo {
                    id: "session".into(),
                    current: true,
                    ..Default::default()
                },
                credentials: SessionCredentials::Tokens {
                    access_token: "test-access".into(),
                    refresh_token: "test-refresh".into(),
                    access_expires_at_ms: None,
                },
            })
        })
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
        if server.stored.is_some() && server.preflights == 0 {
            assert_eq!(server.profiles, 1);
            assert_eq!(server.catalogs, 1);
        }
        server.probes += 1;
        server.probe_origins.push(origin.clone());
        let next = server.next_probe.take();
        Box::pin(async move {
            if let Some(next) = next
                && !next.await.map_err(|_| RemoteError::TransientNetwork)?
            {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(ServerProbe {
                name: "AFFiNE Cloud".into(),
                version: "0.27.5".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: None,
                config: Some(json!({ "oauthProviders": ["GitHub"], "features": ["Sync"] })),
            })
        })
    }
}

impl CatalogPort for Host {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        self.0.borrow_mut().catalogs += 1;
        Box::pin(async { Ok(Vec::new()) })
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
    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        self.0.borrow_mut().profiles += 1;
        Box::pin(async move {
            Ok(AccountProfile {
                id: scope.user_id.clone(),
                email: None,
                name: None,
                avatar_url: None,
            })
        })
    }
    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        unsupported()
    }
}

impl CredentialVault for Host {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        Box::pin(async {
            Ok(self
                .0
                .borrow()
                .stored
                .iter()
                .map(|record| record.scope.clone())
                .collect())
        })
    }
    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            self.0
                .borrow()
                .stored
                .as_ref()
                .filter(|record| &record.scope == scope)
                .cloned()
                .ok_or(VaultError::NotFound)
        })
    }
    fn compare_and_swap(
        &mut self,
        expected: Option<u64>,
        record: AccountCredentials,
    ) -> VaultFuture<'_, ()> {
        let mut server = self.0.borrow_mut();
        assert_eq!(
            expected,
            server.stored.as_ref().map(|stored| stored.generation)
        );
        server.stored = Some(record);
        Box::pin(async { Ok(()) })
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

struct Shell {
    app: ApplicationHandle,
    platform: Rc<HeadlessPlatform>,
    window: HeadlessWindow,
    shell: WindowHandle<DesktopShellView>,
}

impl Shell {
    fn new(host: &Host) -> Result<Self> {
        Self::with_features(host, false)
    }

    fn with_features(host: &Host, use_at_start: bool) -> Result<Self> {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let origin = CanonicalOrigin::parse("https://app.affine.pro")?;
        let controller = DesktopCloud::new(
            PlatformKind::Desktop,
            origin,
            Box::new(host.clone()),
            Box::new(host.clone()),
            Box::new(host.clone()),
        );
        let shell = app.update(|app| {
            register_desktop_fonts(app)?;
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            app.open_window(options, |_, app| {
                app.new(|cx| {
                    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
                    let mut shell = DesktopShellView::new(state, cx);
                    if use_at_start {
                        use_server_features(&mut shell);
                    }
                    shell.attach_cloud(controller, cx);
                    shell
                })
            })
        })?;
        platform.run_until_parked();
        let window = platform
            .windows()
            .into_iter()
            .next()
            .context("Missing shell window")?;
        Ok(Self {
            app,
            platform,
            window,
            shell,
        })
    }

    fn open(&self, email: &str) -> Result<()> {
        self.app.update(|app| {
            self.shell.update(app, |shell, _, cx| {
                shell.open_cloud_sign_in(None, None, email.into(), cx);
            })
        })?;
        self.platform.run_until_parked();
        Ok(())
    }

    fn submit(&self, email: &str) -> Result<()> {
        self.app.update(|app| {
            self.shell.update(app, |shell, _, cx| {
                shell.submit_cloud_sign_in(Action::Email(email.into()), cx);
            })
        })?;
        self.platform.run_until_parked();
        Ok(())
    }

    /// Presses the close button: the `0.27.5` sign-in dialog is `persistent`, so `Escape` keeps it.
    fn close(&self) -> Result<()> {
        self.window.request_frame();
        let bounds = self
            .app
            .update(|app| {
                self.shell.update(app, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get("desktop.shell.cloud_close")
                        .map(|element| element.bounds)
                })
            })?
            .context("Missing close button")?;
        self.window.simulate_click(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ));
        self.platform.run_until_parked();
        Ok(())
    }

    fn element(&self, id: &str) -> Result<Option<Option<String>>> {
        self.window.request_frame();
        self.app.update(|app| {
            self.shell.update(app, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .map(|element| element.text.clone())
            })
        })
    }
}

fn use_server_features(shell: &mut DesktopShellView) {
    shell.configure(|slots| {
        slots.server_features();
    });
}

#[test]
fn sign_in_probe_serves_catalog_reads_and_late_feature_access() -> Result<()> {
    for (use_at_start, opening_succeeds) in [(true, false), (false, false), (true, true)] {
        let host = Host::default();
        let shell = Shell::with_features(&host, use_at_start)?;
        let (reply, next) = tokio::sync::oneshot::channel();
        host.0.borrow_mut().next_probe = Some(next);
        assert!(reply.send(opening_succeeds).is_ok());
        shell.open("")?;
        assert_eq!(host.0.borrow().probes, 1);
        shell.submit("lin@example.com")?;
        assert_eq!(host.0.borrow().probes, 2);
        shell.app.update(|cx| {
            shell.shell.update(cx, |view, _, cx| {
                view.submit_cloud_sign_in(Action::Password("test-password".into()), cx);
            })
        })?;
        shell.platform.run_until_parked();
        assert_eq!(host.0.borrow().catalogs, 1);
        assert_eq!(host.0.borrow().probes, 2);
        shell.app.update(|cx| {
            shell
                .shell
                .update(cx, |view, _, _| use_server_features(view))
        })?;
        shell.platform.run_until_parked();
        assert_eq!(host.0.borrow().probes, 2);
        shell.app.update(|cx| {
            shell.shell.update(cx, |view, _, cx| {
                view.web_cloud_online(cx);
            })
        })?;
        shell.platform.run_until_parked();
        assert_eq!(host.0.borrow().catalogs, 2);
        assert_eq!(host.0.borrow().probes, 2);
    }
    Ok(())
}

#[test]
fn startup_skips_provider_probe_and_open_shows_the_cached_response() -> Result<()> {
    let host = Host::default();
    let shell = Shell::new(&host)?;
    assert_eq!(host.0.borrow().probes, 0);
    assert_eq!(host.0.borrow().profiles, 0);
    assert_eq!(host.0.borrow().catalogs, 0);
    let (reply, next) = tokio::sync::oneshot::channel();
    host.0.borrow_mut().next_probe = Some(next);
    shell.open("")?;
    assert_eq!(host.0.borrow().probes, 1);
    assert_eq!(shell.element(OAUTH)?, None);
    assert!(reply.send(true).is_ok());
    shell.platform.run_until_parked();
    assert_eq!(
        shell.element(OAUTH)?,
        Some(Some("Continue with GitHub".into()))
    );
    shell.close()?;
    shell.open("")?;
    assert_eq!(host.0.borrow().probes, 1);
    assert_eq!(
        shell.element(OAUTH)?,
        Some(Some("Continue with GitHub".into()))
    );
    Ok(())
}

#[test]
fn restored_account_probes_its_origin_when_features_are_used() -> Result<()> {
    for use_at_start in [false, true] {
        let host = Host::default();
        let origin = CanonicalOrigin::parse("https://notes.example.com")?;
        host.0.borrow_mut().stored = Some(AccountCredentials {
            scope: AccountScope {
                origin: origin.clone(),
                user_id: "lin".into(),
            },
            generation: 1,
            session_epoch: 1,
            session: SessionInfo {
                id: "session".into(),
                device_name: None,
                platform: None,
                app_version: None,
                last_seen_at_ms: None,
                expires_at_ms: None,
                current: true,
            },
            credential: StoredCredential::Tokens {
                access_token: "test-token".into(),
                refresh_token: "test-refresh".into(),
                access_expires_at_ms: None,
            },
            pending_refresh: None,
            session_expired: false,
        });
        let shell = Shell::with_features(&host, use_at_start)?;
        if !use_at_start {
            assert_eq!(host.0.borrow().probes, 0);
            shell.app.update(|cx| {
                shell
                    .shell
                    .update(cx, |view, _, _| use_server_features(view))
            })?;
            shell.platform.run_until_parked();
        }
        assert_eq!(host.0.borrow().probe_origins, [origin]);
        assert_eq!(host.0.borrow().profiles, 1);
    }
    Ok(())
}

#[test]
fn failed_or_pending_probe_preserves_submission_and_dialog_navigation() -> Result<()> {
    for offline in [true, false] {
        let host = Host::default();
        let shell = Shell::new(&host)?;
        let (reply, next) = tokio::sync::oneshot::channel();
        host.0.borrow_mut().next_probe = Some(next);
        shell.open("first@example.com")?;
        let mut reopened_reply = None;
        if offline {
            assert!(reply.send(false).is_ok());
            shell.platform.run_until_parked();
            assert_eq!(shell.element(ERROR)?, None);
        } else {
            assert!(shell.element(MODAL)?.is_some());
            shell.close()?;
            assert_eq!(shell.element(MODAL)?, None);
            let (next_reply, reopened_next) = tokio::sync::oneshot::channel();
            reopened_reply = Some(next_reply);
            host.0.borrow_mut().next_probe = Some(reopened_next);
            shell.open("second@example.com")?;
            assert!(reply.send(true).is_err());
            assert_eq!(shell.element(OAUTH)?, None);
        }
        shell.submit("second@example.com")?;
        assert!(reopened_reply.is_none_or(|reply| reply.send(true).is_err()));
        assert_eq!(host.0.borrow().probes, if offline { 2 } else { 3 });
        assert_eq!(host.0.borrow().preflights, 1);
        assert!(shell.element("desktop.shell.cloud_password")?.is_some());
    }
    Ok(())
}

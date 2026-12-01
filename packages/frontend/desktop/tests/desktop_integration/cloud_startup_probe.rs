//! Check when the desktop shell reads the sign-in server configuration.

use std::{cell::RefCell, rc::Rc};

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
    preflights: usize,
    next_probe: Option<tokio::sync::oneshot::Receiver<bool>>,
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
        _: &'a CanonicalOrigin,
        _: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        unsupported()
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
    fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        let mut server = self.0.borrow_mut();
        server.probes += 1;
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
                config: Some(json!({ "oauthProviders": ["GitHub"] })),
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

struct Shell {
    app: ApplicationHandle,
    platform: Rc<HeadlessPlatform>,
    window: HeadlessWindow,
    shell: WindowHandle<DesktopShellView>,
}

impl Shell {
    fn new(host: &Host) -> Result<Self> {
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

#[test]
fn startup_skips_provider_probe_and_open_shows_the_cached_response() -> Result<()> {
    let host = Host::default();
    let shell = Shell::new(&host)?;
    assert_eq!(host.0.borrow().probes, 0);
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

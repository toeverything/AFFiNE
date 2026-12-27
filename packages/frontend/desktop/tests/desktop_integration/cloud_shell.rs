#[macro_use]
#[path = "../support/settings_ports.rs"]
mod settings_ports;

use std::{
    cell::RefCell,
    collections::BTreeMap,
    future::poll_fn,
    rc::Rc,
    sync::{Arc, Mutex},
    task::Poll,
};

use affine_client::{
    ClientError,
    auth::{AccountCredentials, AuthEffect, CredentialVault, VaultError, VaultFuture},
    enable_cloud::SourceFuture,
    host::PlatformKind,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, LoginExchange, LoginMethod, LoginPreflight,
        OAuthStart, Quota, RefreshAttempt, RemoteError, RemoteFuture, RemoteWorkspace, ServerProbe,
        ServerProbePort, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_desktop::{
    DesktopDocStore,
    cloud::{DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration},
    doc_store::WorkspaceBucket,
};
use affine_store::{AccountScope, CanonicalOrigin};

#[derive(Clone)]
pub(crate) struct PendingOnceCloudHost {
    pub(crate) account: AccountScope,
    inner: Rc<RefCell<Memory>>,
}

#[derive(Default)]
struct Memory {
    vault: BTreeMap<AccountScope, AccountCredentials>,
    preflight_polls: Vec<Poll<()>>,
    effects: Vec<AuthEffect>,
    #[cfg(test)]
    migration: Option<Rc<RefCell<tests::MoveMemory>>>,
    #[cfg(test)]
    fail_local_copy: bool,
    #[cfg(test)]
    fail_resume: Option<AccountScope>,
    #[cfg(test)]
    profile_errors: BTreeMap<AccountScope, RemoteError>,
    #[cfg(test)]
    workspace_requests: Vec<AccountScope>,
    #[cfg(test)]
    magic_link_nonces: Vec<Option<String>>,
}

impl PendingOnceCloudHost {
    pub(crate) fn new() -> Self {
        Self {
            account: AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                user_id: "alice".into(),
            },
            inner: Rc::new(RefCell::new(Memory::default())),
        }
    }

    pub(crate) fn controller(&self) -> DesktopCloud {
        DesktopCloud::new(
            PlatformKind::Desktop,
            self.account.origin.clone(),
            Box::new(self.clone()),
            Box::new(self.clone()),
            Box::new(self.clone()),
        )
    }
}

fn unsupported<T>() -> RemoteFuture<'static, T> {
    Box::pin(async { Err(RemoteError::ReadOnly) })
}

impl SessionPort for PendingOnceCloudHost {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        login: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(async move {
            assert_eq!(login, "alice@example.com");
            let mut first = true;
            poll_fn(|cx| {
                if std::mem::take(&mut first) {
                    self.inner.borrow_mut().preflight_polls.push(Poll::Pending);
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                self.inner
                    .borrow_mut()
                    .preflight_polls
                    .push(Poll::Ready(()));
                Poll::Ready(Ok(LoginPreflight {
                    attempt_id: "preflight".into(),
                    methods: vec![LoginMethod::VerificationCode, LoginMethod::MagicLink],
                }))
            })
            .await
        })
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async { Ok("email-challenge".to_owned()) })
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        nonce: Option<&'a str>,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        #[cfg(not(test))]
        let _ = nonce;
        #[cfg(test)]
        self.inner
            .borrow_mut()
            .magic_link_nonces
            .push(nonce.map(str::to_owned));
        Box::pin(async { Ok(()) })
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
        Box::pin(async move {
            let LoginExchange::VerificationCode { attempt_id, code } = exchange else {
                return Err(RemoteError::SessionExpired);
            };
            if attempt_id != "email-challenge" || code != "123456" {
                return Err(RemoteError::SessionExpired);
            }
            Ok(SessionGrant {
                scope: self.account.clone(),
                session: SessionInfo {
                    id: "test-session".into(),
                    device_name: None,
                    expires_at_ms: None,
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
        Box::pin(async { Ok(()) })
    }

    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        unsupported()
    }
}

impl CatalogPort for PendingOnceCloudHost {
    fn list_workspaces<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        #[cfg(test)]
        self.inner
            .borrow_mut()
            .workspace_requests
            .push(scope.clone());
        let _ = scope;
        Box::pin(async {
            Ok(vec![RemoteWorkspace {
                id: "cloud-project".into(),
                name: "Product Design".into(),
                read_only: false,
            }])
        })
    }

    fn create_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        seed: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        #[cfg(test)]
        if let Some(migration) = self.inner.borrow().migration.clone() {
            return Box::pin(async move {
                let mut data = migration.borrow_mut();
                assert!(data.prepared);
                data.creates += 1;
                data.seed = seed;
                Ok(RemoteWorkspace {
                    id: "cloud-copy".into(),
                    name: "AFFiNE Engineering".into(),
                    read_only: false,
                })
            });
        }
        let _ = seed;
        unsupported()
    }

    fn delete_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        unsupported()
    }

    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async move {
            #[cfg(test)]
            if let Some(error) = self.inner.borrow().profile_errors.get(scope) {
                return Err(error.clone());
            }
            Ok(AccountProfile {
                id: scope.user_id.clone(),
                email: Some(format!("{}@example.com", scope.user_id)),
                name: Some("Alice".into()),
                avatar_url: None,
            })
        })
    }

    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        unsupported()
    }
}

unsupported_settings_ports!(PendingOnceCloudHost);

impl ServerProbePort for PendingOnceCloudHost {
    fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(async move {
            #[cfg(not(test))]
            let _ = self;
            Ok(ServerProbe {
                name: "AFFiNE Cloud".into(),
                version: "canary".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: None,
                config: None,
            })
        })
    }
}

impl CredentialVault for PendingOnceCloudHost {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        Box::pin(async { Ok(self.inner.borrow().vault.keys().cloned().collect()) })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            self.inner
                .borrow()
                .vault
                .get(scope)
                .cloned()
                .ok_or(VaultError::NotFound)
        })
    }

    fn compare_and_swap(
        &mut self,
        expected: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'_, ()> {
        Box::pin(async move {
            let mut memory = self.inner.borrow_mut();
            let current = memory
                .vault
                .get(&next.scope)
                .map(|record| record.generation);
            if current != expected {
                return Err(VaultError::GenerationConflict { current });
            }
            memory.vault.insert(next.scope.clone(), next);
            Ok(())
        })
    }

    fn remove<'a>(&'a mut self, scope: &'a AccountScope, expected: u64) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            let mut memory = self.inner.borrow_mut();
            let current = memory.vault.get(scope).map(|record| record.generation);
            if current != Some(expected) {
                return Err(VaultError::GenerationConflict { current });
            }
            memory.vault.remove(scope);
            Ok(())
        })
    }
}

impl DesktopCloudHost for PendingOnceCloudHost {
    fn apply_account_effect(&mut self, effect: AuthEffect, _: i64) -> SourceFuture<'_, ()> {
        Box::pin(async move {
            let mut memory = self.inner.borrow_mut();
            #[cfg(test)]
            if memory.fail_local_copy && matches!(effect, AuthEffect::SaveLocalCopy { .. }) {
                return Err(ClientError::Store("Local copy did not reach disk".into()));
            }
            memory.effects.push(effect);
            #[cfg(test)]
            if let Some(AuthEffect::ResumeSync { scope, .. }) = memory.effects.last()
                && memory.fail_resume.as_ref() == Some(scope)
            {
                return Err(ClientError::Store("Cannot read saved sync data.".into()));
            }
            Ok(())
        })
    }

    fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async { Ok(2) })
    }

    fn open_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        Box::pin(async move {
            let store = DesktopDocStore::seed_showcase("2026-11-28");
            let session = affine_client::WorkspaceSession::new(
                id,
                &scope.user_id,
                12,
                affine_client::HostKind::Native,
                "test",
                scope.origin.as_str(),
                1,
            )?;
            let bucket = WorkspaceBucket {
                directory: store.directory,
                docs: store.docs,
                folder_rows: store.folder_rows,
                folder_cache: Default::default(),
                collections: store.collections,
                tag_colors: store.tag_colors,
                link_graph: store.link_graph,
            };
            Ok(DesktopCloudWorkspace {
                session: Arc::new(Mutex::new(session)),
                editor_updates: Default::default(),
                bucket,
            })
        })
    }

    fn prepare_migration<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        local_id: &'a str,
        name: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        #[cfg(test)]
        if let Some(migration) = self.inner.borrow().migration.clone() {
            let scope = scope.clone();
            let local_id = local_id.to_owned();
            let name = name.to_owned();
            return Box::pin(async move {
                Ok(tests::fixture_migration(scope, local_id, name, migration))
            });
        }
        let _ = (scope, local_id, name);
        Box::pin(async { Err(ClientError::Store("No fixture migration".into())) })
    }

    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        Box::pin(async { Ok("https://app.affine.pro/complete-sign-in".into()) })
    }

    fn open_authorization_url<'a>(&'a mut self, _: &'a str, _: &'a str) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use affine_client::{
        auth::AccountAccess,
        enable_cloud::{
            CloudCopySource, EnableCloudPhase, EnableCloudSnapshot, MigrationError, NoReferences,
            SourceBlob, SourceDoc, SwitchCommit, TargetView,
        },
        remote::{
            AuthorizedBlobSource, BlobPort, BlobReceipt, DocumentPeer, PeerInput,
            PeerTransportAction, PushUpdate,
        },
    };
    use affine_desktop::cloud::DesktopMigrationHost;
    use affine_desktop::{
        DesktopAppState, DesktopShellView, WebDesktopSignInIntent, cloud::DesktopSignInAction,
    };
    use affine_store::{
        CommitReceipt, DocAddress, PeerFailureReason, PeerOperation, PeerSyncEvent, PeerSyncState,
    };
    use std::time::Duration;
    use ui::{Application, HeadlessPlatform, WindowOptions, point, prelude::*, px};
    use ui_tokens::ThemeMode;

    #[test]
    fn desktop_sign_in_updates_the_shell_after_a_host_yields_pending() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let host = PendingOnceCloudHost::new();
        let shell = app.update(|app| {
            app.new(|cx| {
                let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
                let mut shell = DesktopShellView::new(state, cx);
                shell.attach_cloud(host.controller(), cx);
                shell
            })
        });
        platform.run_until_parked();
        app.update(|app| {
            shell.update(app, |shell, cx| {
                shell.open_cloud_sign_in(None, None, String::new(), cx);
                shell.submit_cloud_sign_in(
                    DesktopSignInAction::Email("alice@example.com".into()),
                    cx,
                );
            })
        });
        assert!(host.inner.borrow().preflight_polls.is_empty());
        platform.run_until_parked();
        assert_eq!(
            &host.inner.borrow().preflight_polls,
            &[Poll::Pending, Poll::Ready(())]
        );
        app.update(|app| {
            shell.update(app, |shell, cx| {
                shell.submit_cloud_sign_in(DesktopSignInAction::Code("123456".into()), cx);
            })
        });
        platform.run_until_parked();
        app.update(|app| {
            assert_eq!(
                shell.read(app).cloud_state().access(&host.account),
                AccountAccess::Active
            );
        });
        assert!(host.inner.borrow().vault.contains_key(&host.account));
        assert!(
            matches!(host.inner.borrow().effects.as_slice(), [AuthEffect::ResumeSync { scope, .. }] if scope == &host.account)
        );
    }

    #[tokio::test]
    async fn restore_loads_healthy_account_after_first_server_fails() -> anyhow::Result<()> {
        for (error, expected) in [
            (RemoteError::TransientNetwork, AccountAccess::Active),
            (RemoteError::SessionExpired, AccountAccess::ReauthRequired),
            (RemoteError::PermissionRevoked, AccountAccess::Sealed),
            (RemoteError::AccountDeleted, AccountAccess::Sealed),
        ] {
            let host = PendingOnceCloudHost::new();
            let mut original = host.controller();
            original.begin_sign_in(host.account.origin.clone(), None)?;
            original
                .sign_in(DesktopSignInAction::Email("alice@example.com".into()), 0)
                .await?;
            original
                .sign_in(DesktopSignInAction::Code("123456".into()), 0)
                .await?;
            let healthy = AccountScope {
                origin: CanonicalOrigin::parse("https://notes.example.com")?,
                user_id: "bob".into(),
            };
            assert!(host.account < healthy);
            {
                let mut memory = host.inner.borrow_mut();
                let mut credentials = memory.vault[&host.account].clone();
                credentials.scope = healthy.clone();
                memory.vault.insert(healthy.clone(), credentials);
                memory.profile_errors.insert(host.account.clone(), error);
                memory.workspace_requests.clear();
            }
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|app| {
                app.new(|cx| {
                    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
                    let mut shell = DesktopShellView::new(state, cx);
                    shell.attach_cloud(host.controller(), cx);
                    shell
                })
            });
            platform.run_until_parked();
            app.update(|app| {
                let state = shell.read(app).cloud_state();
                assert_eq!(state.access(&host.account), expected);
                assert_eq!(state.access(&healthy), AccountAccess::Active);
            });
            assert_eq!(host.inner.borrow().workspace_requests, [healthy]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn restore_keeps_both_catalogs_available_when_the_first_account_cannot_resume_sync()
    -> anyhow::Result<()> {
        for fail_resume in [false, true] {
            let host = PendingOnceCloudHost::new();
            let mut original = host.controller();
            original.begin_sign_in(host.account.origin.clone(), None)?;
            original
                .sign_in(DesktopSignInAction::Email("alice@example.com".into()), 0)
                .await?;
            original
                .sign_in(DesktopSignInAction::Code("123456".into()), 0)
                .await?;
            let healthy = AccountScope {
                origin: CanonicalOrigin::parse("https://notes.example.com")?,
                user_id: "bob".into(),
            };
            assert!(host.account < healthy);
            {
                let mut memory = host.inner.borrow_mut();
                let mut credentials = memory.vault[&host.account].clone();
                credentials.scope = healthy.clone();
                memory.vault.insert(healthy.clone(), credentials);
                memory.fail_resume = fail_resume.then(|| host.account.clone());
                memory.effects.clear();
                memory.workspace_requests.clear();
            }
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|app| {
                affine_desktop::register_desktop_fonts(app)?;
                app.open_window(WindowOptions::default(), |_, app| {
                    app.new(|cx| {
                        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
                        let mut shell = DesktopShellView::new(state, cx);
                        shell.open_cloud_sign_in(None, None, String::new(), cx);
                        shell.attach_cloud(host.controller(), cx);
                        shell
                    })
                })
            })?;
            platform.run_until_parked();
            let window = platform.windows().into_iter().next().unwrap();
            let snapshot = || {
                window.request_frame();
                app.update(|app| shell.update(app, |_, window, _| window.frame_snapshot().clone()))
            };
            let frame = snapshot()?;
            let notice = frame.elements.get("desktop.shell.cloud_error");
            if fail_resume {
                let notice = notice.and_then(|notice| notice.text.as_deref()).unwrap();
                assert!(notice.contains("alice"));
                assert!(notice.contains("Cannot read saved sync data."));
            } else {
                assert!(notice.is_none());
            }

            for id in [
                "desktop.shell.cloud_close",
                "desktop.sidebar.workspace_switcher",
            ] {
                let bounds = snapshot()?.elements[id].bounds;
                window.simulate_click(point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ));
                platform.run_until_parked();
            }
            let frame = snapshot()?;
            for scope in [&host.account, &healthy] {
                let workspace = format!(
                    "desktop.sidebar.cloud_workspace.{}",
                    ui::hash(&(scope, &"cloud-project".to_string()))
                );
                assert!(frame.elements.contains_key(&workspace), "{}", scope.user_id);
            }
            let memory = host.inner.borrow();
            assert_eq!(
                memory.workspace_requests,
                [host.account.clone(), healthy.clone()]
            );
            assert!(matches!(memory.effects.as_slice(), [
                    AuthEffect::ResumeSync { scope: first, .. },
                    AuthEffect::ResumeSync { scope: second, .. },
                ] if first == &host.account && second == &healthy));
        }
        Ok(())
    }

    #[test]
    fn initial_oauth_error_survives_cloud_restore_until_sign_in_reopens() -> anyhow::Result<()> {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let host = PendingOnceCloudHost::new();
        let shell = app.update(|app| {
            affine_desktop::register_desktop_fonts(app)?;
            app.open_window(ui::WindowOptions::default(), |_, app| {
                app.new(|cx| {
                    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
                    let mut shell = DesktopShellView::new(state, cx);
                    shell.apply_sign_in_intent(
                        None,
                        &WebDesktopSignInIntent {
                            email: Some("alice@example.com".into()),
                            provider: None,
                            redirect_path: None,
                        },
                        Some("denied"),
                        cx,
                    );
                    shell.attach_cloud(host.controller(), cx);
                    shell
                })
            })
        })?;
        platform.run_until_parked();
        let window = platform.windows().into_iter().next().unwrap();
        let error_is_visible = || {
            window.request_frame();
            app.update(|app| {
                shell.update(app, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.shell.cloud_error")
                })
            })
        };
        assert!(error_is_visible()?);
        app.update(|app| {
            shell.update(app, |shell, _, cx| {
                shell.open_cloud_sign_in(None, None, "bob@example.com".into(), cx);
            })
        })?;
        platform.run_until_parked();
        assert!(!error_is_visible()?);
        Ok(())
    }

    #[tokio::test]
    async fn failed_local_copy_keeps_the_account_and_credential() -> anyhow::Result<()> {
        let host = PendingOnceCloudHost::new();
        let mut controller = host.controller();
        controller.begin_sign_in(host.account.origin.clone(), None)?;
        controller
            .sign_in(DesktopSignInAction::Email("alice@example.com".into()), 0)
            .await?;
        controller
            .sign_in(DesktopSignInAction::Code("123456".into()), 0)
            .await?;
        host.inner.borrow_mut().fail_local_copy = true;
        let pending = controller
            .sign_out(
                &host.account,
                Some(affine_client::auth::SignOutChoice::SaveLocalCopyThenSignOut),
                0,
            )
            .await;
        assert!(pending.is_err());
        assert!(host.inner.borrow().vault.contains_key(&host.account));
        assert!(
            !host
                .inner
                .borrow()
                .effects
                .iter()
                .any(|effect| matches!(effect, AuthEffect::StopSync { .. }))
        );
        host.inner.borrow_mut().fail_local_copy = false;
        let progress = controller
            .sign_out(
                &host.account,
                Some(affine_client::auth::SignOutChoice::SaveLocalCopyThenSignOut),
                0,
            )
            .await?;
        assert!(matches!(
            progress,
            affine_client::auth::SignOutProgress::SignedOut { .. }
        ));
        assert!(!host.inner.borrow().vault.contains_key(&host.account));
        Ok(())
    }

    #[derive(Default)]
    pub(super) struct MoveMemory {
        fail_snapshot: bool,
        pub(super) prepared: bool,
        pub(super) creates: usize,
        pub(super) seed: Option<Vec<u8>>,
        root: Vec<u8>,
        page: Option<String>,
        activity: Arc<Mutex<MovePeerActivity>>,
        drive_calls: usize,
        snapshot: Vec<u8>,
        pushed: BTreeMap<DocAddress, Vec<u8>>,
        receipts: Vec<PeerSyncEvent>,
        phases: Vec<EnableCloudPhase>,
        fenced: bool,
        committed: Option<SwitchCommit>,
        finished: bool,
    }

    struct MoveSource {
        id: String,
        data: Rc<RefCell<MoveMemory>>,
    }

    impl CloudCopySource for MoveSource {
        fn local_workspace_id(&self) -> &str {
            &self.id
        }

        fn doc_versions(&mut self) -> SourceFuture<'_, Vec<(String, u64)>> {
            Box::pin(async {
                let mut docs = vec![(self.id.clone(), 1)];
                if let Some(page) = &self.data.borrow().page {
                    docs.push((page.clone(), 1));
                }
                Ok(docs)
            })
        }

        fn read_doc<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceDoc>> {
            Box::pin(async move {
                let data = self.data.borrow();
                Ok(
                    (self.id == key || data.page.as_deref() == Some(key)).then(|| SourceDoc {
                        version: 1,
                        update_v1: data.root.clone(),
                    }),
                )
            })
        }

        fn blob_keys(&mut self) -> SourceFuture<'_, Vec<String>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn read_blob<'a>(&'a mut self, _: &'a str) -> SourceFuture<'a, Option<SourceBlob>> {
            Box::pin(async { Ok(None) })
        }

        fn set_write_fence(&mut self, fenced: bool) -> SourceFuture<'_, ()> {
            Box::pin(async move {
                self.data.borrow_mut().fenced = fenced;
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct MovePeerActivity {
        pushes: usize,
        deletes: Vec<DocAddress>,
        sent_address: Option<DocAddress>,
    }

    struct MovePeer {
        writes: Vec<PushUpdate>,
        activity: Arc<Mutex<MovePeerActivity>>,
    }

    impl DocumentPeer for MovePeer {
        fn state(&self) -> PeerSyncState {
            PeerSyncState::Ready
        }
        fn pending_pushes(&self) -> usize {
            self.writes.len()
        }
        fn load(&mut self, _: DocAddress, _: i64) -> Result<(), RemoteError> {
            Ok(())
        }
        fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> Result<(), RemoteError> {
            Ok(())
        }
        fn push(&mut self, update: PushUpdate, _: i64) -> Result<(), RemoteError> {
            self.activity.lock().unwrap().pushes += 1;
            self.writes.push(update);
            Ok(())
        }
        fn subscribe(&mut self, _: &[DocAddress], _: i64) -> Result<(), RemoteError> {
            Ok(())
        }
        fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> Result<(), RemoteError> {
            Ok(())
        }
        fn delete(&mut self, address: DocAddress, _: i64) -> Result<(), RemoteError> {
            self.activity.lock().unwrap().deletes.push(address);
            Ok(())
        }
        fn discard(&mut self, _: &DocAddress) {}
        fn request_inventory(&mut self, _: i64) -> Result<(), RemoteError> {
            Ok(())
        }
        fn request_awareness(&mut self, _: DocAddress, _: i64) -> Result<(), RemoteError> {
            Ok(())
        }
        fn publish_awareness(
            &mut self,
            _: DocAddress,
            _: Vec<u8>,
            _: i64,
        ) -> Result<(), RemoteError> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            Vec::new()
        }
        fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> Result<(), RemoteError> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            self.writes.pop().map(|push| {
                self.activity.lock().unwrap().sent_address = Some(push.address);
                let mut frame = push.seq.0.to_le_bytes().to_vec();
                frame.extend_from_slice(&push.update_v1);
                PeerTransportAction::SendBinary(frame)
            })
        }
    }

    struct NoBlobs;
    impl BlobPort for NoBlobs {
        fn upload<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Vec<u8>,
        ) -> RemoteFuture<'a, BlobReceipt> {
            unsupported()
        }

        fn download<'a>(
            &'a mut self,
            _: &'a AuthorizedBlobSource,
            _: &'a str,
        ) -> RemoteFuture<'a, Vec<u8>> {
            unsupported()
        }

        fn delete<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, BlobReceipt> {
            unsupported()
        }
    }

    struct MoveTarget {
        data: Rc<RefCell<MoveMemory>>,
    }

    impl DesktopMigrationHost for MoveTarget {
        fn drive_peer<'a>(
            &'a mut self,
            peer: &'a mut dyn DocumentPeer,
            _: &'a str,
            now: i64,
        ) -> SourceFuture<'a, Vec<PeerSyncEvent>> {
            Box::pin(async move {
                let mut data = self.data.borrow_mut();
                data.drive_calls += 1;
                if let Some(PeerTransportAction::SendBinary(frame)) = peer.next_transport_action() {
                    let seq = u64::from_le_bytes(frame[..8].try_into().unwrap());
                    let address = data.activity.lock().unwrap().sent_address.take().unwrap();
                    data.pushed.insert(address.clone(), frame[8..].to_vec());
                    data.receipts.push(PeerSyncEvent::Committed {
                        receipt: CommitReceipt {
                            address,
                            seq: affine_store::LocalSeq(seq),
                        },
                        timestamp_ms: now,
                    });
                    // Keep the receipt pending for one full UI tick.
                    return Ok(Vec::new());
                }
                Ok(std::mem::take(&mut data.receipts))
            })
        }

        fn save_snapshot(&mut self, snapshot: EnableCloudSnapshot) -> SourceFuture<'_, ()> {
            Box::pin(async move {
                let mut data = self.data.borrow_mut();
                if data.fail_snapshot {
                    return Err(ClientError::Store("Snapshot did not reach disk".into()));
                }
                data.snapshot = serde_json::to_vec(&snapshot)
                    .map_err(|err| ClientError::Store(err.to_string()))?;
                data.prepared |= snapshot.phase == EnableCloudPhase::PendingConfirmation;
                data.phases.push(snapshot.phase);
                Ok(())
            })
        }

        fn read_root<'a>(&'a mut self, _: &'a str) -> SourceFuture<'a, Vec<u8>> {
            Box::pin(async { Ok(self.data.borrow().seed.clone().unwrap_or_default()) })
        }

        fn target_view<'a>(&'a mut self, _: &'a str) -> SourceFuture<'a, TargetView> {
            Box::pin(async {
                let data = self.data.borrow();
                assert!(data.fenced);
                assert!(!data.pushed.is_empty());
                Ok(TargetView {
                    docs: data.pushed.keys().cloned().collect(),
                    root_update_v1: data.pushed.values().next().cloned().unwrap_or_default(),
                    doc_updates_v1: BTreeMap::new(),
                })
            })
        }

        fn commit<'a>(&'a mut self, commit: &'a SwitchCommit) -> SourceFuture<'a, ()> {
            Box::pin(async move {
                let mut data = self.data.borrow_mut();
                assert!(data.fenced);
                data.committed = Some(commit.clone());
                data.phases.push(EnableCloudPhase::Cloud);
                Ok(())
            })
        }

        fn finish(&mut self, abandoned: Option<String>) -> SourceFuture<'_, ()> {
            Box::pin(async move {
                let mut data = self.data.borrow_mut();
                assert!(abandoned.is_none());
                assert!(!data.fenced);
                data.finished = true;
                Ok(())
            })
        }
    }

    pub(super) fn fixture_migration(
        scope: AccountScope,
        local_id: String,
        name: String,
        data: Rc<RefCell<MoveMemory>>,
    ) -> DesktopMigration {
        let activity = data.borrow().activity.clone();
        DesktopMigration::new(
            scope,
            name,
            Box::new(MoveSource {
                id: local_id,
                data: data.clone(),
            }),
            Box::new(MovePeer {
                writes: Vec::new(),
                activity,
            }),
            Box::new(NoBlobs),
            Box::new(NoReferences),
            Box::new(MoveTarget { data }),
        )
    }

    #[tokio::test]
    async fn terminal_delete_failure_survives_restart_without_peer_writes() -> anyhow::Result<()> {
        let local_id = "local-workspace";
        let page = "page-1";
        for reason in [
            PeerFailureReason::ReadOnly,
            PeerFailureReason::QuotaExceeded,
        ] {
            let app = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
            let root = app.store.directory.db().root().encode_update_v1()?;
            let data = Rc::new(RefCell::new(MoveMemory {
                root,
                page: Some(page.into()),
                ..MoveMemory::default()
            }));
            let mut catalog = PendingOnceCloudHost::new();
            catalog.inner.borrow_mut().migration = Some(data.clone());
            let mut migration = fixture_migration(
                catalog.account.clone(),
                local_id.into(),
                "Notes".into(),
                data.clone(),
            );

            migration.advance(&mut catalog, 0).await?;
            migration.advance(&mut catalog, 1).await?;
            data.borrow_mut().page = None;
            migration.advance(&mut catalog, 2).await?;
            let before: EnableCloudSnapshot = serde_json::from_slice(&data.borrow().snapshot)?;
            assert!(before.pending_deletes.contains(page));
            assert!(before.failure.is_none());
            let deleted = {
                let data = data.borrow();
                let activity = data.activity.lock().unwrap();
                assert_eq!(activity.deletes.len(), 1);
                activity.deletes[0].clone()
            };
            data.borrow_mut()
                .receipts
                .push(PeerSyncEvent::RequestFailed {
                    operation: PeerOperation::Delete,
                    address: Some(deleted),
                    reason: reason.clone(),
                });
            migration.advance(&mut catalog, 3).await?;
            assert!(migration.advance(&mut catalog, 4).await.is_err());
            drop(migration);

            let saved = serde_json::from_slice::<EnableCloudSnapshot>(&data.borrow().snapshot)?;
            assert_eq!(saved.failure, Some(MigrationError::Delete(reason)));
            let reopened = Rc::new(RefCell::new(MoveMemory {
                root: data.borrow().root.clone(),
                page: Some("new-page".into()),
                ..MoveMemory::default()
            }));
            let mut migration = fixture_migration(
                catalog.account.clone(),
                local_id.into(),
                "Notes".into(),
                reopened.clone(),
            );
            migration.restore(saved)?;
            assert!(migration.requires_cancel());
            assert!(migration.advance(&mut catalog, 5).await.is_err());
            let reopened = reopened.borrow();
            assert_eq!(reopened.drive_calls, 0);
            let activity = reopened.activity.lock().unwrap();
            assert!(activity.deletes.is_empty());
            assert_eq!(activity.pushes, 0);
        }
        Ok(())
    }

    #[test]
    fn migration_waits_for_snapshot_and_receipts_and_keeps_a_newly_selected_workspace()
    -> anyhow::Result<()> {
        use ui::{
            Bounds, Keystroke, PlatformWindow as _, WindowBounds, WindowOptions, point, px, size,
        };
        for (fail_snapshot, leave_source) in [(true, false), (false, false), (false, true)] {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
            let local_id = state.store.active_workspace().id.clone();
            let root = state.store.directory.db().root().encode_update_v1()?;
            let data = Rc::new(RefCell::new(MoveMemory {
                fail_snapshot,
                root,
                ..MoveMemory::default()
            }));
            let host = PendingOnceCloudHost::new();
            host.inner.borrow_mut().migration = Some(data.clone());
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|app| {
                affine_desktop::register_desktop_fonts(app)?;
                app.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, app| {
                        app.new(|cx| {
                            let mut shell = DesktopShellView::new(state, cx);
                            shell.attach_cloud(host.controller(), cx);
                            shell
                        })
                    },
                )
            })?;
            platform.run_until_parked();
            let window = platform.windows().into_iter().next().unwrap();
            let click = |id: &str| -> anyhow::Result<()> {
                window.request_frame();
                let bounds = app
                    .update(|app| {
                        shell.update(app, |_, window, _| {
                            window
                                .frame_snapshot()
                                .elements
                                .get(id)
                                .map(|element| element.bounds)
                        })
                    })?
                    .ok_or_else(|| anyhow::anyhow!("Missing control {id}"))?;
                window.simulate_click(point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ));
                platform.run_until_parked();
                Ok(())
            };
            click("desktop.sidebar.workspace_switcher")?;
            click("desktop.sidebar.enable_cloud")?;
            for (id, value) in [
                ("desktop.shell.cloud_email", "alice@example.com"),
                ("desktop.shell.cloud_code", "123456"),
            ] {
                click(id)?;
                window.request_frame();
                let mut platform_window = window.clone();
                let mut input = platform_window
                    .take_input_handler()
                    .ok_or_else(|| anyhow::anyhow!("No input handler for {id}"))?;
                input.replace_text_in_range(None, value);
                platform_window.set_input_handler(input);
                app.update(|app| {
                    ui::AnyWindowHandle::from(shell).update(app, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
                    })
                })?;
                platform.run_until_parked();
            }
            click("desktop.shell.cloud_enable")?;
            if !fail_snapshot {
                click("desktop.shell.cloud_close")?;
            }
            let other_id = if leave_source {
                click("desktop.sidebar.workspace_switcher")?;
                click("desktop.sidebar.create_workspace")?;
                window.request_frame();
                let mut platform_window = window.clone();
                let mut input = platform_window
                    .take_input_handler()
                    .ok_or_else(|| anyhow::anyhow!("No input handler for the workspace name"))?;
                input.replace_text_in_range(None, "Other");
                platform_window.set_input_handler(input);
                platform.run_until_parked();
                click("desktop.create_workspace_modal.create")?;
                assert!(!data.borrow().finished);
                let workspace = app.update(|app| {
                    shell.update(app, |shell, _, _| {
                        shell.state().store.active_workspace().clone()
                    })
                })?;
                assert_ne!(workspace.id, local_id);
                assert_eq!(workspace.kind, affine_desktop::WorkspaceKind::Local);
                Some(workspace.id)
            } else {
                None
            };
            for _ in 0..6 {
                platform.advance_clock(Duration::from_secs(1));
                platform.run_until_parked();
            }
            let active = app.update(|app| {
                shell.update(app, |shell, _, _| {
                    shell.state().store.active_workspace().clone()
                })
            })?;
            let move_ = data.borrow();
            if fail_snapshot {
                assert_eq!(move_.creates, 0);
                assert!(!move_.finished);
                assert_eq!(active.id, local_id);
            } else {
                assert_eq!(move_.creates, 1);
                assert!(move_.finished);
                assert!(!move_.fenced);
                assert_eq!(move_.phases.last(), Some(&EnableCloudPhase::Cloud));
                assert_eq!(
                    move_.committed.as_ref().unwrap().remote_workspace_id,
                    "cloud-copy"
                );
                if let Some(other_id) = other_id {
                    assert_eq!(active.id, other_id);
                    let cloud_workspace = format!(
                        "desktop.sidebar.cloud_workspace.{}",
                        ui::hash(&(&host.account, &"cloud-copy".to_owned()))
                    );
                    click("desktop.sidebar.workspace_switcher")?;
                    click(&cloud_workspace)?;
                    let selected = app.update(|app| {
                        shell.update(app, |shell, _, _| {
                            shell.state().store.active_workspace().clone()
                        })
                    })?;
                    assert_eq!(selected.kind, affine_desktop::WorkspaceKind::Cloud);
                } else {
                    assert_eq!(active.kind, affine_desktop::WorkspaceKind::Cloud);
                    assert_ne!(active.id, local_id);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn desktop_cloud_magic_link_uses_uuid_v4_nonce_on_native_and_none_on_web() {
        fn is_lowercase_uuid_v4(value: &str) -> bool {
            let bytes = value.as_bytes();
            bytes.len() == 36
                && bytes[8] == b'-'
                && bytes[13] == b'-'
                && bytes[18] == b'-'
                && bytes[23] == b'-'
                && bytes[14] == b'4'
                && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
                && bytes.iter().enumerate().all(|(idx, b)| {
                    matches!(idx, 8 | 13 | 18 | 23) || matches!(b, b'0'..=b'9' | b'a'..=b'f')
                })
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (platform, expect_nonce) in [(PlatformKind::Desktop, true), (PlatformKind::Web, false)]
        {
            let host = PendingOnceCloudHost::new();
            let mut cloud = DesktopCloud::new(
                platform,
                host.account.origin.clone(),
                Box::new(host.clone()),
                Box::new(host.clone()),
                Box::new(host.clone()),
            );
            cloud
                .begin_sign_in(host.account.origin.clone(), None)
                .unwrap();
            rt.block_on(cloud.sign_in(
                affine_desktop::cloud::DesktopSignInAction::Email("alice@example.com".into()),
                0,
            ))
            .unwrap();
            rt.block_on(cloud.sign_in(
                affine_desktop::cloud::DesktopSignInAction::MagicLink,
                affine_client::auth::RESEND_COOLDOWN_MS,
            ))
            .unwrap();
            let nonces = host.inner.borrow().magic_link_nonces.clone();
            assert_eq!(nonces.len(), 1, "{platform:?}");
            if expect_nonce {
                let nonce = nonces[0].as_deref().expect("native desktop nonce");
                assert!(is_lowercase_uuid_v4(nonce), "{platform:?}: {nonce}");
            } else {
                assert_eq!(nonces[0], None, "{platform:?}");
            }
        }
    }
}

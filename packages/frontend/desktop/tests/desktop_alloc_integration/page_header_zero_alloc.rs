//! Allocation-counted regression tests for page-header permission queries, pane locks, and
//! steady-frame `properties_table` rendering across local and cloud workspaces.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    hint::black_box,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    Scope, WorkspaceSession,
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
    DesktopAppState, DesktopRoute, DesktopShellView, DocViewMode,
    cloud::{
        DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration,
        DesktopSignInAction,
    },
    doc_store::WorkspaceBucket,
    register_desktop_fonts,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

fn cloud_origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://cloud.example.com").expect("origin")
}

fn cloud_scope() -> AccountScope {
    AccountScope {
        origin: cloud_origin(),
        user_id: "alice".into(),
    }
}

#[derive(Clone)]
struct MockCloud {
    read_only: Rc<RefCell<bool>>,
    vault: Rc<RefCell<BTreeMap<AccountScope, AccountCredentials>>>,
}

impl MockCloud {
    fn new(read_only: bool) -> Self {
        Self {
            read_only: Rc::new(RefCell::new(read_only)),
            vault: Rc::new(RefCell::new(BTreeMap::new())),
        }
    }
}

fn unused<'a, T: 'a>() -> RemoteFuture<'a, T> {
    Box::pin(async { Err(RemoteError::ReadOnly) })
}

impl SessionPort for MockCloud {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(async {
            Ok(LoginPreflight {
                attempt_id: "preflight".into(),
                methods: vec![LoginMethod::VerificationCode],
            })
        })
    }
    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async { Ok("challenge".into()) })
    }
    fn send_magic_link<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<&'a str>,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        unused()
    }
    fn start_oauth<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        unused()
    }
    fn exchange<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async move {
            Ok(SessionGrant {
                scope: cloud_scope(),
                session: SessionInfo {
                    id: "sess-alice".into(),
                    device_name: None,
                    expires_at_ms: None,
                    ..Default::default()
                },
                credentials: SessionCredentials::Tokens {
                    access_token: "access-alice".into(),
                    refresh_token: "refresh-alice".into(),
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
        unused()
    }
    fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

impl CatalogPort for MockCloud {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        let read_only = *self.read_only.borrow();
        Box::pin(async move {
            Ok(vec![RemoteWorkspace {
                id: "ws-cloud".into(),
                name: "Cloud Space".into(),
                read_only,
            }])
        })
    }
    fn create_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        unused()
    }
    fn delete_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        unused()
    }
    fn account_profile<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async {
            Ok(AccountProfile {
                id: "alice".into(),
                email: Some("alice@example.com".into()),
                name: Some("Alice".into()),
                avatar_url: None,
            })
        })
    }
    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        unused()
    }
}

unsupported_settings_ports!(MockCloud);

impl ServerProbePort for MockCloud {
    fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(async {
            Ok(ServerProbe {
                name: "AFFiNE Cloud".into(),
                version: "0.27.5".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: None,
                config: None,
            })
        })
    }
}

impl CredentialVault for MockCloud {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        Box::pin(async { Ok(self.vault.borrow().keys().cloned().collect()) })
    }
    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            self.vault
                .borrow()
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
            let mut vault = self.vault.borrow_mut();
            let current = vault.get(&next.scope).map(|r| r.generation);
            if current != expected {
                return Err(VaultError::GenerationConflict { current });
            }
            vault.insert(next.scope.clone(), next);
            Ok(())
        })
    }
    fn remove<'a>(&'a mut self, scope: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            self.vault.borrow_mut().remove(scope);
            Ok(())
        })
    }
}

impl DesktopCloudHost for MockCloud {
    fn apply_account_effect<'a>(&'a mut self, _: AuthEffect, _: i64) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async { Ok(0) })
    }
    fn open_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        let session = WorkspaceSession::new(
            workspace_id,
            &scope.user_id,
            1,
            affine_client::HostKind::Native,
            "srv",
            "https://cloud.example.com",
            100,
        )
        .expect("workspace session");
        let bucket = WorkspaceBucket::empty_for_workspace(workspace_id).expect("bucket");
        Box::pin(async move {
            Ok(DesktopCloudWorkspace {
                session: Arc::new(Mutex::new(session)),
                editor_updates: Default::default(),
                bucket,
            })
        })
    }
    fn prepare_migration<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async { Err(affine_client::ClientError::Store("unused".into())) })
    }
    fn oauth_redirect_uri<'a>(&'a mut self) -> SourceFuture<'a, String> {
        Box::pin(async { Ok("http://127.0.0.1/cb".into()) })
    }
    fn open_authorization_url<'a>(&'a mut self, _: &'a str, _: &'a str) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn open_shell() -> (
    Rc<HeadlessPlatform>,
    ApplicationHandle,
    WindowHandle<DesktopShellView>,
    HeadlessWindow,
) {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-11");
    let win_slot: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> = Rc::default();
    let win_out = win_slot.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_desktop_fonts(cx).expect("register desktop fonts");
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let handle = cx
            .open_window(options, |_, cx| {
                cx.new(|cx| DesktopShellView::new(state, cx))
            })
            .expect("open desktop shell window");
        *win_out.borrow_mut() = Some(handle);
    });
    let handle = win_slot.borrow_mut().take().expect("window handle");
    let window = platform.windows().remove(0);
    platform.run_until_parked();
    window.request_frame();
    (platform, app, handle, window)
}

fn assert_queries_zero_alloc(
    shell: &DesktopShellView,
    pane: affine_desktop::split_view::PaneId,
    tab: u64,
    doc_id: &str,
    label: &str,
) {
    for round in 0..8 {
        let ((), stats) = crate::alloc::measure(|| {
            black_box(shell.is_workspace_write_fenced());
            black_box(shell.is_cloud_workspace_readonly());
            black_box(shell.is_workspace_readonly());
            black_box(shell.can_edit_doc(doc_id));
            black_box(shell.is_pane_locked(pane, tab, doc_id));
            black_box(shell.is_pane_readonly(pane, tab, doc_id));
        });
        assert_eq!(
            (stats.allocs, stats.bytes),
            (0, 0),
            "{label} round {round} allocated {} times / {} bytes",
            stats.allocs,
            stats.bytes
        );
    }
}

#[test]
fn permission_queries_and_pane_locks_zero_alloc_across_local_and_cloud_states() {
    let (_platform, app, handle, _window) = open_shell();

    // 1. Local workspace: writable doc, locked pane, trashed doc.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                let pane = shell.state.split.active().id;
                let tab = shell.state.split.active().active_tab().id;
                let doc_id = shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("active doc")
                    .to_owned();
                assert!(!shell.is_workspace_readonly());
                assert!(shell.can_edit_doc(&doc_id));
                assert!(!shell.is_pane_readonly(pane, tab, &doc_id));
                assert_queries_zero_alloc(shell, pane, tab, &doc_id, "local-unlocked");

                assert!(shell.toggle_pane_lock(pane, tab, &doc_id));
                assert!(shell.is_pane_locked(pane, tab, &doc_id));
                assert!(shell.is_pane_readonly(pane, tab, &doc_id));
                assert_queries_zero_alloc(shell, pane, tab, &doc_id, "local-locked");
                assert!(!shell.toggle_pane_lock(pane, tab, &doc_id));

                let trashed_id = shell.state.store.create_doc(
                    "Trashed",
                    affine_store::directory::DocMode::Page,
                    None,
                    1_700_000_000_000,
                );
                shell
                    .state
                    .store
                    .docs
                    .get_mut(&trashed_id)
                    .expect("trashed doc")
                    .meta
                    .trashed = true;
                assert!(!shell.can_edit_doc(&trashed_id));
                assert!(shell.is_pane_readonly(pane, tab, &trashed_id));
                assert_queries_zero_alloc(shell, pane, tab, &trashed_id, "local-trashed");
            })
            .expect("local checks");
    });

    // 2. Cloud workspace: Active (writable), read_only, evacuated.
    for (read_only, label) in [(false, "cloud-active"), (true, "cloud-readonly")] {
        let (platform, app, handle, window) = open_shell();
        let cloud = MockCloud::new(read_only);
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let controller = DesktopCloud::new(
                        PlatformKind::Desktop,
                        cloud_origin(),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                    );
                    shell.attach_cloud(controller, cx);
                })
                .expect("attach cloud");
        });
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.open_cloud_sign_in(None, None, String::new(), cx);
                    shell.submit_cloud_sign_in(
                        DesktopSignInAction::Email("alice@example.com".into()),
                        cx,
                    );
                })
                .expect("start sign in");
        });
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.submit_cloud_sign_in(DesktopSignInAction::Code("123456".into()), cx);
                })
                .expect("submit code");
        });
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    assert_eq!(
                        shell.cloud_state().access(&cloud_scope()),
                        affine_client::auth::AccountAccess::Active,
                        "{label}: account should be active after sign-in"
                    );
                    shell.select_cloud_workspace(
                        cloud_scope(),
                        "ws-cloud".into(),
                        "Cloud Space".into(),
                        cx,
                    );
                })
                .expect("select cloud workspace");
        });
        platform.run_until_parked();
        window.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let doc_id = shell.state.store.create_doc(
                        "Cloud Doc",
                        affine_store::directory::DocMode::Page,
                        None,
                        1_700_000_001_000,
                    );
                    let scope = Scope::new(
                        "alice",
                        "https://cloud.example.com",
                        &shell.state.store.active_workspace().id,
                    );
                    shell.state.split.panes[0].navigate(
                        scope,
                        DesktopRoute::Doc(doc_id.clone()),
                        Some(DocViewMode::Page),
                    );
                    let pane = shell.state.split.active().id;
                    let tab = shell.state.split.active().active_tab().id;
                    assert_eq!(shell.is_cloud_workspace_readonly(), read_only);
                    assert_eq!(shell.is_workspace_readonly(), read_only);
                    assert_eq!(shell.can_edit_doc(&doc_id), !read_only);
                    assert_queries_zero_alloc(shell, pane, tab, &doc_id, label);

                    if !read_only {
                        shell.cloud_remote_error(
                            cloud_scope(),
                            Some("ws-cloud".into()),
                            RemoteError::PermissionRevoked,
                            cx,
                        );
                        // Revoking the active cloud workspace evacuates back to the local
                        // workspace; permission queries on the evacuated workspace still allocate 0.
                        assert!(!shell.is_cloud_workspace_readonly());
                        assert_queries_zero_alloc(shell, pane, tab, &doc_id, "cloud-evacuated");
                    }
                })
                .expect("cloud checks");
        });
    }
}

#[test]
fn properties_table_collapsed_and_expanded_steady_frames_measure_allocs() {
    let (platform, app, handle, window) = open_shell();

    for _ in 0..2 {
        platform.run_until_parked();
        window.request_frame();
    }

    let mut collapsed_allocs = 0usize;
    let mut collapsed_bytes = 0u64;
    for _ in 0..4 {
        let ((), stats) = crate::alloc::measure(|| {
            platform.run_until_parked();
            window.request_frame();
        });
        collapsed_allocs += stats.allocs;
        collapsed_bytes += stats.bytes;
    }

    let bounds = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get("desktop.page_header.properties_toggle")
                    .expect("properties_toggle")
                    .bounds
            })
            .expect("bounds")
    });
    window.simulate_click(point(
        px(bounds.x + bounds.width / 2.0),
        px(bounds.y + bounds.height / 2.0),
    ));
    for _ in 0..2 {
        platform.run_until_parked();
        window.request_frame();
    }
    let expanded_present = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.page_header.properties")
            })
            .expect("expanded check")
    });
    assert!(
        expanded_present,
        "properties table should be expanded after clicking toggle"
    );

    let mut expanded_allocs = 0usize;
    let mut expanded_bytes = 0u64;
    for _ in 0..4 {
        let ((), stats) = crate::alloc::measure(|| {
            platform.run_until_parked();
            window.request_frame();
        });
        expanded_allocs += stats.allocs;
        expanded_bytes += stats.bytes;
    }

    eprintln!(
        "page_header steady 4-frame totals: collapsed=({collapsed_allocs} allocs, {collapsed_bytes} B), expanded=({expanded_allocs} allocs, {expanded_bytes} B)"
    );
    assert!(
        collapsed_allocs > 0 && expanded_allocs > 0,
        "headless frame measurement sanity check"
    );
}

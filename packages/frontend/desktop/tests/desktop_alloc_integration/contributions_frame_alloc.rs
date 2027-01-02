//! Allocation-counted regression tests for steady-frame desktop contribution synchronization
//! (`sync_contributions_for_frame`: `sync_contributions` + per-pane `connect_editor_actions` +
//! `render_corner_widget`) with 0 contributions and with split-view + 3 `EditorAction`s across
//! local and trailing-slash cloud workspaces.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    Scope, WorkspaceSession,
    auth::{
        AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    host::PlatformKind,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, LoginExchange, LoginPreflight, OAuthStart,
        Quota, RefreshAttempt, RemoteError, RemoteFuture, RemoteWorkspace, ServerProbe,
        ServerProbePort, SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, DocViewMode, EditorAction, HostAction,
    WindowContributions,
    cloud::{DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration},
    doc_store::WorkspaceBucket,
    register_desktop_fonts,
};
use affine_store::{AccountScope, CanonicalOrigin, LOCAL_USER_ID};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

thread_local! {
    static SHOWS_CALLS: Cell<usize> = const { Cell::new(0) };
    static REGION_VISIBLE: Cell<bool> = const { Cell::new(true) };
}

fn sample_host_action(id: &'static str) -> HostAction {
    HostAction {
        id,
        label: "Sample Action",
        description: "Neutral sample action",
        group: "Sample",
        icon: "edit",
        keywords: &["sample"],
        show_label: true,
        accent: false,
        icon_svg: None,
    }
}

fn configure_three_actions(slots: &mut WindowContributions<'_>) {
    slots.add_editor_action(EditorAction {
        action: sample_host_action("contrib.alloc.one"),
        format_toolbar: true,
        slash_menu: true,
        empty_paragraph: true,
        edgeless_selection: false,
        code_block_toolbar: false,
        image_block_toolbar: false,
        visible: Some(Rc::new(|_, _| {
            SHOWS_CALLS.with(|c| c.set(c.get() + 1));
            true
        })),
        run: Rc::new(|_, _| None),
    });
    slots.add_editor_action(EditorAction {
        action: sample_host_action("contrib.alloc.two"),
        format_toolbar: true,
        slash_menu: false,
        empty_paragraph: false,
        edgeless_selection: true,
        code_block_toolbar: false,
        image_block_toolbar: false,
        visible: Some(Rc::new(|_, _| {
            SHOWS_CALLS.with(|c| c.set(c.get() + 1));
            true
        })),
        run: Rc::new(|_, _| None),
    });
    slots.add_editor_action(EditorAction {
        action: sample_host_action("contrib.alloc.three"),
        format_toolbar: false,
        slash_menu: true,
        empty_paragraph: false,
        edgeless_selection: false,
        code_block_toolbar: true,
        image_block_toolbar: true,
        visible: Some(Rc::new(|_, _| {
            SHOWS_CALLS.with(|c| c.set(c.get() + 1));
            true
        })),
        run: Rc::new(|_, _| None),
    });
}

fn trailing_slash_origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://cloud.example.com/").expect("trailing-slash origin")
}

fn cloud_scope() -> AccountScope {
    AccountScope {
        origin: trailing_slash_origin(),
        user_id: "alice".into(),
    }
}

#[derive(Clone)]
struct MockCloud {
    vault: Rc<RefCell<BTreeMap<AccountScope, AccountCredentials>>>,
}

impl MockCloud {
    fn new() -> Self {
        let s = cloud_scope();
        let credentials = AccountCredentials {
            scope: s.clone(),
            generation: 1,
            session_epoch: 1,
            session: SessionInfo {
                id: "sess-alice".into(),
                device_name: None,
                expires_at_ms: None,
                ..Default::default()
            },
            credential: StoredCredential::Tokens {
                access_token: "access-alice".into(),
                refresh_token: "refresh-alice".into(),
                access_expires_at_ms: None,
            },
            session_expired: false,
            pending_refresh: None,
        };
        Self {
            vault: Rc::new(RefCell::new(BTreeMap::from([(s, credentials)]))),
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
        unused()
    }
    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        unused()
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
        unused()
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
        Box::pin(async {
            Ok(vec![RemoteWorkspace {
                id: "ws-cloud".into(),
                name: "Cloud Space".into(),
                read_only: false,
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
            "https://cloud.example.com/",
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

fn open_shell(
    configure: Option<fn(&mut WindowContributions<'_>)>,
) -> (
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
                cx.new(|cx| {
                    let mut shell = DesktopShellView::new(state, cx);
                    if let Some(cfg) = configure {
                        shell.configure(cfg);
                    }
                    shell
                })
            })
            .expect("open desktop shell window");
        *win_out.borrow_mut() = Some(handle);
    });
    let handle = win_slot.borrow_mut().take().expect("window handle");
    let window = platform.windows().remove(0);
    window.request_frame();
    platform.run_until_parked();
    (platform, app, handle, window)
}

fn open_second_split_pane(
    platform: &Rc<HeadlessPlatform>,
    app: &ApplicationHandle,
    handle: &WindowHandle<DesktopShellView>,
    window: &HeadlessWindow,
) {
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let first_doc = shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("first doc")
                    .to_owned();
                let second_doc = shell
                    .state
                    .store
                    .visible_docs()
                    .into_iter()
                    .find(|doc| doc.id != first_doc)
                    .map(|doc| doc.id.clone())
                    .expect("second doc");
                let scope = Scope::new(
                    LOCAL_USER_ID,
                    "https://app.affine.pro",
                    &shell.state.store.active_workspace().id,
                );
                shell.state.split.open_in_split(
                    scope,
                    DesktopRoute::Doc(second_doc),
                    DocViewMode::Page,
                );
                cx.notify();
            })
            .expect("open split pane")
    });
    window.request_frame();
    platform.run_until_parked();
}

#[test]
fn zero_contributions_steady_frame_allocates_zero_bytes() {
    let (_platform, app, handle, _window) = open_shell(None);
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.sync_contributions_for_frame(cx);
                for round in 0..5 {
                    let ((), stats) = crate::alloc::measure(|| {
                        shell.sync_contributions_for_frame(cx);
                    });
                    assert_eq!(
                        (stats.allocs, stats.bytes),
                        (0, 0),
                        "0-contribution steady frame round {round} allocated {} times / {} bytes",
                        stats.allocs,
                        stats.bytes
                    );
                }
            })
            .expect("zero contrib sync");
    });
}

#[test]
fn split_view_three_editor_actions_steady_frame_zero_allocs_and_single_shows_eval() {
    let (platform, app, handle, window) = open_shell(Some(configure_three_actions));
    open_second_split_pane(&platform, &app, &handle, &window);

    // 1. Local split-view steady-frame check: 5 full frame passes -> 0 allocs / 0 B, 6 shows/frame.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.sync_contributions_for_frame(cx);
                SHOWS_CALLS.with(|c| c.set(0));
                for round in 0..5 {
                    let before_shows = SHOWS_CALLS.with(Cell::get);
                    let ((), stats) = crate::alloc::measure(|| {
                        shell.sync_contributions_for_frame(cx);
                    });
                    let frame_shows = SHOWS_CALLS.with(Cell::get) - before_shows;
                    assert_eq!(
                        (stats.allocs, stats.bytes),
                        (0, 0),
                        "local split steady frame round {round} allocated {} times / {} bytes",
                        stats.allocs,
                        stats.bytes
                    );
                    assert_eq!(
                        frame_shows, 6,
                        "expected 1 shows() per action per pane (2 * 3 = 6), got {frame_shows}"
                    );
                }
            })
            .expect("local split steady frame");
    });

    // 2. Cloud workspace with trailing-slash origin via public DesktopCloud API.
    let cloud = MockCloud::new();
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let controller = DesktopCloud::new(
                    PlatformKind::Desktop,
                    trailing_slash_origin(),
                    Box::new(cloud.clone()),
                    Box::new(cloud.clone()),
                    Box::new(cloud.clone()),
                );
                shell.attach_cloud(controller, cx);
                shell.select_cloud_workspace(
                    cloud_scope(),
                    "ws-cloud".into(),
                    "Cloud Space".into(),
                    cx,
                );
            })
            .expect("attach cloud");
    });
    window.request_frame();
    platform.run_until_parked();

    // Ensure two documents are open in split view in the cloud workspace.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let doc1 = shell.state.store.create_doc(
                    "Cloud A",
                    affine_store::directory::DocMode::Page,
                    None,
                    1_700_000_000_000,
                );
                let doc2 = shell.state.store.create_doc(
                    "Cloud B",
                    affine_store::directory::DocMode::Page,
                    None,
                    1_700_000_001_000,
                );
                let scope = Scope::new(
                    "alice",
                    "https://cloud.example.com/",
                    &shell.state.store.active_workspace().id,
                );
                shell.state.split.panes[0].navigate(
                    scope.clone(),
                    DesktopRoute::Doc(doc1),
                    Some(DocViewMode::Page),
                );
                if shell.state.split.panes.len() < 2 {
                    shell.state.split.open_in_split(
                        scope,
                        DesktopRoute::Doc(doc2),
                        DocViewMode::Page,
                    );
                } else {
                    shell.state.split.panes[1].navigate(
                        scope,
                        DesktopRoute::Doc(doc2),
                        Some(DocViewMode::Page),
                    );
                }
                cx.notify();
            })
            .expect("open cloud split docs");
    });
    window.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert_eq!(shell.state.split.panes.len(), 2);
                shell.sync_contributions_for_frame(cx);
                SHOWS_CALLS.with(|c| c.set(0));
                for round in 0..5 {
                    let before_shows = SHOWS_CALLS.with(Cell::get);
                    let ((), stats) = crate::alloc::measure(|| {
                        shell.sync_contributions_for_frame(cx);
                    });
                    let frame_shows = SHOWS_CALLS.with(Cell::get) - before_shows;
                    assert_eq!(
                        (stats.allocs, stats.bytes),
                        (0, 0),
                        "cloud trailing-slash split steady frame round {round} allocated {} times / {} bytes",
                        stats.allocs,
                        stats.bytes
                    );
                    assert_eq!(
                        frame_shows, 6,
                        "expected 1 shows() per action per pane on cloud frame, got {frame_shows}"
                    );
                }
            })
            .expect("cloud split steady frame");
    });
}

#[test]
fn region_tool_slot_empty_and_split_steady_frame_zero_allocs() {
    let (platform, app, handle, window) = open_shell(None);
    open_second_split_pane(&platform, &app, &handle, &window);
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                for pane in &mut shell.state.split.panes {
                    pane.set_mode(DocViewMode::Edgeless);
                }
                cx.notify();
            })
            .expect("set edgeless mode");
    });
    window.request_frame();
    platform.run_until_parked();

    // 1. Empty region tool slot: 0 steady-frame allocations across split Edgeless panes.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.sync_contributions_for_frame(cx);
                for round in 0..5 {
                    let ((), stats) = crate::alloc::measure(|| {
                        shell.sync_contributions_for_frame(cx);
                    });
                    assert_eq!(
                        (stats.allocs, stats.bytes),
                        (0, 0),
                        "empty region-tool slot steady frame round {round} allocated {} / {} B",
                        stats.allocs,
                        stats.bytes
                    );
                }
            })
            .expect("empty region tool steady frame");
    });

    // 2. Registered region tool slot with visibility predicate across split Edgeless panes:
    // 0 steady-frame allocations whether visible or hidden.
    REGION_VISIBLE.with(|v| v.set(true));
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.configure(|slots| {
                    slots.register_edgeless_region_tool_with_visibility(
                        affine_desktop::EdgelessRegionToolSpec {
                            id: "contrib.alloc.region_select",
                            label: "Region Select",
                            label_in: None,
                            icon_key: "contrib.alloc.region_select.icon",
                            icon_svg: ui_tokens::icons::EMBED.svg,
                            shortcut_hint: None,
                            allow_right_button_drag: true,
                            allow_primary_modifier_drag: true,
                        },
                        Some(Rc::new(|_, _| REGION_VISIBLE.with(Cell::get))),
                        Rc::new(|_, _, _| None),
                    );
                });
                cx.notify();
            })
            .expect("register region tool");
    });
    window.request_frame();
    platform.run_until_parked();

    for visible in [true, false] {
        REGION_VISIBLE.with(|v| v.set(visible));
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.sync_contributions_for_frame(cx);
                    for round in 0..5 {
                        let ((), stats) = crate::alloc::measure(|| {
                            shell.sync_contributions_for_frame(cx);
                        });
                        assert_eq!(
                            (stats.allocs, stats.bytes),
                            (0, 0),
                            "bound region-tool (visible={visible}) split steady frame round {round} allocated {} / {} B",
                            stats.allocs,
                            stats.bytes
                        );
                    }
                })
                .expect("bound region tool steady frame");
        });
    }
}

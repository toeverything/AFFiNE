use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    ClientError, WorkspaceSession,
    auth::{
        AccountAccess, AccountCredentials, AuthEffect, CredentialVault, VaultError, VaultFuture,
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
    DesktopAppState, DesktopDocStore, DesktopRoute, DesktopShellView, DocInspectorTab,
    cloud::{
        DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration,
        DesktopSignInAction,
    },
    doc_store::WorkspaceBucket,
    register_desktop_fonts,
    sqlite_loader::SqliteLazyBacking,
};
use affine_store::{AccountScope, CanonicalOrigin, workspace_db::WorkspaceDbTableName};
use blocksuite_playground_doc::{
    schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
    session::PageDocSession,
};
use serde_json::json;
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
    HeadlessWindow, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, PlatformWindow, Point, SnapshotRect, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;
use y_octo::{AHashMap, Any, TextDeltaOp, TextInsert, TypePath, TypeTarget};

const DOC: &str = "doc-sync";
const FOLDER: &str = "f-specs";
const CLOUD_WS_ID: &str = "cloud-ro";

struct Harness {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Harness {
    fn open(state: DesktopAppState, width: u32, height: u32) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let init_cell: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> =
            Rc::new(RefCell::new(None));
        let init_out = init_cell.clone();
        let state_cell = RefCell::new(Some(state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).expect("register desktop fonts");
            let initial_state = state_cell.borrow_mut().take().expect("state");
            let handle = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial_state, cx)),
                )
                .expect("open headless window");
            *init_out.borrow_mut() = Some(handle);
        });
        let handle = init_cell.borrow_mut().take().expect("window handle");
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();
        Self {
            platform,
            app,
            handle,
            window,
        }
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| self.handle.update(cx, f).expect("update shell"));
        self.platform.run_until_parked();
        out
    }

    fn frame(&self) -> ui::FrameSnapshot {
        self.window.request_frame();
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.frame_snapshot().clone())
                .expect("snapshot")
        })
    }

    fn bounds(&self, id: &str) -> SnapshotRect {
        let snap = self.frame();
        snap.elements
            .get(id)
            .unwrap_or_else(|| panic!("missing snapshot element `{id}`"))
            .bounds
    }

    fn interactive(&self, id: &str) -> Option<bool> {
        self.frame().elements.get(id).map(|el| el.interactive)
    }

    fn click_point(&self, pos: Point<ui::Pixels>) {
        self.window.simulate_click(pos);
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn click(&self, id: &str) {
        let bounds = self.bounds(id);
        self.click_point(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ));
    }

    fn right_click(&self, id: &str) {
        let bounds = self.bounds(id);
        let pos = point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        );
        let modifiers = Modifiers::default();
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position: pos,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                position: pos,
                modifiers,
                click_count: 1,
            }));
        self.window.request_frame();
    }

    fn start_drag(&self, id: &str, to: Point<ui::Pixels>) {
        let bounds = self.bounds(id);
        let from = point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        );
        let modifiers = Modifiers::default();
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: from,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(from.x + px(12.0), from.y),
                pressed_button: Some(MouseButton::Left),
                modifiers,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers,
            }));
        self.window.request_frame();
    }

    fn finish_drag(&self, to: Point<ui::Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: to,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn type_text(&self, text: &str) {
        let mut window = self.window.clone();
        let mut handler = window.take_input_handler().expect("focused text field");
        handler.replace_text_in_range(None, text);
        window.set_input_handler(handler);
        self.window.request_frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                })
                .expect("dispatch keystroke");
        });
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn folder_links(&self, folder: &str) -> usize {
        self.update(|shell, _, _| {
            shell
                .state
                .store
                .folder_rows
                .iter()
                .filter(|row| row.parent_id.as_deref() == Some(folder))
                .count()
        })
    }
}

#[derive(Clone)]
struct ReadonlyCloudHost {
    account: AccountScope,
    read_only: Rc<RefCell<bool>>,
    vault: Rc<RefCell<Option<AccountCredentials>>>,
}

impl ReadonlyCloudHost {
    fn new(read_only: bool) -> Self {
        Self {
            account: AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
                user_id: "alice".into(),
            },
            read_only: Rc::new(RefCell::new(read_only)),
            vault: Rc::new(RefCell::new(None)),
        }
    }

    fn controller(&self) -> DesktopCloud {
        DesktopCloud::new(
            PlatformKind::Desktop,
            self.account.origin.clone(),
            Box::new(self.clone()),
            Box::new(self.clone()),
            Box::new(self.clone()),
        )
    }
}

fn cloud_unsupported<T>() -> RemoteFuture<'static, T> {
    Box::pin(async { Err(RemoteError::ReadOnly) })
}

impl SessionPort for ReadonlyCloudHost {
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
        Box::pin(async { Ok(()) })
    }

    fn start_oauth<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        cloud_unsupported()
    }

    fn exchange<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        let scope = self.account.clone();
        Box::pin(async move {
            Ok(SessionGrant {
                scope,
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
        cloud_unsupported()
    }

    fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        cloud_unsupported()
    }
}

impl CatalogPort for ReadonlyCloudHost {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        let read_only = *self.read_only.borrow();
        Box::pin(async move {
            Ok(vec![RemoteWorkspace {
                id: CLOUD_WS_ID.into(),
                name: "Read Only Cloud".into(),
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
        cloud_unsupported()
    }

    fn delete_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        cloud_unsupported()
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
        cloud_unsupported()
    }
}

unsupported_settings_ports!(ReadonlyCloudHost);

impl ServerProbePort for ReadonlyCloudHost {
    fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(async {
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

impl CredentialVault for ReadonlyCloudHost {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        Box::pin(async {
            Ok(self
                .vault
                .borrow()
                .as_ref()
                .map(|c| vec![c.scope.clone()])
                .unwrap_or_default())
        })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            self.vault
                .borrow()
                .as_ref()
                .filter(|c| &c.scope == scope)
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
            let mut slot = self.vault.borrow_mut();
            let current = slot.as_ref().map(|r| r.generation);
            if current != expected {
                return Err(VaultError::GenerationConflict { current });
            }
            *slot = Some(next);
            Ok(())
        })
    }

    fn remove<'a>(&'a mut self, _: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            *self.vault.borrow_mut() = None;
            Ok(())
        })
    }
}

impl DesktopCloudHost for ReadonlyCloudHost {
    fn apply_account_effect(&mut self, _: AuthEffect, _: i64) -> SourceFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async { Ok(0) })
    }

    fn open_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        Box::pin(async move {
            let mut store = DesktopDocStore::seed_showcase("2026-12-02");
            assert!(store.edit_workspace_custom_property(
                "pageWidth",
                None,
                Some("always-show"),
                false,
            ));
            if let Some(prop_id) = store.create_custom_property(DOC, "Status", "text") {
                let _ = store.set_custom_property_value(DOC, &prop_id, "Ready");
            }
            let session = WorkspaceSession::new(
                id,
                &scope.user_id,
                12,
                affine_client::HostKind::Native,
                "test",
                scope.origin.as_str(),
                1,
            )?;
            let definitions = WorkspaceDbTableName::DocCustomPropertyInfo;
            let definitions_update = store
                .directory
                .db()
                .db_table(definitions)
                .expect("seeded property definitions")
                .encode_update_v1()
                .expect("encode property definitions");
            session
                .directory()
                .lock_directory()
                .db_mut()
                .load_db_table(definitions, &definitions_update)
                .expect("seed replica property definitions");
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
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async { Err(ClientError::Store("unsupported".into())) })
    }

    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        Box::pin(async { Ok("https://app.affine.pro/complete-sign-in".into()) })
    }

    fn open_authorization_url<'a>(&'a mut self, _: &'a str, _: &'a str) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn mount_cloud_workspace(harness: &Harness, host: &ReadonlyCloudHost) {
    harness.update(|shell, _, cx| {
        shell.attach_cloud(host.controller(), cx);
    });
    harness.update(|shell, _, cx| {
        shell.open_cloud_sign_in(None, None, String::new(), cx);
        shell.submit_cloud_sign_in(DesktopSignInAction::Email("alice@example.com".into()), cx);
    });
    harness.update(|shell, _, cx| {
        shell.submit_cloud_sign_in(DesktopSignInAction::Code("123456".into()), cx);
    });
    assert_eq!(
        harness.update(|shell, _, _| shell.cloud_state().access(&host.account)),
        AccountAccess::Active
    );
    if harness
        .frame()
        .elements
        .contains_key("desktop.shell.cloud_close")
    {
        harness.click("desktop.shell.cloud_close");
    }
    harness.click("desktop.sidebar.workspace_switcher");
    let ws_item = format!(
        "desktop.sidebar.cloud_workspace.{}",
        ui::hash(&(&host.account, &CLOUD_WS_ID.to_string()))
    );
    harness.click(&ws_item);
}

#[test]
fn locked_pane_header_menu_guards_writes_and_keeps_import_export_and_other_panes_usable() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.navigate_active_pane(DesktopRoute::Doc(DOC.into()));
    state.open_doc_in_split(DOC);
    state.split.active_pane = 0;

    let harness = Harness::open(state, 1280, 800);
    let (pane0, tab0, pane1, tab1) = harness.update(|shell, _, cx| {
        let p0 = shell.state.split.panes[0].id;
        let t0 = shell.state.split.panes[0].active_tab().id;
        let p1 = shell.state.split.panes[1].id;
        let t1 = shell.state.split.panes[1].active_tab().id;
        assert!(shell.toggle_pane_lock(p0, t0, DOC));
        assert!(shell.is_pane_locked(p0, t0, DOC));
        assert!(!shell.is_pane_locked(p1, t1, DOC));
        cx.notify();
        (p0, t0, p1, t1)
    });

    let snapshot_doc = |harness: &Harness| {
        harness.update(|shell, _, _| {
            let entry = shell.state.store.get_doc(DOC).expect("doc");
            (
                entry.meta.title.clone(),
                entry.meta.default_mode,
                shell.state.store.doc_is_template(DOC),
                entry.meta.trashed,
                entry.meta.updated_at_ms,
            )
        })
    };
    let baseline = snapshot_doc(&harness);

    // Locked pane 0 header menu disables Rename while keeping SwitchMode, Trash, Import & Export
    // enabled in a writable workspace (matching JS 0.27.5 where pane lock is view-session only).
    harness.click("desktop.topbar.more");
    assert_eq!(
        harness.interactive("desktop.header.menu.rename"),
        Some(false),
        "desktop.header.menu.rename must be disabled on locked pane"
    );
    for id in [
        "desktop.header.menu.switch_mode",
        "desktop.header.menu.trash",
        "desktop.header.menu.import",
        "desktop.header.menu.export",
    ] {
        assert_eq!(
            harness.interactive(id),
            Some(true),
            "{id} must remain usable on locked pane in writable workspace"
        );
    }

    harness.click("desktop.header.menu.rename");
    assert_eq!(
        snapshot_doc(&harness),
        baseline,
        "desktop.header.menu.rename must not mutate locked doc"
    );
    assert_eq!(harness.interactive("desktop.header.dialog"), None);

    // Import dialog still opens on locked pane when workspace is writable.
    harness.click("desktop.header.menu.import");
    assert!(
        harness
            .frame()
            .elements
            .contains_key("desktop.header.import")
    );
    harness.key("escape");
    assert!(
        !harness
            .frame()
            .elements
            .contains_key("desktop.header.import")
    );

    // Same document in unlocked pane 1 can switch default mode and edit freely.
    harness.click("desktop.pane.1.topbar.more");
    for id in [
        "desktop.header.menu.switch_mode",
        "desktop.header.menu.trash",
    ] {
        assert_eq!(
            harness.interactive(id),
            Some(true),
            "{id} must work on unlocked pane 1"
        );
    }
    harness.click("desktop.header.menu.switch_mode");
    assert_ne!(snapshot_doc(&harness).1, baseline.1);
    harness.click("desktop.pane.1.topbar.more");
    harness.click("desktop.header.menu.switch_mode");
    assert_eq!(snapshot_doc(&harness).1, baseline.1);

    // Open Trash confirmation on unlocked pane 1: single-pane lock keeps Confirm enabled, while
    // losing doc edit permission (write-fence) blocks Confirm and prevents trash.
    harness.click("desktop.pane.1.topbar.more");
    harness.click("desktop.header.menu.trash");
    assert_eq!(
        harness.interactive("desktop.header.trash.confirm"),
        Some(true)
    );
    harness.update(|shell, _, cx| {
        assert!(shell.toggle_pane_lock(pane1, tab1, DOC));
        cx.notify();
    });
    assert_eq!(
        harness.interactive("desktop.header.trash.confirm"),
        Some(true),
        "single-pane lock must not disable trash confirmation in a writable workspace"
    );
    harness.update(|shell, _, cx| {
        assert!(shell.state.trash_doc(DOC));
        cx.notify();
    });
    assert_eq!(
        harness.interactive("desktop.header.trash.confirm"),
        None,
        "trashing doc must dismiss trash confirmation"
    );
    assert!(!harness.update(|shell, _, _| !shell.is_pane_locked(pane0, tab0, DOC)));
}

#[test]
fn right_sidebar_properties_guards_locked_pane_and_readonly_workspace() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    assert!(state.store.edit_workspace_custom_property(
        "pageWidth",
        None,
        Some("always-show"),
        false,
    ));
    state.navigate_active_pane(DesktopRoute::Doc(DOC.into()));
    let prop_id = state
        .store
        .create_custom_property(DOC, "Status", "text")
        .expect("create custom property");
    assert!(
        state
            .store
            .set_custom_property_value(DOC, &prop_id, "Ready")
    );
    state.open_doc_in_split(DOC);
    state.split.active_pane = 0;
    state.inspector_tab = Some(DocInspectorTab::Info);

    // The Info tab shows the rows that `0.27.5` hides by default, so the window is taller.
    let harness = Harness::open(state, 1280, 1200);
    let custom_snap = format!("desktop.inspector.custom.{prop_id}.value");
    let prop_value = |harness: &Harness| -> Option<String> {
        harness.update(|shell, _, _| {
            WorkspaceSession::custom_property_rows(shell.state.store.directory.db(), DOC)
                .into_iter()
                .find(|(info, _)| info.id == prop_id)
                .map(|(_, value)| value)
        })
    };

    // 1. Unlocked pane allows page width, create+attach tag, remove tag, and custom property value edit.
    harness.click("desktop.inspector.page_width.full");
    assert!(harness.update(|shell, _, _| shell.state.effective_page_full_width(DOC)));
    harness.click("desktop.inspector.page_width.standard");
    assert!(!harness.update(|shell, _, _| shell.state.effective_page_full_width(DOC)));

    let tags_before: Vec<String> = harness.update(|shell, _, _| {
        shell
            .state
            .store
            .get_doc(DOC)
            .expect("doc")
            .meta
            .tags
            .clone()
    });
    harness.click("desktop.inspector.tag.add");
    harness.type_text("guard-tag");
    harness.click("desktop.inspector.tag.create");
    let tag_id = harness.update(|shell, _, _| {
        shell
            .state
            .store
            .get_doc(DOC)
            .expect("doc")
            .meta
            .tags
            .iter()
            .find(|id| !tags_before.contains(id))
            .cloned()
            .expect("attached tag")
    });

    harness.click(&custom_snap);
    harness.type_text("Draft1");
    harness.key("escape");
    let after_edit = prop_value(&harness);
    assert!(
        after_edit.as_deref().is_some_and(|v| v.contains("Draft1")),
        "unlocked pane must allow custom property edit, got {after_edit:?}"
    );

    // 2. Lock pane 0 while rendered writable (capture guard) AND re-render locked -> all writes blocked.
    let (p0, t0) = harness.update(|shell, _, _| {
        let p = &shell.state.split.panes[0];
        (p.id, p.active_tab().id)
    });
    // Snapshot bounds and focus PropertyInput while still rendered writable, then lock pane 0.
    let stale_page_width = harness.bounds("desktop.inspector.page_width.full");
    let stale_tag_add = harness.bounds("desktop.inspector.tag.add");
    harness.click(&custom_snap);
    harness.update(|shell, _, _| {
        assert!(shell.toggle_pane_lock(p0, t0, DOC));
    });
    // Capture key and mouse guards intercept edits before re-render.
    harness.type_text("BlockedEdit");
    harness.key("escape");
    harness.click_point(point(
        px(stale_page_width.x + stale_page_width.width / 2.0),
        px(stale_page_width.y + stale_page_width.height / 2.0),
    ));
    harness.click_point(point(
        px(stale_tag_add.x + stale_tag_add.width / 2.0),
        px(stale_tag_add.y + stale_tag_add.height / 2.0),
    ));
    assert!(!harness.update(|shell, _, _| shell.state.effective_page_full_width(DOC)));
    assert_eq!(prop_value(&harness), after_edit);
    assert_eq!(
        harness.frame().elements.get("desktop.inspector.tag.create"),
        None
    );

    // Even after re-render on locked pane 0, custom.add and tag.add stay hidden/non-writable.
    assert_eq!(
        harness.interactive("desktop.inspector.page_width.full"),
        Some(false)
    );
    assert_eq!(harness.interactive("desktop.inspector.tag.add"), None);
    assert_eq!(harness.interactive("desktop.inspector.custom.add"), None);
    assert_eq!(harness.interactive(&custom_snap), None);
    harness.click("desktop.inspector.page_width.full");
    assert!(!harness.update(|shell, _, _| shell.state.effective_page_full_width(DOC)));
    assert_eq!(prop_value(&harness), after_edit);

    // Same doc in unlocked pane 1 stays editable in inspector (remove tag, blur commit, and deferred popover).
    harness.update(|shell, _, cx| {
        shell.state.split.active_pane = 1;
        cx.notify();
    });
    let chip_bounds = harness.bounds(&format!("desktop.inspector.tag.attached.{tag_id}"));
    harness.click_point(point(
        px(chip_bounds.x + chip_bounds.width - 10.0),
        px(chip_bounds.y + chip_bounds.height / 2.0),
    ));
    assert!(harness.update(|shell, _, _| {
        shell
            .state
            .store
            .get_doc(DOC)
            .expect("doc")
            .meta
            .tags
            .iter()
            .all(|id| id != &tag_id)
    }));

    // Unlocked pane 1 saves custom property edit on blur (`on_focus_out`).
    harness.click(&custom_snap);
    assert!(harness.frame().elements[&custom_snap].focused);
    harness.type_text("BlurredOk");
    harness.click("desktop.pane.1.topbar.more");
    harness.key("escape");
    let after_blur = prop_value(&harness);
    assert!(
        after_blur
            .as_deref()
            .is_some_and(|v| v.contains("BlurredOk")),
        "unlocked pane blur must save custom property, got {after_blur:?}"
    );

    // Focus PropertyInput, lock pane 1, then trigger `on_focus_out` by moving focus -> zero write.
    let (p1, t1) = harness.update(|shell, _, _| {
        let p = &shell.state.split.panes[1];
        (p.id, p.active_tab().id)
    });
    harness.click(&custom_snap);
    assert!(harness.frame().elements[&custom_snap].focused);
    harness.type_text("LockedBlur");
    harness.update(|shell, _, _| {
        assert!(shell.toggle_pane_lock(p1, t1, DOC));
    });
    harness.click("desktop.pane.1.topbar.more");
    harness.key("escape");
    assert_eq!(
        prop_value(&harness),
        after_blur,
        "locked pane on_focus_out must not write custom property"
    );

    // Unlock pane 1, open deferred `custom.add` popover, lock pane 1, then click create -> zero write.
    harness.update(|shell, _, cx| {
        assert!(!shell.toggle_pane_lock(p1, t1, DOC));
        cx.notify();
    });
    let prop_count_before = harness.update(|shell, _, _| {
        WorkspaceSession::custom_property_rows(shell.state.store.directory.db(), DOC).len()
    });
    harness.click("desktop.inspector.custom.add");
    assert_eq!(
        harness.interactive("desktop.inspector.custom.create.text"),
        Some(true)
    );
    harness.update(|shell, _, _| {
        assert!(shell.toggle_pane_lock(p1, t1, DOC));
    });
    harness.click("desktop.inspector.custom.create.text");
    assert_eq!(
        harness.update(|shell, _, _| {
            WorkspaceSession::custom_property_rows(shell.state.store.directory.db(), DOC).len()
        }),
        prop_count_before,
        "deferred custom property creation must block when pane is locked"
    );
    harness.key("escape");

    // Unlock pane 1, focus PropertyInput, switch workspace readonly, trigger blur -> zero write.
    harness.update(|shell, _, cx| {
        assert!(!shell.toggle_pane_lock(p1, t1, DOC));
        cx.notify();
    });
    harness.click(&custom_snap);
    assert!(harness.frame().elements[&custom_snap].focused);
    harness.type_text("ReadonlyBlur");
    harness.update(|shell, _, _| {
        shell.state.store.sqlite_backing = Some(SqliteLazyBacking::new(
            "readonly-preview.affine",
            "preview",
            0,
        ));
    });
    harness.click("desktop.pane.1.topbar.more");
    harness.key("escape");
    assert_eq!(
        prop_value(&harness),
        after_blur,
        "readonly workspace on_focus_out must not write custom property"
    );

    // 3. Readonly SQLite workspace blocks all inspector writes on unlocked pane 1 too.
    harness.update(|_shell, _, cx| {
        cx.notify();
    });
    assert_eq!(
        harness.interactive("desktop.inspector.page_width.full"),
        Some(false)
    );
    assert_eq!(harness.interactive("desktop.inspector.tag.add"), None);
    assert_eq!(harness.interactive("desktop.inspector.custom.add"), None);
    harness.click("desktop.inspector.page_width.full");
    assert!(!harness.update(|shell, _, _| shell.state.effective_page_full_width(DOC)));
    assert_eq!(prop_value(&harness), after_blur);

    // 4. Cloud readonly workspace (`is_cloud_workspace_readonly`, not SQLite) also blocks inspector writes.
    let host = ReadonlyCloudHost::new(true);
    let harness_cloud = Harness::open(
        {
            let mut s = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            s.inspector_tab = Some(DocInspectorTab::Info);
            s
        },
        1280,
        800,
    );
    mount_cloud_workspace(&harness_cloud, &host);
    harness_cloud.update(|shell, _, cx| {
        shell
            .state
            .navigate_active_pane(DesktopRoute::Doc(DOC.into()));
        shell.state.inspector_tab = Some(DocInspectorTab::Info);
        assert!(shell.is_cloud_workspace_readonly());
        assert!(!shell.state.store.is_readonly_sqlite());
        cx.notify();
    });
    assert_eq!(
        harness_cloud.interactive("desktop.inspector.page_width.full"),
        Some(false)
    );
    assert_eq!(harness_cloud.interactive("desktop.inspector.tag.add"), None);
    assert_eq!(
        harness_cloud.interactive("desktop.inspector.custom.add"),
        None
    );
    harness_cloud.click("desktop.inspector.page_width.full");
    assert!(!harness_cloud.update(|shell, _, _| shell.state.effective_page_full_width(DOC)));
}

#[test]
fn readonly_workspace_guards_sidebar_and_dnd_writes_while_allowing_split() {
    // Part A: Real Cloud Read-Only workspace (`sqlite_backing` is None).
    let host = ReadonlyCloudHost::new(true);
    let harness = Harness::open(
        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02"),
        1280,
        900,
    );
    mount_cloud_workspace(&harness, &host);
    assert!(harness.update(|shell, _, _| {
        shell.is_cloud_workspace_readonly()
            && shell.is_workspace_readonly()
            && !shell.state.store.is_readonly_sqlite()
    }));

    // Sidebar Import button is disabled in readonly cloud workspace.
    assert_eq!(harness.interactive("desktop.sidebar.import"), Some(false));

    // TreeMenu write commands blocked on cloud readonly, while Split remains usable.
    let title_before = harness.update(|shell, _, _| {
        shell
            .state
            .store
            .get_doc(DOC)
            .expect("doc")
            .meta
            .title
            .clone()
    });
    harness.right_click("desktop.sidebar.fav.doc-sync");
    assert_eq!(
        harness.interactive("desktop.sidebar.tree_menu.rename"),
        Some(false)
    );
    assert_eq!(
        harness.interactive("desktop.sidebar.tree_menu.trash"),
        Some(false)
    );
    assert_eq!(
        harness.interactive("desktop.sidebar.tree_menu.open_split"),
        Some(true)
    );
    harness.click("desktop.sidebar.tree_menu.rename");
    harness.click("desktop.sidebar.tree_menu.trash");
    assert_eq!(
        harness.update(|shell, _, _| {
            let entry = shell.state.store.get_doc(DOC).expect("doc");
            (entry.meta.title.clone(), entry.meta.trashed)
        }),
        (title_before.clone(), false)
    );
    harness.right_click(FOLDER_SNAP);
    assert_eq!(
        harness.interactive("desktop.sidebar.tree_menu.delete_folder"),
        Some(false)
    );

    // `Add docs` and `Add others` in cloud readonly stay disabled and do not attach links.
    let links_before = harness.folder_links(FOLDER);
    assert_eq!(
        harness.interactive("desktop.sidebar.tree_menu.add_docs"),
        Some(false)
    );
    assert_eq!(
        harness.interactive("desktop.sidebar.tree_menu.add_others"),
        Some(false)
    );
    harness.click("desktop.sidebar.tree_menu.add_others");
    assert_eq!(
        harness.interactive("desktop.sidebar.tree_menu.add_collections"),
        None
    );
    assert_eq!(harness.folder_links(FOLDER), links_before);
    harness.key("escape");

    // DnD folder hover shows no drop badge (`dispatch::plan` returns `None`) and drop makes zero writes.
    let folder_center = {
        let b = harness.bounds(FOLDER_SNAP);
        point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
    };
    harness.start_drag("desktop.sidebar.fav.doc-sync", folder_center);
    let hover_elements = harness.frame().elements;
    assert!(
        !hover_elements.contains_key("desktop.dnd.preview.badge"),
        "cloud readonly folder hover must not activate drop badge"
    );
    assert!(!hover_elements.contains_key("desktop.dnd.split_indicator"));
    harness.finish_drag(folder_center);
    assert_eq!(harness.folder_links(FOLDER), links_before);
    assert_eq!(
        harness.update(|shell, _, _| shell.state.split.panes.len()),
        1
    );

    // DnD Split edge hover shows split indicator and drop SUCCEEDS in cloud readonly!
    let pane = harness.bounds("desktop.pane.0");
    let right_edge = point(
        px(pane.x + pane.width - 12.0),
        px(pane.y + pane.height / 2.0),
    );
    harness.start_drag("desktop.sidebar.fav.doc-sync", right_edge);
    assert!(
        harness
            .frame()
            .elements
            .contains_key("desktop.dnd.split_indicator"),
        "cloud readonly split edge hover must show split indicator"
    );
    harness.finish_drag(right_edge);
    assert_eq!(
        harness.update(|shell, _, _| shell.state.split.panes.len()),
        2,
        "readonly cloud workspace must allow Split drag-and-drop"
    );

    // Part B: Menu / LinkPicker / Drag opened while writable, then workspace becomes readonly before commit.
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
    let toctou = Harness::open(state, 1280, 900);
    let links_before = toctou.folder_links(FOLDER);

    // Open LinkPicker while writable -> switch workspace readonly before commit.
    toctou.right_click(FOLDER_SNAP);
    toctou.click("desktop.sidebar.tree_menu.add_others");
    toctou.click("desktop.sidebar.tree_menu.add_collections");
    assert_eq!(
        toctou.interactive("desktop.sidebar.link_picker.item.0"),
        Some(true)
    );
    toctou.update(|shell, _, cx| {
        shell.state.store.sqlite_backing =
            Some(SqliteLazyBacking::new("readonly.affine", "preview", 0));
        cx.notify();
    });
    toctou.frame();
    toctou.frame();
    assert_eq!(
        toctou.interactive("desktop.sidebar.link_picker.item.0"),
        None,
        "readonly after picker open must dismiss the picker"
    );
    assert_eq!(
        toctou.folder_links(FOLDER),
        links_before,
        "readonly after picker open must not link"
    );

    // Reset writable, open TreeMenu on fav doc -> switch readonly -> click Trash & Rename -> zero writes.
    toctou.update(|shell, _, cx| {
        shell.state.store.sqlite_backing = None;
        cx.notify();
    });
    let doc_title = toctou.update(|shell, _, _| {
        shell
            .state
            .store
            .get_doc(DOC)
            .expect("doc")
            .meta
            .title
            .clone()
    });
    toctou.right_click("desktop.sidebar.fav.doc-sync");
    assert_eq!(
        toctou.interactive("desktop.sidebar.tree_menu.trash"),
        Some(true)
    );
    toctou.update(|shell, _, _| {
        shell.state.store.sqlite_backing =
            Some(SqliteLazyBacking::new("readonly.affine", "preview", 0));
    });
    toctou.click("desktop.sidebar.tree_menu.trash");
    assert!(!toctou.update(|shell, _, _| toctou.doc_trashed(shell, DOC)));
    assert_eq!(
        toctou.update(|shell, _, _| shell
            .state
            .store
            .get_doc(DOC)
            .expect("doc")
            .meta
            .title
            .clone()),
        doc_title
    );
    toctou.key("escape");
    assert_eq!(toctou.interactive("desktop.sidebar.tree_menu"), None);

    // Reset writable, start DnD onto folder -> switch readonly BEFORE release -> zero link write.
    toctou.update(|shell, _, cx| {
        shell.state.store.sqlite_backing = None;
        cx.notify();
    });
    let folder_center = {
        let b = toctou.bounds(FOLDER_SNAP);
        point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
    };
    toctou.start_drag("desktop.sidebar.fav.doc-sync", folder_center);
    toctou.update(|shell, _, _| {
        shell.state.store.sqlite_backing =
            Some(SqliteLazyBacking::new("readonly.affine", "preview", 0));
    });
    toctou.finish_drag(folder_center);
    assert_eq!(
        toctou.folder_links(FOLDER),
        links_before,
        "readonly before drop release must not link"
    );
    assert_eq!(
        toctou.update(|shell, _, _| shell.state.split.panes.len()),
        1
    );

    // While SQLite workspace is readonly, tree menu `Open in split view` still opens a second pane.
    toctou.right_click("desktop.sidebar.fav.doc-sync");
    assert_eq!(
        toctou.interactive("desktop.sidebar.tree_menu.open_split"),
        Some(true)
    );
    toctou.click("desktop.sidebar.tree_menu.open_split");
    assert_eq!(
        toctou.update(|shell, _, _| (
            shell.state.split.panes.len(),
            shell.state.split.panes[1].active_route().clone(),
        )),
        (2, DesktopRoute::Doc(DOC.into()))
    );
}

#[test]
fn split_close_and_lock_switch_retarget_property_and_database_inputs() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let prop_id = state
        .store
        .create_custom_property(DOC, "Status", "text")
        .expect("create custom property");
    let diff = {
        let entry = state.store.docs.get("doc-arch").expect("parent doc");
        let note = entry.note_id.clone();
        let mut replica = PageDocSession::new("doc-arch", 0x7e57).expect("replica");
        replica
            .apply_remote_update_v1(
                &entry
                    .try_session()
                    .unwrap()
                    .encode_update_v1()
                    .expect("encode update"),
            )
            .expect("apply update");
        let mut reference = AHashMap::default();
        reference.insert("type".to_owned(), Any::String("LinkedPage".into()));
        reference.insert("pageId".to_owned(), Any::String(DOC.into()));
        let format = BTreeMap::from([("reference".to_owned(), Any::Object(Box::new(reference)))]);
        replica
            .structural_edit(100, move |page| {
                page.add_block(
                    "db-r3",
                    BlockSpec::Database(DatabaseSpec {
                        title: "Roadmap".into(),
                        columns: vec![
                            DatabaseColumnSpec {
                                id: "col-title".into(),
                                column_type: "title".into(),
                                name: "Title".into(),
                                data: json!({}),
                            },
                            DatabaseColumnSpec {
                                id: "col-notes".into(),
                                column_type: "rich-text".into(),
                                name: "Notes".into(),
                                data: json!({}),
                            },
                        ],
                        views: vec![DatabaseViewSpec {
                            id: "view-table".into(),
                            name: "Table".into(),
                            mode: "table".into(),
                            raw: json!({"columns": []}),
                        }],
                        cells: BTreeMap::new(),
                    }),
                    Some(&note),
                    None,
                    101,
                )?;
                page.add_block(
                    "row-r3",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some("db-r3"),
                    None,
                    102,
                )?;
                page.inner_mut().text_apply_delta(
                    &TypeTarget::Path(TypePath::root("blocks").key("row-r3").key("prop:text")),
                    &[TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(format),
                    }],
                )?;
                Ok(())
            })
            .expect("seed database backlink");
        replica
            .encode_diff_v1(
                &entry
                    .try_session()
                    .unwrap()
                    .encode_state_vector_v1()
                    .expect("sv"),
            )
            .expect("diff")
    };
    assert!(state.store.apply_remote_doc_update("doc-arch", &diff));
    let db_row_key = state
        .store
        .database_backlink_rows(DOC, &mut Default::default())
        .0
        .into_iter()
        .next()
        .expect("backlink row")
        .key
        .clone();
    state.navigate_active_pane(DesktopRoute::Doc(DOC.into()));
    state.open_doc_in_split(DOC);
    state.split.active_pane = 0;
    state.inspector_tab = Some(DocInspectorTab::Info);

    let harness = Harness::open(state, 1280, 800);
    let custom_snap = format!("desktop.inspector.custom.{prop_id}.value");
    let db_header = format!("desktop.inspector.database.{db_row_key}");
    let db_cell_snap = format!("{db_header}.cell.col-notes.value");
    let prop_value = |harness: &Harness| -> Option<String> {
        harness.update(|shell, _, _| {
            WorkspaceSession::custom_property_rows(shell.state.store.directory.db(), DOC)
                .into_iter()
                .find(|(info, _)| info.id == prop_id)
                .map(|(_, value)| value)
        })
    };
    let db_note_value = |harness: &Harness| -> Option<String> {
        harness.update(|shell, _, _| {
            let mut cache = Default::default();
            let (rows, _) = shell.state.store.database_backlink_rows(DOC, &mut cache);
            let row = rows.into_iter().find(|r| r.key == db_row_key)?;
            shell
                .state
                .store
                .database_backlink_cells(&mut cache, &row)
                .into_iter()
                .find(|(col, _)| col.id == "col-notes")
                .and_then(|(_, val)| val.as_str().map(ToOwned::to_owned))
        })
    };
    let replace_input = |harness: &Harness, snap: &str, blur_snap: &str, text: &str| {
        harness.click(snap);
        harness.key("end");
        for _ in 0..32 {
            harness.key("backspace");
        }
        harness.type_text(text);
        harness.click(blur_snap);
        harness.key("escape");
    };

    // 1. Both panes writable: save custom text + database note on pane 0, then close_view pane 0
    //    and edit directly on remaining pane WITHOUT closing/reopening Info.
    replace_input(
        &harness,
        &custom_snap,
        "desktop.topbar.more",
        "ReadyBeforeClose",
    );
    assert_eq!(prop_value(&harness).as_deref(), Some("ReadyBeforeClose"));
    harness.click(&db_header);
    replace_input(
        &harness,
        &db_cell_snap,
        "desktop.topbar.more",
        "DbBeforeClose",
    );
    assert_eq!(db_note_value(&harness).as_deref(), Some("DbBeforeClose"));

    harness.update(|shell, window, cx| assert!(shell.close_view(window, cx)));
    replace_input(
        &harness,
        &custom_snap,
        "desktop.topbar.more",
        "RemainingPane",
    );
    assert_eq!(
        prop_value(&harness).as_deref(),
        Some("RemainingPane"),
        "remaining writable pane must commit custom property after close_view without reopening Info"
    );
    if !harness.frame().elements.contains_key(&db_cell_snap) {
        harness.click(&db_header);
    }
    replace_input(
        &harness,
        &db_cell_snap,
        "desktop.topbar.more",
        "DbRemaining",
    );
    assert_eq!(
        db_note_value(&harness).as_deref(),
        Some("DbRemaining"),
        "remaining writable pane must commit database backlink cell after close_view without reopening Info"
    );

    // 2. Re-split same doc, lock pane 0, leave pane 1 unlocked -> switch panes without reopening
    //    Info: unlocked pane saves while locked pane blocks writes cleanly.
    harness.update(|shell, _, cx| {
        shell.state.open_doc_in_split(DOC);
        let p0 = shell.state.split.panes[0].id;
        let t0 = shell.state.split.panes[0].active_tab().id;
        assert!(shell.toggle_pane_lock(p0, t0, DOC));
        shell.state.split.active_pane = 1;
        cx.notify();
    });
    replace_input(
        &harness,
        &custom_snap,
        "desktop.pane.1.topbar.more",
        "UnlockedPane1",
    );
    assert_eq!(prop_value(&harness).as_deref(), Some("UnlockedPane1"));
    harness.click(&db_header);
    replace_input(
        &harness,
        &db_cell_snap,
        "desktop.pane.1.topbar.more",
        "DbUnlockedPane1",
    );
    assert_eq!(db_note_value(&harness).as_deref(), Some("DbUnlockedPane1"));

    harness.update(|shell, _, cx| {
        shell.state.split.active_pane = 0;
        cx.notify();
    });
    assert_eq!(harness.interactive(&custom_snap), None);
    assert_eq!(harness.interactive(&db_cell_snap), None);
    assert_eq!(prop_value(&harness).as_deref(), Some("UnlockedPane1"));
    assert_eq!(db_note_value(&harness).as_deref(), Some("DbUnlockedPane1"));
}

const FOLDER_SNAP: &str = "desktop.sidebar.folder.f-specs";

trait DocTrashedExt {
    fn doc_trashed(&self, shell: &DesktopShellView, id: &str) -> bool;
}

impl DocTrashedExt for Harness {
    fn doc_trashed(&self, shell: &DesktopShellView, id: &str) -> bool {
        shell
            .state
            .store
            .get_doc(id)
            .is_some_and(|e| e.meta.trashed)
    }
}

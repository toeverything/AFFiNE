//! Parity tests for the desktop local workspace Share menu (`LocalSharePage`),
//! unified `Copy link` split button, selection-aware links, `Enable AFFiNE Cloud`
//! entry flows, and `Export` tab behavior.

use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc};

use affine_client::{
    ClientError,
    auth::{
        AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    host::PlatformKind,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, DocPublicationPort, DocShareState,
        LoginExchange, LoginPreflight, OAuthStart, PublicDocSummary, PublicDocViewMode, Quota,
        RefreshAttempt, RemoteError, RemoteFuture, RemoteWorkspace, ServerProbe, ServerProbePort,
        SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, DocViewMode, WorkspaceKind,
    cloud::{
        DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopCollabPorts, DesktopMigration,
    },
    register_desktop_fonts,
};
use affine_i18n::Key;
use affine_store::{AccountScope, CanonicalOrigin};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use playground::editor_session::{DocPoint, DocumentSelection};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, ClipboardItem,
    HeadlessPlatform, HeadlessWindow, Keystroke, PlatformWindow, SnapshotRect, WindowBounds,
    WindowHandle, WindowOptions, audit_frame_snapshot, point, px, size,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

const THEMES: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];
const SHARE_BTN: &str = "desktop.topbar.share";
const MORE_BTN: &str = "desktop.topbar.more";
const MENU_SHARE: &str = "desktop.header.menu.share";
const SHARE_MENU: &str = "desktop.header.share";
const SHARE_DISMISS: &str = "desktop.header.share.dismiss";
const TAB_SHARE: &str = "desktop.header.share.tab_share";
const TAB_EXPORT: &str = "desktop.header.share.tab_export";
const LOCAL_CARD: &str = "desktop.header.share.local_card";
const LOCAL_DESC: &str = "desktop.header.share.enable_cloud_desc";
const ENABLE_CLOUD: &str = "desktop.header.share.enable_cloud";
const LOCAL_GRAPHIC: &str = "desktop.header.share.local_graphic";
const COPY_GROUP: &str = "desktop.header.share.copy_group";
const COPY_BTN: &str = "desktop.header.share.copy";
const MODES_BTN: &str = "desktop.header.share.modes";
const COPY_MENU: &str = "desktop.header.share.menu";
const COPY_PAGE: &str = "desktop.header.share.page";
const COPY_EDGELESS: &str = "desktop.header.share.edgeless";
const COPY_SELECTION: &str = "desktop.header.share.selection";

#[derive(Clone, Default)]
struct CountingPublicationPort {
    get_calls: Rc<RefCell<usize>>,
}

impl DocPublicationPort for CountingPublicationPort {
    fn get_doc_share_state<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        *self.get_calls.borrow_mut() += 1;
        let doc_id = doc_id.to_owned();
        Box::pin(async move {
            Ok(DocShareState {
                doc_id,
                public: false,
                mode: PublicDocViewMode::Page,
                can_publish: true,
                can_unpublish: true,
            })
        })
    }

    fn publish_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
        mode: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState> {
        let doc_id = doc_id.to_owned();
        Box::pin(async move {
            Ok(DocShareState {
                doc_id,
                public: true,
                mode,
                can_publish: true,
                can_unpublish: true,
            })
        })
    }

    fn revoke_public_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let doc_id = doc_id.to_owned();
        Box::pin(async move {
            Ok(DocShareState {
                doc_id,
                public: false,
                mode: PublicDocViewMode::Page,
                can_publish: true,
                can_unpublish: true,
            })
        })
    }

    fn list_public_docs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[derive(Clone)]
struct MockCloudHost {
    primary_origin: CanonicalOrigin,
    inner: Rc<RefCell<MockCloudMemory>>,
}

#[derive(Default)]
struct MockCloudMemory {
    vault: BTreeMap<AccountScope, AccountCredentials>,
    migration_starts: usize,
}

impl MockCloudHost {
    fn new(signed_in: bool) -> Self {
        let primary_origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
        let mut vault = BTreeMap::new();
        if signed_in {
            let scope = AccountScope {
                origin: primary_origin.clone(),
                user_id: "lin".into(),
            };
            vault.insert(
                scope.clone(),
                AccountCredentials {
                    scope,
                    generation: 1,
                    session_epoch: 1,
                    session: SessionInfo {
                        id: "sess-1".into(),
                        device_name: None,
                        expires_at_ms: None,
                        ..Default::default()
                    },
                    credential: StoredCredential::Tokens {
                        access_token: "tok-active".into(),
                        refresh_token: "ref-active".into(),
                        access_expires_at_ms: None,
                    },
                    pending_refresh: None,
                    session_expired: false,
                },
            );
        }
        Self {
            primary_origin,
            inner: Rc::new(RefCell::new(MockCloudMemory {
                vault,
                migration_starts: 0,
            })),
        }
    }

    fn controller(&self) -> DesktopCloud {
        DesktopCloud::new(
            PlatformKind::Desktop,
            self.primary_origin.clone(),
            Box::new(self.clone()),
            Box::new(self.clone()),
            Box::new(self.clone()),
        )
    }

    fn migration_starts(&self) -> usize {
        self.inner.borrow().migration_starts
    }
}

fn unsupported<T>() -> RemoteFuture<'static, T> {
    Box::pin(async { Err(RemoteError::ReadOnly) })
}

impl SessionPort for MockCloudHost {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        unsupported()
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
        Box::pin(async { Ok(()) })
    }

    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        unsupported()
    }
}

impl CatalogPort for MockCloudHost {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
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
        let id = scope.user_id.clone();
        Box::pin(async move {
            Ok(AccountProfile {
                id,
                email: Some("lin@example.com".into()),
                name: Some("Lin".into()),
                avatar_url: None,
            })
        })
    }

    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        unsupported()
    }
}

unsupported_settings_ports!(MockCloudHost);

impl ServerProbePort for MockCloudHost {
    fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(async {
            Ok(ServerProbe {
                name: "Self-hosted AFFiNE".into(),
                version: "0.27.5".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: None,
                config: None,
            })
        })
    }
}

impl CredentialVault for MockCloudHost {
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

impl DesktopCloudHost for MockCloudHost {
    fn apply_account_effect(&mut self, _: AuthEffect, _: i64) -> SourceFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async { Ok(0) })
    }

    fn open_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        Box::pin(async { Err(ClientError::Remote(RemoteError::ReadOnly)) })
    }

    fn prepare_migration<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        self.inner.borrow_mut().migration_starts += 1;
        Box::pin(async { Err(ClientError::Remote(RemoteError::ReadOnly)) })
    }

    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        Box::pin(async { Ok("https://app.affine.pro/complete-sign-in".into()) })
    }

    fn open_authorization_url<'a>(&'a mut self, _: &'a str, _: &'a str) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct Desktop {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Desktop {
    fn open(theme: ThemeMode, doc: &str, mode: DocViewMode) -> Result<Self> {
        Self::open_sized(theme, doc, mode, 1280, 800)
    }

    fn open_sized(
        theme: ThemeMode,
        doc: &str,
        mode: DocViewMode,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-06");
        state.open_doc_in_active_pane_with_mode(doc, Some(mode));
        Self::open_state_sized(state, width, height)
    }

    fn open_state(state: DesktopAppState) -> Result<Self> {
        Self::open_state_sized(state, 1280, 800)
    }

    fn open_state_sized(state: DesktopAppState, width: u32, height: u32) -> Result<Self> {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx)?;
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
        })?;
        let window = platform
            .windows()
            .into_iter()
            .next()
            .context("desktop window")?;
        let desktop = Self {
            platform,
            app,
            handle,
            window,
        };
        desktop.frame();
        Ok(desktop)
    }

    fn open_share_popover(&self) -> Result<()> {
        if self.has(SHARE_BTN)? {
            self.click(SHARE_BTN)
        } else {
            self.click(MORE_BTN)?;
            self.click(MENU_SHARE)
        }
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> R,
    ) -> Result<R> {
        let res = self.app.update(|cx| self.handle.update(cx, f))?;
        self.platform.run_until_parked();
        Ok(res)
    }

    fn has(&self, id: &str) -> Result<bool> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window.frame_snapshot().elements.contains_key(id)
            })
        })
    }

    fn bounds(&self, id: &str) -> Result<SnapshotRect> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .map(|element| element.bounds)
                    .with_context(|| format!("find {id}"))
            })
        })?
    }

    fn text(&self, id: &str) -> Result<String> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .and_then(|element| element.text.clone())
                    .with_context(|| format!("find text of {id}"))
            })
        })?
    }

    fn click(&self, id: &str) -> Result<()> {
        let at = self.bounds(id)?;
        self.window
            .simulate_click(point(px(at.x + at.width / 2.0), px(at.y + at.height / 2.0)));
        self.frame();
        Ok(())
    }

    fn click_point(&self, x: f32, y: f32) {
        self.window.simulate_click(point(px(x), px(y)));
        self.frame();
    }

    fn key(&self, key: &'static str) -> Result<()> {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
            })
        })?;
        self.frame();
        Ok(())
    }

    fn clipboard(&self) -> Option<String> {
        self.app
            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn set_clipboard(&self, text: &str) {
        let value = text.to_owned();
        self.app
            .update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(value)));
    }

    fn audit_share_violations(&self) -> Result<Vec<String>> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                audit_frame_snapshot(window.frame_snapshot())
                    .into_iter()
                    .filter(|v| v.element_id.starts_with("desktop.header.share"))
                    .map(|v| format!("{v:?}"))
                    .collect()
            })
        })
    }

    fn image(&self) -> Result<image::RgbaImage> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.render_to_image())
        })?
    }
}

#[test]
fn local_share_popover_geometry_layout_and_zero_cloud_queries() -> Result<()> {
    for theme in THEMES {
        for mode in [DocViewMode::Page, DocViewMode::Edgeless] {
            let desktop = Desktop::open(theme, "doc-arch", mode)?;
            let pub_port = CountingPublicationPort::default();
            desktop.update(|shell, _, cx| {
                shell.attach_collab_ports(
                    DesktopCollabPorts {
                        publication: Some(Box::new(pub_port.clone())),
                        ..Default::default()
                    },
                    cx,
                );
            })?;
            desktop.frame();

            let share_btn = desktop.bounds(SHARE_BTN)?;
            desktop.click(SHARE_BTN)?;

            // Non-modal, 420px wide, right-aligned below Share button, zero cloud queries, no blocking dismiss layer.
            assert_eq!(*pub_port.get_calls.borrow(), 0, "{theme:?} {mode:?}");
            assert!(!desktop.has("desktop.header.dialog.backdrop")?);
            assert!(!desktop.has(SHARE_DISMISS)?);
            let popover = desktop.bounds(SHARE_MENU)?;
            assert_eq!(popover.width, 420.0, "{theme:?} {mode:?} width");
            assert!(
                (popover.right() - share_btn.right()).abs() <= 2.0,
                "{theme:?} {mode:?} right-aligned: popover={} share={}",
                popover.right(),
                share_btn.right()
            );
            assert!(popover.y >= share_btn.bottom(), "{theme:?} {mode:?} below");

            // Dual tabs + LocalSharePage card + official icon + zero cloud publish/invite controls.
            assert_eq!(desktop.text(TAB_SHARE)?, "Share");
            assert_eq!(desktop.text(TAB_EXPORT)?, "Export");
            assert!(desktop.has(LOCAL_CARD)?);
            assert_eq!(
                desktop.text(LOCAL_DESC)?,
                "Sharing docs requires AFFiNE Sync."
            );
            assert_eq!(desktop.text(ENABLE_CLOUD)?, "Enable AFFiNE Sync");
            assert!(desktop.has(LOCAL_GRAPHIC)?);
            for cloud_only in [
                "desktop.header.share.publish_section",
                "desktop.header.share.publish_loading",
                "desktop.header.share.publish_toggle",
            ] {
                assert!(!desktop.has(cloud_only)?, "{cloud_only} on local workspace");
            }

            // Unified Copy link | v split button geometry: full inner width (420 - 2*12 pad - 2*1 border), flush 1px divider.
            let group = desktop.bounds(COPY_GROUP)?;
            let copy = desktop.bounds(COPY_BTN)?;
            let modes = desktop.bounds(MODES_BTN)?;
            assert_eq!(group.width, 394.0, "{theme:?} {mode:?} split width");
            assert!((copy.y - modes.y).abs() <= 0.5);
            assert!((copy.height - modes.height).abs() <= 0.5);
            assert!(
                (modes.x - copy.right() - 1.0).abs() <= 0.5,
                "flush 1px divider between copy ({copy:?}) and modes ({modes:?})"
            );
            assert_eq!(desktop.audit_share_violations()?, Vec::<String>::new());

            // Open dropdown and audit zero violations + right-aligned menu.
            desktop.click(MODES_BTN)?;
            let dropdown = desktop.bounds(COPY_MENU)?;
            assert!((dropdown.right() - popover.right()).abs() <= 1.0);
            assert!(dropdown.y >= popover.bottom());
            assert_eq!(desktop.audit_share_violations()?, Vec::<String>::new());

            // Outside click closes popover.
            desktop.click_point(12.0, 400.0);
            assert!(!desktop.has(SHARE_MENU)?);

            // Reopen and close with Escape.
            desktop.click(SHARE_BTN)?;
            assert!(desktop.has(SHARE_MENU)?);
            desktop.key("escape")?;
            assert!(!desktop.has(SHARE_MENU)?);
        }
    }
    Ok(())
}

#[test]
fn local_share_copy_link_and_selection_modes_match_web() -> Result<()> {
    for mode in [DocViewMode::Page, DocViewMode::Edgeless] {
        let desktop = Desktop::open(ThemeMode::Light, "doc-arch", mode)?;
        let ws_id =
            desktop.update(|shell, _, _| shell.state.store.active_workspace().id.clone())?;
        let base = format!("https://app.affine.pro/workspace/{ws_id}/doc-arch");

        desktop.click(SHARE_BTN)?;
        assert_eq!(desktop.text(COPY_BTN)?, "Copy Link");
        desktop.click(COPY_BTN)?;
        let expected_default = match mode {
            DocViewMode::Page => base.clone(),
            DocViewMode::Edgeless => format!("{base}?mode=edgeless"),
        };
        let copied = desktop.clipboard().context("default copied link")?;
        assert_eq!(copied, expected_default, "mode={mode:?}");
        assert!(
            !copied.contains("/share/"),
            "must never generate public URL"
        );
        assert_eq!(desktop.text(COPY_BTN)?, "Copied to clipboard");

        // Dropdown lists all 3 explicit items and disables selection when empty.
        desktop.click(MODES_BTN)?;
        assert_eq!(desktop.text(COPY_PAGE)?, "Copy Link to Page Mode");
        assert_eq!(desktop.text(COPY_EDGELESS)?, "Copy Link to Edgeless Mode");
        assert_eq!(desktop.text(COPY_SELECTION)?, "Copy Link to Selected Block");

        desktop.set_clipboard("sentinel");
        desktop.click(COPY_SELECTION)?;
        assert_eq!(
            desktop.clipboard().as_deref(),
            Some("sentinel"),
            "disabled selection item must not overwrite clipboard"
        );
        assert_eq!(desktop.text(COPY_BTN)?, "Copy Link");

        // Explicit Page and Edgeless dropdown items.
        for (item, suffix) in [(COPY_PAGE, "?mode=page"), (COPY_EDGELESS, "?mode=edgeless")] {
            if !desktop.has(COPY_MENU)? {
                desktop.click(MODES_BTN)?;
            }
            desktop.click(item)?;
            assert_eq!(
                desktop.clipboard().as_deref(),
                Some(format!("{base}{suffix}").as_str())
            );
            assert_eq!(desktop.text(COPY_BTN)?, "Copied to clipboard");
        }
    }

    // Page mode: collapsed caret keeps selection disabled; non-empty text selection enables it.
    let page = Desktop::open(ThemeMode::Light, "doc-arch", DocViewMode::Page)?;
    let ws_id = page.update(|shell, _, _| shell.state.store.active_workspace().id.clone())?;
    page.update(|shell, window, cx| {
        let pane_id = shell.state.split.active().id;
        let editor = shell
            .editor_host()
            .pane_entity(pane_id)
            .expect("page editor");
        editor.update(cx, |view, cx| {
            view.select_document_range(
                DocumentSelection::caret(DocPoint::new("p-1", 2)),
                window,
                cx,
            );
        });
    })?;
    page.frame();
    page.click(SHARE_BTN)?;
    page.click(MODES_BTN)?;
    page.set_clipboard("caret-sentinel");
    page.click(COPY_SELECTION)?;
    assert_eq!(page.clipboard().as_deref(), Some("caret-sentinel"));

    // Non-empty text selection on p-1.
    page.key("escape")?;
    page.key("escape")?;
    page.update(|shell, window, cx| {
        let pane_id = shell.state.split.active().id;
        let editor = shell
            .editor_host()
            .pane_entity(pane_id)
            .expect("page editor");
        editor.update(cx, |view, cx| {
            view.select_document_range(
                DocumentSelection {
                    anchor: DocPoint::new("p-1", 0),
                    focus: DocPoint::new("p-1", 4),
                },
                window,
                cx,
            );
        });
    })?;
    page.frame();
    page.click(SHARE_BTN)?;
    page.click(MODES_BTN)?;
    page.click(COPY_SELECTION)?;
    assert_eq!(
        page.clipboard().as_deref(),
        Some(
            format!("https://app.affine.pro/workspace/{ws_id}/doc-arch?mode=page&blockIds=p-1")
                .as_str()
        )
    );

    // Edgeless mode: selecting a note block + a surface shape generates both blockIds and elementIds.
    let board = Desktop::open(ThemeMode::Light, "doc-board", DocViewMode::Edgeless)?;
    let board_ws = board.update(|shell, _, _| shell.state.store.active_workspace().id.clone())?;
    board.update(|shell, _, cx| {
        let pane_id = shell.state.split.active().id;
        let editor = shell
            .editor_host()
            .pane_entity(pane_id)
            .expect("board editor");
        editor.update(cx, |view, cx| {
            view.edgeless_set_selection(["note-board".into(), "shape-sidebar".into()], cx);
        });
    })?;
    board.frame();
    board.click(SHARE_BTN)?;
    board.click(MODES_BTN)?;
    board.click(COPY_SELECTION)?;
    assert_eq!(
        board.clipboard().as_deref(),
        Some(
            format!(
                "https://app.affine.pro/workspace/{board_ws}/doc-board?mode=edgeless&blockIds=note-board&elementIds=shape-sidebar"
            )
            .as_str()
        )
    );
    Ok(())
}

#[test]
fn local_share_enable_cloud_flows_and_cancel_have_zero_side_effects() -> Result<()> {
    // 1. Unauthenticated: opening Share and cancelling Sign-In have zero side effects.
    let signed_out_host = MockCloudHost::new(false);
    let signed_out = Desktop::open(ThemeMode::Light, "doc-arch", DocViewMode::Page)?;
    signed_out.update(|shell, _, cx| shell.attach_cloud(signed_out_host.controller(), cx))?;
    signed_out.frame();
    signed_out.click(SHARE_BTN)?;
    assert!(!signed_out.has("desktop.shell.cloud_dialog")?);
    assert_eq!(signed_out_host.migration_starts(), 0);
    signed_out.click(ENABLE_CLOUD)?;
    assert!(!signed_out.has(SHARE_MENU)?);
    assert!(signed_out.has("desktop.shell.cloud_dialog")?);
    assert!(signed_out.has("desktop.shell.cloud_email")?);
    signed_out.click("desktop.shell.cloud_close")?;
    assert!(!signed_out.has("desktop.shell.cloud_dialog")?);
    assert_eq!(signed_out_host.migration_starts(), 0);
    assert_eq!(
        signed_out.update(|shell, _, _| shell.state.store.active_workspace().kind)?,
        WorkspaceKind::Local
    );

    // 2. Authenticated single-server: opens confirmation dialog first; cancelling has zero side effects.
    let signed_in_host = MockCloudHost::new(true);
    let signed_in = Desktop::open(ThemeMode::Light, "doc-arch", DocViewMode::Page)?;
    signed_in.update(|shell, _, cx| shell.attach_cloud(signed_in_host.controller(), cx))?;
    signed_in.frame();
    signed_in.click(SHARE_BTN)?;
    signed_in.click(ENABLE_CLOUD)?;
    assert!(!signed_in.has(SHARE_MENU)?);
    assert!(signed_in.has("desktop.shell.cloud_enable")?);
    assert_eq!(signed_in_host.migration_starts(), 0);
    signed_in.click("desktop.shell.cloud_close")?;
    assert!(!signed_in.has("desktop.shell.cloud_dialog")?);
    assert_eq!(signed_in_host.migration_starts(), 0);
    assert_eq!(
        signed_in.update(|shell, _, _| shell.state.store.active_workspace().kind)?,
        WorkspaceKind::Local
    );

    // 3. Authenticated multi-server: shows server picker first; Cancel has 0 side effects; picking opens confirm.
    signed_in.click("desktop.sidebar.workspace_switcher")?;
    signed_in.click("desktop.sidebar.add_server")?;
    let mut win = signed_in.window.clone();
    let mut handler = win.take_input_handler().context("server URL input")?;
    handler.replace_text_in_range(None, "https://selfhosted.example.com");
    win.set_input_handler(handler);
    signed_in.frame();
    signed_in.click("Add server")?;
    signed_in.click("desktop.shell.cloud_close")?;

    signed_in.click(SHARE_BTN)?;
    signed_in.click(ENABLE_CLOUD)?;
    assert!(signed_in.has("desktop.header.share.server.0")?);
    assert!(signed_in.has("desktop.header.share.server.1")?);
    assert!(!signed_in.has("desktop.shell.cloud_dialog")?);
    assert_eq!(signed_in_host.migration_starts(), 0);

    // Cancel returns cleanly to local card with 0 side effects.
    signed_in.click("desktop.header.share.server_cancel")?;
    assert!(signed_in.has(ENABLE_CLOUD)?);
    assert!(!signed_in.has("desktop.shell.cloud_dialog")?);
    assert_eq!(signed_in_host.migration_starts(), 0);

    // Picking the signed-in primary server opens Enable Cloud confirmation.
    signed_in.click(ENABLE_CLOUD)?;
    signed_in.click("desktop.header.share.server.0")?;
    assert!(signed_in.has("desktop.shell.cloud_enable")?);
    assert_eq!(signed_in_host.migration_starts(), 0);
    Ok(())
}

#[test]
fn local_share_export_tab_shows_visual_formats_and_print_only_in_page() -> Result<()> {
    for (mode, expect_page_only) in [(DocViewMode::Page, true), (DocViewMode::Edgeless, false)] {
        let desktop = Desktop::open(ThemeMode::Light, "doc-arch", mode)?;
        desktop.click(SHARE_BTN)?;
        desktop.click(TAB_EXPORT)?;
        assert_eq!(
            desktop.text("desktop.header.share.export_desc")?,
            "Download a static copy of your doc to share with others"
        );
        for shared in [
            "desktop.header.export.html",
            "desktop.header.export.markdown",
            "desktop.header.export.copy_markdown",
            "desktop.header.export.snapshot",
        ] {
            assert!(desktop.has(shared)?, "{mode:?} missing {shared}");
        }
        for page_only in [
            "desktop.header.export.png",
            "desktop.header.export.pdf",
            "desktop.header.share.print_desc",
            "desktop.header.export.print",
        ] {
            assert_eq!(
                desktop.has(page_only)?,
                expect_page_only,
                "{mode:?} {page_only}"
            );
        }
    }
    Ok(())
}

#[test]
fn local_share_non_modal_click_through_and_two_stage_escape() -> Result<()> {
    let desktop = Desktop::open(ThemeMode::Light, "doc-arch", DocViewMode::Page)?;

    // 1. Open Share + Copy link dropdown: first Escape closes only dropdown, second closes Share.
    desktop.click(SHARE_BTN)?;
    desktop.click(MODES_BTN)?;
    assert!(desktop.has(SHARE_MENU)?);
    assert!(desktop.has(COPY_MENU)?);

    desktop.key("escape")?;
    assert!(!desktop.has(COPY_MENU)?, "first Escape must close dropdown");
    assert!(
        desktop.has(SHARE_MENU)?,
        "first Escape must keep Share popover open"
    );

    desktop.key("escape")?;
    assert!(!desktop.has(SHARE_MENU)?, "second Escape must close Share");

    // 2. Clicking inside Share card while dropdown is open closes only the dropdown.
    desktop.click(SHARE_BTN)?;
    desktop.click(MODES_BTN)?;
    assert!(desktop.has(COPY_MENU)?);
    desktop.click(LOCAL_DESC)?;
    assert!(!desktop.has(COPY_MENU)?);
    assert!(desktop.has(SHARE_MENU)?);

    // 3. Non-modal click-through: single click on sidebar All docs closes Share AND navigates immediately.
    assert!(matches!(
        desktop.update(|shell, _, _| shell.state.split.active().active_route().clone())?,
        DesktopRoute::Doc(_)
    ));
    desktop.click("desktop.sidebar.all_docs")?;
    assert!(
        !desktop.has(SHARE_MENU)?,
        "outside click must dismiss Share popover"
    );
    assert_eq!(
        desktop.update(|shell, _, _| shell.state.split.active().active_route().clone())?,
        DesktopRoute::AllDocs,
        "first outside click must pass through to All docs without being swallowed"
    );
    Ok(())
}

#[test]
fn local_share_dropdown_flips_inside_short_viewports_and_remains_clickable() -> Result<()> {
    for (width, height) in [(390u32, 320u32), (620u32, 360u32)] {
        let desktop = Desktop::open_sized(
            ThemeMode::Light,
            "doc-arch",
            DocViewMode::Page,
            width,
            height,
        )?;
        let ws_id =
            desktop.update(|shell, _, _| shell.state.store.active_workspace().id.clone())?;
        desktop.update(|shell, window, cx| {
            let pane_id = shell.state.split.active().id;
            let editor = shell
                .editor_host()
                .pane_entity(pane_id)
                .expect("page editor");
            editor.update(cx, |view, cx| {
                view.select_document_range(
                    DocumentSelection {
                        anchor: DocPoint::new("p-1", 0),
                        focus: DocPoint::new("p-1", 4),
                    },
                    window,
                    cx,
                );
            });
        })?;
        desktop.frame();

        desktop.open_share_popover()?;
        desktop.click(MODES_BTN)?;
        let vp_w = width as f32;
        let vp_h = height as f32;

        let popover = desktop.bounds(SHARE_MENU)?;
        let copy_group = desktop.bounds(COPY_GROUP)?;
        let dropdown = desktop.bounds(COPY_MENU)?;
        assert!(
            popover.y >= 0.0 && popover.bottom() <= vp_h,
            "{width}x{height} popover out of viewport: {popover:?}"
        );
        assert!(
            dropdown.bottom() <= copy_group.y + 1.0,
            "{width}x{height} dropdown should flip above Copy link trigger: dropdown={dropdown:?} trigger={copy_group:?}"
        );
        for id in [COPY_MENU, COPY_PAGE, COPY_EDGELESS, COPY_SELECTION] {
            let rect = desktop.bounds(id)?;
            assert!(
                rect.x >= 0.0 && rect.y >= 0.0 && rect.right() <= vp_w && rect.bottom() <= vp_h,
                "{width}x{height} {id} clipped outside viewport: {rect:?}"
            );
        }
        assert_eq!(
            desktop.audit_share_violations()?,
            Vec::<String>::new(),
            "{width}x{height} audit violations"
        );

        // Click the bottom-most dropdown item at its exact center coordinates.
        desktop.click(COPY_SELECTION)?;
        assert_eq!(
            desktop.clipboard().as_deref(),
            Some(
                format!("https://app.affine.pro/workspace/{ws_id}/doc-arch?mode=page&blockIds=p-1")
                    .as_str()
            ),
            "{width}x{height} selection click failed"
        );
        assert_eq!(desktop.text(COPY_BTN)?, "Copied to clipboard");
    }
    Ok(())
}

#[test]
fn local_share_nested_page_selection_uses_highest_ancestors_in_both_directions() -> Result<()> {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
    {
        let entry = state.store.docs.get_mut("doc-arch").context("doc-arch")?;
        entry.try_session_mut().unwrap().add_block(
            "inside-l1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Nested detail under l-1".into(),
            },
            Some("l-1"),
            None,
            100,
        )?;
        {
            let snap = entry.try_session().unwrap().read_page_snapshot_arc()?;
            entry.set_snapshot(snap);
        }
    }
    state.open_doc_in_active_pane_with_mode("doc-arch", Some(DocViewMode::Page));
    let desktop = Desktop::open_state(state)?;
    let ws_id = desktop.update(|shell, _, _| shell.state.store.active_workspace().id.clone())?;
    let expected =
        format!("https://app.affine.pro/workspace/{ws_id}/doc-arch?mode=page&blockIds=l-1%2Cl-2");

    for (direction, selection) in [
        (
            "forward",
            DocumentSelection {
                anchor: DocPoint::new("l-1", 0),
                focus: DocPoint::new("l-2", 5),
            },
        ),
        (
            "reverse",
            DocumentSelection {
                anchor: DocPoint::new("l-2", 5),
                focus: DocPoint::new("l-1", 0),
            },
        ),
    ] {
        desktop.update(|shell, window, cx| {
            let pane_id = shell.state.split.active().id;
            let editor = shell
                .editor_host()
                .pane_entity(pane_id)
                .expect("page editor");
            editor.update(cx, |view, cx| {
                view.select_document_range(selection, window, cx);
            });
        })?;
        desktop.frame();
        desktop.set_clipboard("nested-sentinel");
        desktop.click(SHARE_BTN)?;
        desktop.click(MODES_BTN)?;
        desktop.click(COPY_SELECTION)?;
        assert_eq!(
            desktop.clipboard().as_deref(),
            Some(expected.as_str()),
            "{direction} nested selection must exclude descendant inside-l1"
        );
        desktop.key("escape")?;
    }
    Ok(())
}

#[test]
fn local_share_localizes_across_all_23_locales_without_audit_violations() -> Result<()> {
    let desktop = Desktop::open(ThemeMode::Light, "doc-arch", DocViewMode::Page)?;
    desktop.click(SHARE_BTN)?;
    desktop.click(MODES_BTN)?;

    for code in [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
        "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
    ] {
        desktop.update(|shell, _, cx| {
            shell.state.display_language = code.to_owned();
            cx.notify();
        })?;
        desktop.frame();
        let locale = Locale::parse(code);
        assert_eq!(
            desktop.text(LOCAL_DESC)?,
            Key::CollabLocalShareLocalCloudDescription.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text(ENABLE_CLOUD)?,
            Key::CollabLocalShareEnableCloud.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text(COPY_BTN)?,
            Key::CollabLocalShareCopyLink.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text(COPY_PAGE)?,
            Key::CollabLocalShareCopyPageLink.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text(COPY_EDGELESS)?,
            Key::CollabLocalShareCopyEdgelessLink.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text(COPY_SELECTION)?,
            Key::CollabLocalShareCopyBlockLink.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.audit_share_violations()?,
            Vec::<String>::new(),
            "audit violations in {code}"
        );
    }

    // Verify live click in en, zh-Hans, and fr flips copy button and emits localized toast.
    for (code, expected_btn, expected_toast) in [
        ("en", "Copied to clipboard", "Copied link to clipboard"),
        ("zh-Hans", "复制到剪贴板", "复制链接到剪贴板"),
        (
            "fr",
            "Copié dans le presse-papiers",
            "Lien copié dans le presse-papier",
        ),
    ] {
        desktop.update(|shell, _, cx| {
            shell.state.display_language = code.to_owned();
            cx.notify();
        })?;
        desktop.frame();
        desktop.click(COPY_BTN)?;
        assert_eq!(desktop.text(COPY_BTN)?, expected_btn, "{code}");
        assert_eq!(
            desktop.text("desktop.notify.card.0")?,
            expected_toast,
            "{code}"
        );
    }
    Ok(())
}

#[test]
fn local_share_export_tab_and_menu_localize_across_all_23_locales() -> Result<()> {
    let desktop = Desktop::open(ThemeMode::Light, "doc-arch", DocViewMode::Page)?;

    // 1. Share -> Export tab across all 23 locales.
    desktop.click(SHARE_BTN)?;
    desktop.click(TAB_EXPORT)?;
    for code in [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
        "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
    ] {
        desktop.update(|shell, _, cx| {
            shell.state.display_language = code.to_owned();
            cx.notify();
        })?;
        desktop.frame();
        let locale = Locale::parse(code);
        assert_eq!(
            desktop.text(TAB_SHARE)?,
            Key::DocExportShare.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text(TAB_EXPORT)?,
            Key::DocExportExport.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text("desktop.header.share.export_desc")?,
            Key::DocExportShareViaExportDesc.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text("desktop.header.share.print_desc")?,
            Key::DocExportShareViaPrintDesc.t(locale),
            "{code}"
        );
        for (id, expected) in [
            (
                "desktop.header.export.html",
                Key::DocExportExportToHtml.t(locale),
            ),
            (
                "desktop.header.export.markdown",
                Key::DocExportExportToMarkdown.t(locale),
            ),
            (
                "desktop.header.export.copy_markdown",
                Key::DocExportCopyAsMarkdown.t(locale),
            ),
            (
                "desktop.header.export.snapshot",
                Key::DocExportExportToSnapshot.t(locale),
            ),
            ("desktop.header.export.print", Key::DocExportPrint.t(locale)),
        ] {
            assert_eq!(desktop.text(id)?, expected, "{code} {id}");
        }
        assert_eq!(
            desktop.audit_share_violations()?,
            Vec::<String>::new(),
            "audit violations in {code}"
        );
    }

    // 2. More menu -> Export trigger -> Export submenu across representative locales.
    desktop.key("escape")?;
    desktop.click(MORE_BTN)?;
    desktop.click("desktop.header.menu.export")?;
    for code in ["en", "zh-Hans", "ja", "de", "fr", "da", "ur"] {
        let locale = Locale::parse(code);
        desktop.update(|shell, _, cx| {
            shell.state.display_language = code.to_owned();
            cx.notify();
        })?;
        desktop.frame();
        assert_eq!(
            desktop.text("desktop.header.menu.export")?,
            Key::DocExportExport.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text("desktop.header.export.html")?,
            Key::DocExportExportToHtml.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text("desktop.header.export.markdown")?,
            Key::DocExportExportToMarkdown.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text("desktop.header.export.copy_markdown")?,
            Key::DocExportCopyAsMarkdown.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text("desktop.header.export.snapshot")?,
            Key::DocExportExportToSnapshot.t(locale),
            "{code}"
        );
        assert_eq!(
            desktop.text("desktop.header.export.print")?,
            Key::DocExportPrint.t(locale),
            "{code}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "writes offscreen evidence to LOCAL_SHARE_EVIDENCE_DIR"]
fn capture_local_share_evidence() -> Result<()> {
    let dir = PathBuf::from(
        std::env::var_os("LOCAL_SHARE_EVIDENCE_DIR").context("set LOCAL_SHARE_EVIDENCE_DIR")?,
    );
    let prefix = std::env::var("LOCAL_SHARE_EVIDENCE_PREFIX").unwrap_or_else(|_| "after".into());
    let lang = std::env::var("LOCAL_SHARE_EVIDENCE_LANG").unwrap_or_else(|_| "en".into());
    std::fs::create_dir_all(&dir)?;
    for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-06");
        state.display_language = lang.clone();
        state.open_doc_in_active_pane_with_mode("doc-arch", Some(DocViewMode::Page));
        let desktop = Desktop::open_state(state)?;
        desktop.click(SHARE_BTN)?;
        desktop
            .image()?
            .save(dir.join(format!("{prefix}-local-share-{name}.png")))?;
        desktop.click(MODES_BTN)?;
        desktop
            .image()?
            .save(dir.join(format!("{prefix}-local-share-dropdown-{name}.png")))?;

        let mut short_state = DesktopAppState::seed_showcase(theme, "2026-12-06");
        short_state.display_language = lang.clone();
        short_state.open_doc_in_active_pane_with_mode("doc-arch", Some(DocViewMode::Page));
        let short = Desktop::open_state_sized(short_state, 390, 320)?;
        short.open_share_popover()?;
        short.click(MODES_BTN)?;
        short
            .image()?
            .save(dir.join(format!("{prefix}-local-share-dropdown-390x320-{name}.png")))?;
    }
    Ok(())
}

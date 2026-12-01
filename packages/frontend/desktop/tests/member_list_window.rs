//! The member list of Settings -> Members with 20, 500, and 1,000 loaded members: the rows that a
//! frame builds, rows that stay in place while the page scrolls, the last page and `Load more`,
//! a filter that shrinks the list under a deep scroll, and the frame cost report.

#[macro_use]
#[path = "support/settings_ports.rs"]
mod settings_ports;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    WorkspaceSession,
    auth::{
        AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    host::PlatformKind,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, InviteLinkInfo, InviteLinkTtl, InviteOutcome,
        InvitePreview, InviteToken, LoginExchange, LoginPreflight, MemberInviteStatus, MemberPage,
        MemberQuery, MemberUserId, OAuthStart, Quota, RefreshAttempt, RemoteError, RemoteFuture,
        RemoteWorkspace, ServerProbe, ServerProbePort, SessionGrant, SessionInfo, SessionPort,
        WorkspaceCapabilities, WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
    },
};
use affine_desktop::{
    DesktopAppState, DesktopShellView,
    cloud::{
        DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopCollabPorts, DesktopMigration,
    },
    doc_store::WorkspaceBucket,
    register_desktop_fonts,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, SnapshotRect, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

thread_local! {
    static COUNTED_BYTES: Cell<u64> = const { Cell::new(0) };
    static COUNTING: Cell<bool> = const { Cell::new(false) };
}

/// The system allocator with a per-thread byte total, so a test can count what one frame
/// allocates.
struct CountingAllocator;

fn record(bytes: usize) {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        let _ = COUNTED_BYTES.try_with(|total| total.set(total.get() + bytes as u64));
    }
}

// SAFETY: Every call goes to `System` with its arguments unchanged, and the total is a `Cell` in
// thread-local storage that needs no allocation.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const ROW: &str = "desktop.settings.members.row.";
const SCROLL: &str = "desktop.settings.scroll";
const LOAD_MORE: &str = "desktop.settings.members.load_more";
/// The shortest row: no email line and no action buttons, with the 8 px list gap.
const MIN_ROW_STRIDE: f32 = 70.0;

fn origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://app.affine.pro").unwrap()
}

fn scope() -> AccountScope {
    AccountScope {
        origin: origin(),
        user_id: "alice".into(),
    }
}

/// Members of four row shapes: with and without an email line, with and without action buttons.
fn member(i: usize) -> WorkspaceMember {
    let (role, status, email) = match i % 4 {
        0 => (WorkspaceRole::Owner, MemberInviteStatus::Accepted, true),
        1 => (
            WorkspaceRole::Collaborator,
            MemberInviteStatus::Accepted,
            true,
        ),
        2 => (WorkspaceRole::External, MemberInviteStatus::Accepted, false),
        _ => (
            WorkspaceRole::Collaborator,
            MemberInviteStatus::Pending,
            false,
        ),
    };
    WorkspaceMember {
        user_id: Some(format!("u-{i}")),
        email: email.then(|| format!("member{i:04}@example.com")),
        name: Some(format!("Member {i:04}")),
        avatar_url: None,
        role,
        status,
        created_at_ms: Some(1_700_000_000_000 + i as i64),
        has_password: Some(true),
    }
}

#[derive(Clone)]
struct Cloud {
    vault: Rc<RefCell<BTreeMap<AccountScope, AccountCredentials>>>,
    members: Rc<Vec<WorkspaceMember>>,
}

impl Cloud {
    fn new(members: Vec<WorkspaceMember>) -> Self {
        let s = scope();
        let credentials = AccountCredentials {
            scope: s.clone(),
            generation: 1,
            session_epoch: 1,
            session: SessionInfo {
                id: "sess-alice".into(),
                device_name: None,
                expires_at_ms: None,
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
            members: Rc::new(members),
        }
    }
}

fn unused<'a, T: 'a>() -> RemoteFuture<'a, T> {
    Box::pin(async { Err(RemoteError::ReadOnly) })
}

impl SessionPort for Cloud {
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

    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

impl CatalogPort for Cloud {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        Box::pin(async {
            Ok(vec![RemoteWorkspace {
                id: "ws-team".into(),
                name: "Team Space".into(),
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

unsupported_settings_ports!(Cloud);

impl ServerProbePort for Cloud {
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

impl CredentialVault for Cloud {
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

impl DesktopCloudHost for Cloud {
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
            scope.origin.as_str(),
            100,
        )
        .unwrap();
        let bucket = WorkspaceBucket::empty_for_workspace(workspace_id).unwrap();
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

impl WorkspaceMembersPort for Cloud {
    fn workspace_capabilities<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        let member_count = self.members.len() as u32;
        Box::pin(async move {
            Ok(WorkspaceCapabilities {
                users_read: true,
                users_manage: true,
                administrators_manage: true,
                transfer_owner: true,
                is_owner: true,
                is_admin: false,
                seat_limit: None,
                member_count,
                is_selfhosted: true,
            })
        })
    }

    /// Pages of the members whose name or email contains the query.
    fn list_members<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        let needle = query.query.clone().unwrap_or_default().to_lowercase();
        let matches: Vec<_> = self
            .members
            .iter()
            .filter(|m| {
                let name = m.name.as_deref().unwrap_or_default().to_lowercase();
                let email = m.email.as_deref().unwrap_or_default();
                name.contains(&needle) || email.contains(&needle)
            })
            .cloned()
            .collect();
        Box::pin(async move {
            let start = (query.skip as usize).min(matches.len());
            let end = (start + query.take as usize).min(matches.len());
            Ok(MemberPage {
                members: matches[start..end].to_vec(),
                total_count: matches.len() as u32,
                has_more: end < matches.len(),
            })
        })
    }

    fn invite_by_emails<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        unused()
    }

    fn get_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        Box::pin(async { Ok(None) })
    }

    fn create_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        unused()
    }

    fn revoke_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, ()> {
        unused()
    }

    fn preview_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        unused()
    }

    fn accept_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        unused()
    }

    fn approve_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        unused()
    }

    fn update_member_role<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
        _: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        unused()
    }

    fn transfer_ownership<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        unused()
    }

    fn revoke_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        unused()
    }

    fn leave_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        unused()
    }
}

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    /// Settings -> Members of a cloud workspace with `count` members, all pages loaded.
    fn members_page(count: usize, theme: ThemeMode) -> Self {
        Self::members_page_with((0..count).map(member).collect(), theme, 1280, 800)
    }

    fn members_page_with(
        members: Vec<WorkspaceMember>,
        theme: ThemeMode,
        width: u32,
        height: u32,
    ) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        DesktopShellView::new(
                            DesktopAppState::seed_showcase(theme, "2026-12-06"),
                            cx,
                        )
                    })
                },
            )
            .expect("window")
        });
        let window = platform.windows().remove(0);
        let shell = Self {
            platform,
            app,
            handle,
            window,
        };
        let count = members.len();
        let cloud = Cloud::new(members);
        shell.update(|view, cx| {
            let controller = DesktopCloud::new(
                PlatformKind::Desktop,
                origin(),
                Box::new(cloud.clone()),
                Box::new(cloud.clone()),
                Box::new(cloud.clone()),
            );
            view.attach_cloud(controller, cx);
            view.attach_collab_ports(
                DesktopCollabPorts {
                    members: Some(Box::new(cloud.clone())),
                    ..Default::default()
                },
                cx,
            );
        });
        shell.update(|view, cx| {
            view.select_cloud_workspace(scope(), "ws-team".into(), "Team Space".into(), cx);
        });
        shell.update(|view, cx| view.load_workspace_members(true, cx));
        while shell.update(|view, cx| {
            let loaded = view.collab_state().members.members().len();
            if loaded < count {
                view.load_workspace_members(false, cx);
            }
            loaded < count
        }) {}
        assert_eq!(
            shell.update(|view, _| view.collab_state().members.members().len()),
            count
        );
        shell.update(|view, _| view.state_mut().open_settings());
        shell.click("desktop.settings.members");
        shell
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Context<DesktopShellView>) -> R,
    ) -> R {
        let out = self.app.update(|cx| {
            self.handle
                .update(cx, |view, _, cx| {
                    let out = f(view, cx);
                    cx.notify();
                    out
                })
                .expect("update")
        });
        self.platform.run_until_parked();
        self.window.request_frame();
        self.window.request_frame();
        out
    }

    fn rects(&self, prefix: &str) -> Vec<(String, SnapshotRect, SnapshotRect)> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| {
                    let mut rects: Vec<_> = window
                        .frame_snapshot()
                        .elements
                        .iter()
                        .filter(|(id, _)| id.starts_with(prefix))
                        .map(|(id, e)| (id.clone(), e.bounds, e.content_mask))
                        .collect();
                    rects.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
                    rects
                })
                .expect("snapshot")
        })
    }

    fn bounds(&self, id: &str) -> Option<SnapshotRect> {
        self.rects(id)
            .into_iter()
            .find(|(found, ..)| found == id)
            .map(|(_, b, _)| b)
    }

    /// The mounted member rows: index, top, and height.
    fn rows(&self) -> Vec<(usize, f32, f32)> {
        self.rects(ROW)
            .into_iter()
            .map(|(id, b, _)| (id[ROW.len()..].parse().unwrap(), b.y, b.height))
            .collect()
    }

    fn click(&self, id: &str) {
        let b = self.bounds(id).unwrap_or_else(|| panic!("no element {id}"));
        self.window
            .simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
        self.platform.run_until_parked();
        self.window.request_frame();
        self.window.request_frame();
    }

    /// Scroll the settings page down by `dy` pixels.
    fn scroll(&self, dy: f32) {
        let b = self.bounds(SCROLL).expect("settings scroll area");
        let position = point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0));
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
        self.window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-dy))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        self.window.request_frame();
        self.window.request_frame();
    }

    /// Wall time and allocated bytes of one full frame of the shell.
    fn frame_cost(&self) -> (f64, u64) {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, _, cx| cx.notify())
                .expect("desktop view")
        });
        COUNTED_BYTES.with(|total| total.set(0));
        COUNTING.with(|counting| counting.set(true));
        let start = std::time::Instant::now();
        self.window.request_frame();
        let ms = start.elapsed().as_secs_f64() * 1_000.0;
        COUNTING.with(|counting| counting.set(false));
        (ms, COUNTED_BYTES.with(Cell::get))
    }
}

fn viewport(shell: &Shell) -> SnapshotRect {
    shell.bounds(SCROLL).expect("settings scroll area")
}

/// The most rows that a frame may build: the viewport and a quarter viewport above and below it.
fn row_budget(viewport_height: f32) -> usize {
    (1.5 * viewport_height / MIN_ROW_STRIDE).ceil() as usize + 2
}

#[test]
fn member_rows_build_only_the_viewport_window_and_stay_in_place_while_scrolling() {
    for (count, width, height) in [
        (20, 1280, 800),
        (500, 1280, 800),
        (1_000, 1280, 800),
        (500, 420, 700),
        (100, 320, 700),
    ] {
        let compact = width < 720;
        let shell = if compact {
            let members = (0..count)
                .map(|i| {
                    let mut m = member(i);
                    m.name = Some(format!("Member {i:04} {}", "Long display name ".repeat(16)));
                    m.email = (!i.is_multiple_of(3))
                        .then(|| format!("member{i:04}{}@example.com", "long".repeat(15)));
                    m.status = if i.is_multiple_of(2) {
                        MemberInviteStatus::NeedMoreSeatAndReview
                    } else {
                        MemberInviteStatus::UnderReview
                    };
                    m
                })
                .collect();
            Shell::members_page_with(members, ThemeMode::Light, width, height)
        } else {
            Shell::members_page(count, ThemeMode::Light)
        };
        let view = viewport(&shell);
        let budget = row_budget(view.height);
        // In the smallest window the invite controls use the first viewport.
        let first = *shell.rows().first().expect("first member");
        if first.1 >= view.y + view.height {
            shell.scroll((first.1 - view.y - view.height / 2.0).floor());
        }
        let mut previous = shell.rows();
        assert_eq!(previous.first().map(|r| r.0), Some(0), "{count}");
        let mut seen = vec![false; count];
        let step_px = (view.height * 0.6).floor();
        // Scroll down to the end in steps shorter than the viewport. A row that two frames mount
        // moves up by exactly the step until the scroll reaches the end, so the spacers match
        // the heights of the rows.
        for step in 0.. {
            let rows = shell.rows();
            assert!(rows.len() <= budget, "{count} step {step}: {}", rows.len());
            for pair in rows.windows(2) {
                assert_eq!(pair[1].0, pair[0].0 + 1, "{count}: contiguous rows");
                assert!(
                    (pair[1].1 - (pair[0].1 + pair[0].2 + 8.0)).abs() < 1.0,
                    "{count}: rows {pair:?}"
                );
            }
            for &(idx, _, row_height) in &rows {
                seen[idx] = true;
                if compact {
                    let header = if idx.is_multiple_of(3) { 28.0 } else { 44.0 };
                    let actions = if idx.is_multiple_of(4) { 0.0 } else { 34.0 };
                    assert_eq!(row_height, 34.0 + header + actions, "{width} px row {idx}");
                }
            }
            let visible: Vec<_> = rows
                .iter()
                .filter(|r| r.1 + r.2 > view.y && r.1 < view.y + view.height)
                .collect();
            assert!(!visible.is_empty(), "{count} step {step}");
            if compact && step > 1 {
                assert!(
                    visible[0].1 <= view.y + 8.5,
                    "gap before visible rows at step {step}: {visible:?}"
                );
            }
            if step > 0 {
                let moved: Vec<_> = rows
                    .iter()
                    .filter_map(|r| {
                        previous
                            .iter()
                            .find(|p| p.0 == r.0)
                            .map(|p| (r.0, p.1 - r.1))
                    })
                    .collect();
                assert!(!moved.is_empty(), "{count} step {step}: no shared rows");
                if moved.iter().all(|(_, dy)| dy.abs() < 1.0) {
                    break;
                }
                let at_end = rows.last().is_some_and(|r| r.0 == count - 1);
                assert!(
                    moved
                        .iter()
                        .all(|(_, d)| (d - step_px).abs() < 1.0 || (at_end && *d < step_px)),
                    "{count} step {step}: {moved:?}"
                );
                assert!(
                    moved.iter().all(|(_, d)| (d - moved[0].1).abs() < 1.0),
                    "{count} step {step}: {moved:?}"
                );
            }
            previous = rows;
            shell.scroll(step_px);
        }
        assert!(seen.iter().all(|s| *s), "{count}: every row mounts once");
        // The last row ends inside the viewport at the end of the scroll.
        let last = *previous.last().unwrap();
        assert_eq!(last.0, count - 1, "{count}");
        assert!(last.1 + last.2 <= view.y + view.height + 0.5, "{count}");
    }
}

#[test]
fn last_page_load_more_and_a_filter_under_a_deep_scroll_keep_rows_in_view() {
    // 40 of 60 members loaded: the end of the list shows `Load more`, and it loads the rest.
    let shell = Shell::members_page(60, ThemeMode::Dark);
    shell.update(|view, cx| view.load_workspace_members(true, cx));
    shell.update(|view, cx| view.load_workspace_members(false, cx));
    assert_eq!(
        shell.update(|view, _| view.collab_state().members.members().len()),
        40
    );
    shell.scroll(100_000.0);
    let view = viewport(&shell);
    let more = shell.bounds(LOAD_MORE).expect("Load more at the end");
    assert!(more.y >= view.y && more.y + more.height <= view.y + view.height + 0.5);
    assert_eq!(shell.rows().last().unwrap().0, 39);
    shell.click(LOAD_MORE);
    assert_eq!(
        shell.update(|view, _| view.collab_state().members.members().len()),
        60
    );
    shell.scroll(100_000.0);
    assert_eq!(shell.rows().last().unwrap().0, 59);
    assert!(shell.bounds(LOAD_MORE).is_none());

    // Filter a 1,000 member list from the end of the scroll.
    let shell = Shell::members_page(1_000, ThemeMode::Light);
    shell.scroll(100_000.0);
    shell.update(|view, cx| view.set_members_search_query("Member 000".into(), cx));
    let names: Vec<_> = shell.update(|view, _| {
        view.collab_state()
            .members
            .members()
            .iter()
            .map(|m| m.name.clone().unwrap())
            .collect()
    });
    assert_eq!(
        names,
        (0..10)
            .map(|i| format!("Member {i:04}"))
            .collect::<Vec<_>>()
    );
    let view = viewport(&shell);
    let rows = shell.rows();
    let last = rows.last().unwrap();
    assert_eq!(last.0, 9);
    assert!(last.1 >= view.y && last.1 + last.2 <= view.y + view.height + 0.5);

    shell.scroll(-100_000.0);
    let first = *shell.rows().first().unwrap();
    assert_eq!(first.0, 0);
    assert!(first.1 >= view.y && first.1 + first.2 <= view.y + view.height + 0.5);
}

#[test]
fn member_row_actions_and_virtualized_height_follow_shared_permissions_and_actor_self_guard() {
    let make_member = |user_id: &str,
                       role: WorkspaceRole,
                       status: MemberInviteStatus,
                       email: Option<&str>,
                       name: &str| WorkspaceMember {
        user_id: Some(user_id.to_owned()),
        email: email.map(str::to_owned),
        name: Some(name.to_owned()),
        avatar_url: None,
        role,
        status,
        created_at_ms: Some(1_700_000_000_000),
        has_password: Some(true),
    };

    let mut members = vec![
        make_member(
            "alice",
            WorkspaceRole::Admin,
            MemberInviteStatus::Accepted,
            Some("alice@example.com"),
            "Alice Self",
        ),
        make_member(
            "u-admin",
            WorkspaceRole::Admin,
            MemberInviteStatus::Accepted,
            Some("admin@example.com"),
            "Other Admin",
        ),
        make_member(
            "u-collab",
            WorkspaceRole::Collaborator,
            MemberInviteStatus::Accepted,
            Some("collab@example.com"),
            "Other Collab",
        ),
        make_member(
            "u-review",
            WorkspaceRole::Collaborator,
            MemberInviteStatus::UnderReview,
            Some("review@example.com"),
            "Under Review",
        ),
        make_member(
            "u-pending",
            WorkspaceRole::Collaborator,
            MemberInviteStatus::Pending,
            Some("pending@example.com"),
            "Pending Invite",
        ),
        make_member(
            "u-owner",
            WorkspaceRole::Owner,
            MemberInviteStatus::Accepted,
            Some("owner@example.com"),
            "Workspace Owner",
        ),
        make_member(
            "u-external",
            WorkspaceRole::External,
            MemberInviteStatus::Accepted,
            None,
            "External Guest",
        ),
    ];
    for idx in members.len()..40 {
        let mut row = member(idx);
        if idx.is_multiple_of(5) {
            row.user_id = Some("alice".into());
            row.role = WorkspaceRole::Collaborator;
            row.status = MemberInviteStatus::Accepted;
        }
        members.push(row);
    }

    let expected_height = |m: &WorkspaceMember| -> f32 {
        let header = if m.email.as_deref().is_some_and(|e| !e.is_empty()) {
            44.0
        } else {
            28.0
        };
        let is_self = m.user_id.as_deref() == Some("alice");
        let actions = if is_self || m.role == WorkspaceRole::Owner {
            0.0
        } else {
            34.0
        };
        34.0 + header + actions
    };

    let shell = Shell::members_page_with(members.clone(), ThemeMode::Light, 1280, 800);
    let view = viewport(&shell);

    // Ensure the first 7 rows are mounted, then check action buttons and 34 px self-row shrinkage.
    shell.scroll(160.0);
    let mounted = shell.rows();
    let row_height_of = |idx: usize| -> f32 {
        mounted
            .iter()
            .find(|r| r.0 == idx)
            .unwrap_or_else(|| panic!("row {idx} not mounted"))
            .2
    };
    let expected_buttons: &[(usize, bool, bool, bool, bool)] = &[
        // (idx, approve, role, transfer, remove)
        (0, false, false, false, false), // self admin: zero action buttons
        (1, false, true, true, true),    // other admin: Demote + Transfer + Remove
        (2, false, true, true, true),    // other collaborator: Make admin + Transfer + Remove
        (3, true, false, false, true),   // under review: Approve + Remove
        (4, false, false, false, true),  // pending: Remove only (never Approve)
        (5, false, false, false, false), // owner: zero action buttons
        (6, false, false, false, true),  // external: Remove only
    ];
    for &(idx, approve, role, transfer, remove) in expected_buttons {
        assert_eq!(
            shell
                .bounds(&format!("desktop.settings.members.approve.{idx}"))
                .is_some(),
            approve,
            "approve button mismatch on row {idx}"
        );
        assert_eq!(
            shell
                .bounds(&format!("desktop.settings.members.role.{idx}"))
                .is_some(),
            role,
            "role button mismatch on row {idx}"
        );
        assert_eq!(
            shell
                .bounds(&format!("desktop.settings.members.transfer.{idx}"))
                .is_some(),
            transfer,
            "transfer button mismatch on row {idx}"
        );
        assert_eq!(
            shell
                .bounds(&format!("desktop.settings.members.remove.{idx}"))
                .is_some(),
            remove,
            "remove button mismatch on row {idx}"
        );
        assert_eq!(
            row_height_of(idx),
            expected_height(&members[idx]),
            "row {idx} height mismatch"
        );
    }
    assert_eq!(
        row_height_of(1) - row_height_of(0),
        34.0,
        "self row must shrink by exact 34 px action height"
    );

    // Scroll through the full list and verify 0 px virtualized height/step error across self rows.
    let mut previous = mounted;
    let step_px = (view.height * 0.5).floor();
    for step in 0.. {
        let rows = shell.rows();
        for pair in rows.windows(2) {
            assert_eq!(pair[1].0, pair[0].0 + 1, "contiguous rows at step {step}");
            assert!(
                (pair[1].1 - (pair[0].1 + pair[0].2 + 8.0)).abs() < 1.0,
                "gap mismatch at step {step}: {pair:?}"
            );
        }
        for &(idx, _, height) in &rows {
            assert_eq!(
                height,
                expected_height(&members[idx]),
                "height mismatch at step {step} row {idx}"
            );
        }
        if step > 0 {
            let moved: Vec<_> = rows
                .iter()
                .filter_map(|r| {
                    previous
                        .iter()
                        .find(|p| p.0 == r.0)
                        .map(|p| (r.0, p.1 - r.1))
                })
                .collect();
            assert!(!moved.is_empty(), "no shared rows at step {step}");
            if moved.iter().all(|(_, dy)| dy.abs() < 1.0) {
                break;
            }
            let at_end = rows.last().is_some_and(|r| r.0 == members.len() - 1);
            assert!(
                moved
                    .iter()
                    .all(|(_, d)| (d - step_px).abs() < 1.0 || (at_end && *d < step_px)),
                "step drift at step {step}: {moved:?}"
            );
        }
        previous = rows;
        shell.scroll(step_px);
    }
    assert_eq!(previous.last().map(|r| r.0), Some(members.len() - 1));
}

/// `cargo test --release -p affine-desktop --features harness --test member_list_window --
/// --ignored --nocapture` prints p50 and p95 frame times, the median allocation of a frame, and
/// the rows that a frame builds, with the list scrolled to its middle.
#[test]
#[ignore = "wall-clock report"]
fn member_list_frame_cost_report() {
    for count in [20, 500, 1_000] {
        let shell = Shell::members_page(count, ThemeMode::Light);
        let view = viewport(&shell);
        // Half of the rows at about 95 px each.
        shell.scroll(count as f32 * 95.0 / 2.0 - view.height / 2.0);
        for _ in 0..5 {
            shell.frame_cost();
        }
        let mut times = Vec::new();
        let mut bytes = Vec::new();
        for _ in 0..40 {
            let (ms, b) = shell.frame_cost();
            times.push(ms);
            bytes.push(b);
        }
        times.sort_by(f64::total_cmp);
        bytes.sort_unstable();
        let rows = shell.rows();
        println!(
            "desktop 1280x800 members={count} p50={:.3}ms p95={:.3}ms alloc_median={:.3}MB rows_built={} first_row={:?}",
            times[times.len() / 2],
            times[times.len() * 95 / 100],
            bytes[bytes.len() / 2] as f64 / 1_000_000.0,
            rows.len(),
            rows.first().map(|r| r.0),
        );
    }
}

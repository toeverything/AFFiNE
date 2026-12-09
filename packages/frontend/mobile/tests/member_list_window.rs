//! The member list of the `Members` sheet with 20, 500, and 1,000 loaded members: the rows that a
//! frame builds, rows that stay in place while the sheet scrolls, the last page and `Load more`, a
//! selected member far from the viewport, the screen reader names of every member, and the frame
//! cost report.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::{Cell, RefCell},
    future::ready,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use affine_client::{
    Scope, WorkspaceSyncStatus,
    remote::{
        InviteLinkInfo, InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken,
        MemberInviteStatus, MemberPage, MemberQuery, MemberUserId, RemoteError, RemoteFuture,
        WorkspaceCapabilities, WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
    },
};
use affine_mobile::{
    MobileA11yAction, MobileAppState, MobileLocale, MobileSheet, MobileShellView, WorkspaceData,
    WorkspaceSummary, register_mobile_fonts, seed_showcase_state, state::MobileCloudHost,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{
    Application, ApplicationHandle, Bounds, HeadlessPlatform, SnapshotRect, WindowBounds,
    WindowHandle, WindowOptions, point, prelude::*, px, size,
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

const WS: &str = "ws-team";
const ROW: &str = "mobile.sheet.members.member.";
const VIEWPORT: &str = "mobile.sheet.scroll_viewport";
const LOAD_MORE: &str = "mobile.sheet.members.load_more";
/// The shortest row: 56 px.
const MIN_ROW_HEIGHT: f32 = 56.0;

fn scope() -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".into(),
    }
}

/// Members with and without an email line, and members with requests to approve.
fn member(i: usize) -> WorkspaceMember {
    let (role, status) = match i % 4 {
        0 => (WorkspaceRole::Admin, MemberInviteStatus::Accepted),
        3 => (WorkspaceRole::Collaborator, MemberInviteStatus::UnderReview),
        _ => (WorkspaceRole::Collaborator, MemberInviteStatus::Accepted),
    };
    WorkspaceMember {
        user_id: Some(format!("u{i}")),
        email: (!i.is_multiple_of(3)).then(|| format!("member{i:04}@example.com")),
        name: Some(format!("Member {i:04}")),
        avatar_url: None,
        role,
        status,
        created_at_ms: None,
        has_password: None,
    }
}

#[derive(Clone)]
struct Ports(Arc<Vec<WorkspaceMember>>);

fn unused<'a, T: 'a>() -> RemoteFuture<'a, T> {
    Box::pin(ready(Err(RemoteError::ReadOnly)))
}

impl WorkspaceMembersPort for Ports {
    fn workspace_capabilities<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        Box::pin(ready(Ok(WorkspaceCapabilities {
            users_read: true,
            users_manage: true,
            administrators_manage: true,
            transfer_owner: true,
            is_owner: true,
            is_admin: false,
            seat_limit: None,
            member_count: self.0.len() as u32,
            is_team: false,
            is_selfhosted: true,
        })))
    }

    fn list_members<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        let start = (query.skip as usize).min(self.0.len());
        let end = (start + query.take as usize).min(self.0.len());
        Box::pin(ready(Ok(MemberPage {
            members: self.0[start..end].to_vec(),
            total_count: self.0.len() as u32,
            has_more: end < self.0.len(),
        })))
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
        Box::pin(ready(Ok(None)))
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

struct Host(Ports);

impl MobileCloudHost for Host {
    fn members_port(&mut self) -> Option<&mut dyn WorkspaceMembersPort> {
        Some(&mut self.0)
    }
}

/// The showcase with Alice signed in and her cloud workspace `ws-team` open.
fn cloud_state(theme: ThemeMode) -> MobileAppState {
    let mut state = seed_showcase_state(MobileLocale::En, theme, "2026-12-06");
    let scope = scope();
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    state.close_sheet(0.0);
    let mut ws = WorkspaceData::empty(
        Scope::new("alice", scope.origin.as_str(), WS),
        WorkspaceSummary {
            id: WS.into(),
            name: "Team Space".into(),
            doc_count: 0,
            is_cloud: true,
        },
        MobileLocale::En,
    );
    ws.sync_status = WorkspaceSyncStatus::Synced;
    state.workspace_store.push(ws);
    let idx = state.workspace_store.len() - 1;
    state.select_workspace(idx, 0.0);
    state.settle_animations(1_000.0);
    state
}

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: Rc<ApplicationHandle>,
    view: WindowHandle<MobileShellView>,
}

impl Shell {
    /// The `Members` sheet with `loaded` of `count` members loaded.
    fn members_sheet(count: usize, loaded: usize, theme: ThemeMode) -> Self {
        Self::members_sheet_with((0..count).map(member).collect(), loaded, theme, 390)
    }

    fn members_sheet_with(
        members: Vec<WorkspaceMember>,
        loaded: usize,
        theme: ThemeMode,
        width: u32,
    ) -> Self {
        let platform = HeadlessPlatform::new(width, 844, 1.0);
        let out: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
        let slot = out.clone();
        let host = RefCell::new(Some(Host(Ports(Arc::new(members)))));
        let state = RefCell::new(Some(cloud_state(theme)));
        let app = Rc::new(
            Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let win = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(width as f32), px(844.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| {
                            cx.new(|cx| {
                                let mut view =
                                    MobileShellView::new(state.borrow_mut().take().unwrap(), cx);
                                view.set_cloud_host(Box::new(host.borrow_mut().take().unwrap()));
                                view
                            })
                        },
                    )
                    .unwrap();
                *slot.borrow_mut() = Some(win);
            }),
        );
        let view = out.borrow_mut().take().unwrap();
        let shell = Self {
            platform,
            app,
            view,
        };
        shell.settle();
        shell.update(|v, _| {
            v.state
                .open_sheet_from(MobileSheet::WorkspaceSelector, None, 0.0)
        });
        shell.settle();
        shell.tap("mobile.sheet.ws.members_btn");
        assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::Members);
        while shell.loaded() < loaded {
            shell.activate(LOAD_MORE);
        }
        assert_eq!(shell.loaded(), loaded);
        shell
    }

    fn settle(&self) {
        let win = &self.platform.windows()[0];
        win.request_frame();
        self.platform.advance_clock(Duration::from_millis(400));
        self.platform.run_until_parked();
        win.request_frame();
        self.platform.run_until_parked();
        win.request_frame();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| {
                self.view.update(cx, |v, _, cx| {
                    let out = f(v, cx);
                    cx.notify();
                    out
                })
            })
            .unwrap();
        self.platform.run_until_parked();
        out
    }

    fn read<R>(&self, f: impl FnOnce(&MobileShellView) -> R) -> R {
        self.app
            .update(|cx| self.view.update(cx, |v, _, _| f(v)))
            .unwrap()
    }

    fn loaded(&self) -> usize {
        self.read(|v| v.state.collab.members.as_ref().unwrap().members.len())
    }

    fn activate(&self, id: &str) {
        let handled =
            self.update(|v, cx| v.perform_a11y_action(id, MobileA11yAction::Activate, cx));
        assert!(handled, "{id}");
        self.settle();
    }

    fn rects(&self) -> Vec<(String, SnapshotRect)> {
        self.app
            .update(|cx| {
                self.view.update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .iter()
                        .map(|(id, e)| (id.clone(), e.bounds))
                        .collect()
                })
            })
            .unwrap()
    }

    fn bounds(&self, id: &str) -> Option<SnapshotRect> {
        self.rects()
            .into_iter()
            .find(|(found, _)| found == id)
            .map(|(_, b)| b)
    }

    fn tap(&self, id: &str) {
        let b = self.bounds(id).unwrap_or_else(|| panic!("no element {id}"));
        self.platform.windows()[0]
            .simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
        self.settle();
    }

    /// The mounted member rows (without their action buttons): index, top, and height.
    fn rows(&self) -> Vec<(usize, f32, f32)> {
        let mut rows: Vec<_> = self
            .rects()
            .into_iter()
            .filter_map(|(id, b)| {
                let idx = id.strip_prefix(ROW)?.parse().ok()?;
                Some((idx, b.y, b.height))
            })
            .collect();
        rows.sort_by_key(|r| r.0);
        rows
    }

    fn scroll_to(&self, y: f32) {
        self.update(|v, _| v.state.sheet_scroll_y = y);
        self.settle();
    }

    fn scroll_y(&self) -> f32 {
        self.read(|v| v.state.sheet_scroll_y)
    }

    /// Wall time and allocated bytes of one full frame of the shell.
    fn frame_cost(&self) -> (f64, u64) {
        self.app
            .update(|cx| self.view.update(cx, |_, _, cx| cx.notify()))
            .unwrap();
        let win = self.platform.windows()[0].clone();
        COUNTED_BYTES.with(|total| total.set(0));
        COUNTING.with(|counting| counting.set(true));
        let start = std::time::Instant::now();
        win.request_frame();
        let ms = start.elapsed().as_secs_f64() * 1_000.0;
        COUNTING.with(|counting| counting.set(false));
        (ms, COUNTED_BYTES.with(Cell::get))
    }
}

/// The most rows that a frame may build: the viewport and a quarter viewport above and below it,
/// and a selected row.
fn row_budget(viewport_height: f32) -> usize {
    (1.5 * viewport_height / MIN_ROW_HEIGHT).ceil() as usize + 3
}

/// Scroll from the top to the end in steps shorter than the viewport. A row that two frames
/// mount moves up by exactly the change of the scroll offset, so the spacers match the heights
/// of the rows. Returns the indices that mounted.
fn scroll_through(shell: &Shell, label: &str) -> Vec<bool> {
    let count = shell.loaded();
    let view = shell.bounds(VIEWPORT).expect("sheet viewport");
    let budget = row_budget(view.height);
    // Use whole pixels to compare the rounded snapshot bounds with the scroll offset.
    let step = (view.height * 0.6).floor();
    let mut seen = vec![false; count];
    shell.scroll_to(0.0);
    let mut previous = shell.rows();
    let mut offset = 0.0;
    loop {
        let rows = shell.rows();
        assert!(rows.len() <= budget, "{label}: {} rows", rows.len());
        for &(idx, top, height) in &rows {
            seen[idx] = true;
            if let Some(&(_, before, _)) = previous.iter().find(|p| p.0 == idx) {
                let moved = before - top;
                let expected = shell.scroll_y() - offset;
                assert!(
                    (moved - expected).abs() < 1.0,
                    "{label}: row {idx} moved {moved}, scroll moved {expected}"
                );
            }
            assert!(height >= MIN_ROW_HEIGHT - 0.5, "{label}: row {idx}");
        }
        assert!(
            rows.iter()
                .any(|r| r.1 + r.2 > view.y && r.1 < view.y + view.height),
            "{label}: a row in view at {}",
            shell.scroll_y()
        );
        let next = shell.scroll_y() + step;
        offset = shell.scroll_y();
        previous = rows;
        shell.scroll_to(next);
        if (shell.scroll_y() - offset).abs() < 0.5 {
            break;
        }
    }
    seen
}

#[test]
fn member_rows_build_only_the_viewport_window_and_stay_in_place_while_scrolling() {
    for count in [20, 500, 1_000] {
        let shell = Shell::members_sheet(count, count, ThemeMode::Light);
        let seen = scroll_through(&shell, &format!("{count}"));
        assert!(seen.iter().all(|s| *s), "{count}: every row mounts");
        let view = shell.bounds(VIEWPORT).unwrap();
        let last = *shell.rows().last().unwrap();
        assert_eq!(last.0, count - 1);
        assert!(last.1 + last.2 <= view.y + view.height + 0.5, "{count}");

        // A member selected at the top keeps its row and actions while the sheet scrolls past
        // it, and the rows below it keep their places.
        shell.scroll_to(0.0);
        shell.tap(&format!("{ROW}3"));
        assert_eq!(
            shell.read(|v| v.state.collab.members.as_ref().unwrap().selected),
            Some(3)
        );
        let seen = scroll_through(&shell, &format!("{count} with a selection"));
        assert!(seen.iter().all(|s| *s), "{count}: every row mounts");
        assert!(
            shell.bounds(&format!("{ROW}3.approve")).is_some(),
            "{count}"
        );
    }
}

#[test]
fn wrapped_remove_confirmation_preserves_the_visible_window_and_scroll_range() {
    for (width, words, scroll) in [(320, 48, 2_450.0), (390, 200, 5_100.0)] {
        let mut members: Vec<_> = (0..100).map(member).collect();
        members[3].name = Some(format!("Member 0003 {}", "WWWW ".repeat(words)));
        let shell = Shell::members_sheet_with(members, 100, ThemeMode::Light, width);
        let view = shell.bounds(VIEWPORT).unwrap();
        let first_y = shell.bounds(&format!("{ROW}0")).unwrap().y;
        shell.scroll_to(1.0e7);
        let original_end = shell.scroll_y();
        shell.scroll_to(0.0);
        shell.activate(&format!("{ROW}3"));
        shell.activate(&format!("{ROW}3.remove"));
        let row = shell.bounds(&format!("{ROW}3")).unwrap();
        let confirm = shell.bounds(&format!("{ROW}3.remove")).unwrap();
        let expanded_by = confirm.y + confirm.height + 10.0 - row.y - row.height;
        assert!(expanded_by > 106.0, "{width}: confirm height {expanded_by}");

        shell.scroll_to(scroll);
        let mut expected_y = first_y - scroll;
        let expected = (0_usize..100)
            .filter_map(|idx| {
                let height = if idx.is_multiple_of(3) { 56.0 } else { 60.0 };
                let top = expected_y;
                expected_y += height + 1.0 + if idx == 3 { expanded_by } else { 0.0 };
                (top + height > view.y && top < view.y + view.height).then_some((idx, top))
            })
            .collect::<Vec<_>>();
        let visible: Vec<_> = shell
            .rows()
            .into_iter()
            .filter(|(_, y, h)| y + h > view.y && *y < view.y + view.height)
            .map(|(idx, y, _)| (idx, y))
            .collect();
        assert_eq!(
            visible, expected,
            "{width}: visible rows after confirmation"
        );
        assert!(visible[0].1 <= view.y + 1.0, "{width}: gap at viewport top");

        shell.scroll_to(1.0e7);
        assert!((shell.scroll_y() - original_end - expanded_by).abs() < 1.0);
        assert_eq!(shell.rows().last().unwrap().0, 99);
    }
}

#[test]
fn last_page_load_more_and_screen_reader_names_reach_every_member() {
    let shell = Shell::members_sheet(1_000, 980, ThemeMode::Dark);
    shell.scroll_to(1.0e7);
    let view = shell.bounds(VIEWPORT).unwrap();
    let more = shell.bounds(LOAD_MORE).expect("Load more at the end");
    assert!(more.y >= view.y - 0.5 && more.y + more.height <= view.y + view.height + 0.5);
    assert_eq!(shell.rows().last().unwrap().0, 979);
    shell.tap(LOAD_MORE);
    assert_eq!(shell.loaded(), 1_000);
    shell.scroll_to(1.0e7);
    assert_eq!(shell.rows().last().unwrap().0, 999);
    assert!(shell.bounds(LOAD_MORE).is_none());

    // The accessibility tree names every member with its role, mounted or not.
    let names = shell.read(|v| {
        let nodes = &v.published_a11y_tree().nodes;
        (0..1_000)
            .map(|i| nodes.get(&format!("{ROW}{i}")).map(|n| n.name.clone()))
            .collect::<Vec<_>>()
    });
    for (i, name) in names.iter().enumerate() {
        let role = if i.is_multiple_of(4) {
            "Admin"
        } else {
            "Collaborator"
        };
        assert_eq!(
            name.as_deref(),
            Some(format!("Member {i:04} · {role}").as_str()),
            "{i}"
        );
    }
    // A screen reader selects a member that no frame mounts, and its actions appear.
    shell.scroll_to(0.0);
    shell.activate(&format!("{ROW}999"));
    assert_eq!(
        shell.read(|v| v.state.collab.members.as_ref().unwrap().selected),
        Some(999)
    );
    assert!(shell.read(|v| {
        v.published_a11y_tree()
            .nodes
            .contains_key(&format!("{ROW}999.approve"))
    }));
    shell.scroll_to(1.0e7);
    assert!(shell.bounds(&format!("{ROW}999.approve")).is_some());
}

/// `cargo test --release -p affine-mobile --features harness --test member_list_window --
/// --ignored --nocapture` prints p50 and p95 frame times, the median allocation of a frame, and
/// the rows that a frame builds, with the list scrolled to its middle.
#[test]
#[ignore = "wall-clock report"]
fn member_list_frame_cost_report() {
    for count in [20, 500, 1_000] {
        let shell = Shell::members_sheet(count, count, ThemeMode::Light);
        let max = shell.read(|v| v.state.sheet_extent.max_scroll());
        shell.scroll_to(max / 2.0);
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
            "mobile 390x844 members={count} p50={:.3}ms p95={:.3}ms alloc_median={:.3}MB rows_built={} first_row={:?}",
            times[times.len() / 2],
            times[times.len() * 95 / 100],
            bytes[bytes.len() / 2] as f64 / 1_000_000.0,
            rows.len(),
            rows.first().map(|r| r.0),
        );
    }
}

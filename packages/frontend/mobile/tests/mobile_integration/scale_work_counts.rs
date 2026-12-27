//! Deterministic work counts at a fixed `390×844` viewport with 10 / 100 / 1,000 extra
//! documents: Explorer frames build only the rows inside the viewport plus overscan, warm
//! Explorer, Search, workspace selector, and Page frames rebuild no derived list, and a steady bridge sync
//! reads no cached CRDT bytes.

use std::{cell::RefCell, rc::Rc};

use affine_client::{DirectKind, EditorDocMode, HostKind, NavTarget, Origin, WorkspaceSession};
use affine_mobile::{
    Locale, MobileAppState, MobileDocRecord, MobileSheet, MobileShellView, MobileTab,
    MobileWorkspaceBridge, WorkStats, build_accessibility_tree, register_mobile_fonts,
    seed_showcase_state,
};
use affine_store::workspace_db::FolderRow;
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
    prelude::*, px, size,
};
use ui_tokens::ThemeMode;

const SIZES: [usize; 3] = [10, 100, 1_000];
/// Rows one list can show in the `724`-pt Explorer viewport (`ceil(724 / 46) + 1`) plus two
/// overscan rows on each side.
const MAX_ROWS_PER_LIST: u64 = 17 + 4;
/// Rows Home can show in the `739`-pt viewport plus one overscan row on each side.
const MAX_HOME_ROWS: u64 = 20;

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    window: WindowHandle<MobileShellView>,
    headless: ui::HeadlessWindow,
}

impl Shell {
    fn launch(state: MobileAppState) -> Self {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let slot: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let state = RefCell::new(Some(state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let state = state.borrow_mut().take().unwrap();
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(390.0), px(844.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .unwrap();
            *out.borrow_mut() = Some(window);
        });
        let window = slot.borrow_mut().take().unwrap();
        let headless = platform.windows().into_iter().next().unwrap();
        Self {
            platform,
            app,
            window,
            headless,
        }
    }

    /// Change the state, then draw one frame.
    fn frame<R>(&self, f: impl FnOnce(&mut MobileAppState) -> R) -> R {
        let out = self
            .app
            .update(|cx| {
                self.window.update(cx, |view, _, cx| {
                    let out = f(view.state_mut());
                    cx.notify();
                    out
                })
            })
            .unwrap();
        self.platform.run_until_parked();
        self.headless.request_frame();
        out
    }

    fn stats(&self) -> WorkStats {
        self.frame(|s| s.work_stats())
    }
}

fn scale_state(n: usize) -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    ws.folder_rows.push(FolderRow {
        id: "f-scale".into(),
        parent_id: None,
        data: "Scale".into(),
        folder_type: "folder".into(),
        index: "Zz".into(),
    });
    for i in 0..n {
        ws.folder_rows.push(FolderRow {
            id: format!("l-scale-{i:05}"),
            parent_id: Some("f-scale".into()),
            data: format!("doc-scale-{i:05}"),
            folder_type: "doc".into(),
            index: format!("a{i:05}"),
        });
    }
    ws.folder_revision += 1;
    ws.docs_mut().extend((0..n).map(|i| MobileDocRecord {
        id: format!("doc-scale-{i:05}"),
        title: format!("Spec Document #{i:05} with a long multi-clause heading for overflow testing"),
        body_preview: format!(
            "Long multi-line English preview for document #{i:05}: deterministic virtualization keeps fixed row height, prevents spacer drift across deep scrolling, and clamps overflowing prose cleanly inside mobile Home cards without changing viewport layout."
        ),
        tags: Vec::new(),
        updated_date_ms: Some(1_764_000_000 + i as i64),
        updated_at_ms: 1_764_000_000 + i as i64,
        is_favorite: i % 50 == 0,
        trashed: false,
        journal_date: None,
        primary_mode: affine_mobile::state::DocMode::Page,
        clock: 1,
        outgoing_edges: Vec::new(),
        blocks: Vec::new(),
    }));
    state
}

#[test]
fn home_explorer_search_workspace_selector_and_page_frames_mount_visible_rows_without_warm_rebuilds()
 {
    enum RouteKind {
        Home,
        Explorer(u64),
        Other,
    }
    for n in SIZES {
        let shell = Shell::launch(scale_state(n));
        // (route, setup, kind, scrolls)
        let routes: [(&str, Box<dyn Fn(&mut MobileAppState)>, RouteKind, bool); 6] = [
            (
                "home",
                Box::new(|s| s.switch_tab(MobileTab::Home, 0.0)),
                RouteKind::Home,
                true,
            ),
            (
                "explorer",
                Box::new(|s| s.switch_tab(MobileTab::Explorer, 0.0)),
                RouteKind::Explorer(1),
                true,
            ),
            (
                "folder",
                Box::new(|s| {
                    s.navigate_target(
                        NavTarget::Folder("f-scale".into()),
                        Origin::Direct(DirectKind::AllDocs),
                    );
                }),
                RouteKind::Explorer(1),
                true,
            ),
            (
                "search",
                Box::new(|s| {
                    s.switch_tab(MobileTab::Search, 0.0);
                    s.search_query = "Spec".into();
                }),
                RouteKind::Other,
                false,
            ),
            (
                "workspace_selector",
                Box::new(|s| {
                    s.switch_tab(MobileTab::Home, 0.0);
                    s.open_sheet_from(MobileSheet::WorkspaceSelector, None, 0.0);
                    s.settle_animations(1_000.0);
                }),
                RouteKind::Other,
                false,
            ),
            (
                "page",
                Box::new(|s| {
                    s.close_sheet(1_000.0);
                    s.settle_animations(2_000.0);
                    s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                }),
                RouteKind::Other,
                false,
            ),
        ];
        for (route, setup, kind, scrolls) in routes {
            shell.frame(|s| setup(s));
            let first = shell.stats();
            for _ in 0..12 {
                shell.frame(|s| {
                    if scrolls {
                        match kind {
                            RouteKind::Home => s.scroll_home_by(144.0, f32::MAX),
                            RouteKind::Explorer(_) => s.scroll_explorer_by(138.0, f32::MAX),
                            RouteKind::Other => {}
                        }
                    }
                });
                match kind {
                    RouteKind::Home => {
                        let mounted = shell.stats().home_mounted_rows;
                        assert!(
                            mounted <= MAX_HOME_ROWS,
                            "{n} docs, {route}: {mounted} home rows built"
                        );
                    }
                    RouteKind::Explorer(lists) => {
                        let mounted = shell.stats().explorer_mounted_rows;
                        assert!(
                            mounted <= lists * MAX_ROWS_PER_LIST,
                            "{n} docs, {route}: {mounted} rows built"
                        );
                    }
                    RouteKind::Other => {}
                }
            }
            let warm = shell.stats();
            let rebuilds = |f: fn(&WorkStats) -> u64| f(&warm) - f(&first);
            for (what, count) in [
                ("index", rebuilds(|s| s.index_builds)),
                ("explorer", rebuilds(|s| s.explorer_builds)),
                ("home", rebuilds(|s| s.home_builds)),
                ("search", rebuilds(|s| s.search_builds)),
                ("breadcrumb", rebuilds(|s| s.breadcrumb_builds)),
            ] {
                assert_eq!(count, 0, "{n} docs, {route}: warm {what} rebuilds");
            }
        }
    }
}

#[test]
fn home_deep_scroll_clamps_and_resets_when_workspace_shrinks_or_switches() {
    // Removing a long folder's documents clamps its previous scroll to the new content height.
    let shell = Shell::launch(scale_state(1_000));
    shell.frame(|s| {
        s.home_scroll_y = 20_000.0;
    });
    let (scroll_deep, mounted_deep) =
        shell.frame(|s| (s.home_scroll_y, s.work_stats().home_mounted_rows));
    assert_eq!(scroll_deep, 20_000.0);
    assert!(mounted_deep <= MAX_HOME_ROWS);

    shell.frame(|s| {
        s.active_workspace_mut()
            .docs_mut()
            .retain(|d| !d.id.starts_with("doc-scale-"));
    });
    let clamped = shell.frame(|s| s.home_scroll_y);
    assert!((0.0..scroll_deep).contains(&clamped));
    shell.frame(|s| s.home_scroll_y = 200_000.0);
    assert_eq!(shell.frame(|s| s.home_scroll_y), clamped);
    shell.frame(|s| s.home_scroll_y = 0.0);
    let (scroll_after_shrink, has_first_doc, first_doc_y, has_a11y_doc) = shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, window, _| {
                let snap = window.frame_snapshot();
                let doc = snap.elements.get("mobile.home.doc.doc-arch");
                let a11y_ok = view
                    .published_a11y_tree()
                    .nodes
                    .contains_key("mobile.home.doc.doc-arch");
                (
                    view.state.home_scroll_y,
                    doc.is_some(),
                    doc.map_or(-1.0, |el| el.bounds.y),
                    a11y_ok,
                )
            })
        })
        .unwrap();
    assert_eq!(scroll_after_shrink, 0.0);
    assert!(has_first_doc, "first-screen doc-arch must remain mounted");
    assert!(
        (56.0..=844.0 - 49.0).contains(&first_doc_y),
        "doc-arch y={first_doc_y} must remain inside viewport"
    );
    assert!(has_a11y_doc, "doc-arch must remain in a11y tree");

    // 2. Deep-scroll 1,000-doc Home to 20,000pt, then switch to small workspace -> scroll resets
    //    to 0.0 and personal workspace's first-screen item is visible.
    let shell2 = Shell::launch(scale_state(1_000));
    shell2.frame(|s| {
        s.home_scroll_y = 20_000.0;
    });
    shell2.frame(|s| {
        s.select_workspace(1, 50.0);
        assert_eq!(s.home_scroll_y, 0.0);
    });
    let (scroll_after_switch, has_personal_doc, personal_y) = shell2
        .app
        .update(|cx| {
            shell2.window.update(cx, |view, window, _| {
                let snap = window.frame_snapshot();
                let doc = snap.elements.get("mobile.home.doc.doc-personal-1");
                (
                    view.state.home_scroll_y,
                    doc.is_some(),
                    doc.map_or(-1.0, |el| el.bounds.y),
                )
            })
        })
        .unwrap();
    assert_eq!(scroll_after_switch, 0.0);
    assert!(
        has_personal_doc,
        "doc-personal-1 must be visible after switch"
    );
    assert!((56.0..=844.0 - 49.0).contains(&personal_y));
}

#[test]
fn steady_bridge_sync_reads_no_cached_crdt_bytes_and_reports_no_change() {
    for n in SIZES {
        let session = WorkspaceSession::new(
            "ws-scale",
            "u-scale",
            4242,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_000,
        )
        .unwrap();
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        bridge.sync_into_state(&mut state, 1_000);
        let mut last = String::new();
        for i in 0..n {
            let (summary, _) = bridge
                .session_mut()
                .create_document(&format!("Scale {i:05}"), EditorDocMode::Page, None, 1_100)
                .unwrap();
            last = summary.id.as_str().to_string();
        }
        bridge.sync_into_state(&mut state, 2_000);
        bridge.open_document(&mut state, &last, 2_100).unwrap();
        bridge.sync_into_state(&mut state, 2_200);
        assert!(
            state
                .active_workspace()
                .doc_crdt_updates()
                .contains_key(&last)
        );
        let read_before = bridge.merged_crdt_bytes();
        for t in 0..5 {
            assert_eq!(bridge.sync_from_state(&state, 3_000 + t).unwrap(), 0);
            assert!(!bridge.sync_into_state(&mut state, 3_000 + t), "{n} docs");
        }
        assert_eq!(bridge.merged_crdt_bytes(), read_before, "{n} docs");
    }
}

fn launch_with_viewport(w: u32, h: u32, state: MobileAppState) -> Shell {
    let platform = HeadlessPlatform::new(w, h, 1.0);
    let slot: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let state = RefCell::new(Some(state));
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).unwrap();
        let state = state.borrow_mut().take().unwrap();
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(w as f32), px(h as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
            )
            .unwrap();
        *out.borrow_mut() = Some(window);
    });
    let window = slot.borrow_mut().take().unwrap();
    let headless = platform.windows().into_iter().next().unwrap();
    Shell {
        platform,
        app,
        window,
        headless,
    }
}

#[test]
fn home_recent_cards_and_placeholders_keep_fixed_geometry_at_each_viewport() {
    let card_id = "mobile.home.doc.doc-scale-00999";
    let last_id = "mobile.home.placement.l-scale-00999";
    let row_height = 48.0;
    for (w, h) in [(390, 844), (320, 568), (844, 390)] {
        let mut state = scale_state(1_000);
        state
            .active_workspace_mut()
            .docs_mut()
            .retain(|doc| doc.id.starts_with("doc-scale-"));
        for doc in state.active_workspace_mut().docs_mut() {
            doc.is_favorite = false;
        }
        state.home_scroll_y = 200_000.0;
        let _tree = build_accessibility_tree(&mut state, w as f32, h as f32);
        assert_eq!(state.home_scroll_y, 200_000.0);
        let shell = launch_with_viewport(w, h, state);
        shell.frame(|s| s.home_scroll_y = if h == 390 { 110.0 } else { 0.0 });
        shell
            .app
            .update(|cx| {
                shell.window.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let card = &snap.elements[card_id].bounds;
                    assert!(
                        (card.width - 172.0).abs() < 0.1,
                        "width at {w}x{h}: {card:?}"
                    );
                    assert!(
                        (card.height - 210.0).abs() < 0.1,
                        "height at {w}x{h}: {card:?}"
                    );
                })
            })
            .unwrap();
        // Bring the last placement above the bottom bar. More sections follow it.
        shell.frame(|s| s.home_scroll_y = 1_000.0 * row_height + 500.0);
        shell
            .app
            .update(|cx| {
                shell.window.update(cx, |view, window, _| {
                    let snapshot = window.frame_snapshot();
                    let row = &snapshot
                        .elements
                        .get(last_id)
                        .unwrap_or_else(|| {
                            panic!(
                                "placement {last_id} missing at {w}x{h} after scrolling to {}",
                                view.state.home_scroll_y
                            )
                        })
                        .bounds;
                    assert!((row.height - row_height).abs() < 0.1);
                    let semantic = &view.published_a11y_tree().nodes[last_id].bounds;
                    assert!((semantic.y - row.y).abs() <= 1.0);
                    assert!((semantic.height - row.height).abs() <= 1.0);
                })
            })
            .unwrap();
    }
}

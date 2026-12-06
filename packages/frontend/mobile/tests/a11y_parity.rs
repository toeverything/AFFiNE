//! Accessibility parity and geometry alignment integration tests.
//!
//! Verifies:
//! 1. Four-edge safe-area insets (landscape left/right notches) x LTR/RTL synchronize published
//!    `AccessibilityTree` bounds with rendered `FrameSnapshot` bounds within `<= 1.0px`.
//! 2. Modal sheets prune background landmarks from the published tree and block background
//!    `perform_a11y_action` invocations.
//! 3. Every interactive node published across all routes and sheets activates cleanly via
//!    `perform_a11y_action`, and `mobile.explorer.back_btn`, `breadcrumb.slot.*`, and
//!    `mobile.sheet.backlink.0` produce identical `route`, `history`, and sheet state to clicks.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use affine_client::{
    AccessibilityRole, AccessibilityTree, DirectKind, NavTarget, Origin, PlatformAccessibility,
};
use affine_mobile::{
    MobileA11yAction, MobileAppState, MobileBackCoordinator, MobileLocale, MobileRoute,
    MobileSheet, MobileShellView, MobileTab, perform_a11y_action, register_mobile_fonts,
    seed_showcase_state, validate_accessibility_tree,
};
use ui::{
    Application, Bounds, Edges, HeadlessPlatform, WindowBounds, WindowHandle, WindowInsets,
    WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

struct ParityApp {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    window_handle: WindowHandle<MobileShellView>,
    headless_win: ui::HeadlessWindow,
}

impl ParityApp {
    fn launch_with_state(width: u32, height: u32, state: MobileAppState) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();

        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("register mobile fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .expect("open headless mobile window");
            *handle_out.borrow_mut() = Some(win);
        });

        let window_handle = handle_cell
            .borrow_mut()
            .take()
            .expect("window handle initialized");
        let headless_win = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window registered");

        Self {
            platform,
            app,
            window_handle,
            headless_win,
        }
    }

    fn set_insets(&self, left: f32, top: f32, right: f32, bottom: f32) {
        self.app
            .update(|cx| {
                self.window_handle.update(cx, |v, _, cx| {
                    v.set_insets_override(Some(WindowInsets {
                        safe_area: Edges {
                            top: px(top),
                            right: px(right),
                            bottom: px(bottom),
                            left: px(left),
                        },
                        ..WindowInsets::default()
                    }));
                    cx.notify();
                })
            })
            .unwrap();
        self.platform.run_until_parked();
        self.headless_win.request_frame();
    }

    fn click_id(&self, id: &str) {
        self.headless_win.request_frame();
        let pt = self
            .app
            .update(|cx| {
                self.window_handle.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let el = snap
                        .elements
                        .get(id)
                        .or_else(|| {
                            snap.elements
                                .iter()
                                .find(|(k, _)| k.starts_with(id))
                                .map(|(_, v)| v)
                        })
                        .unwrap_or_else(|| {
                            panic!(
                                "element `{id}` missing from snapshot: {:?}",
                                snap.elements.keys().collect::<Vec<_>>()
                            )
                        });
                    point(
                        px(el.bounds.x + el.bounds.width * 0.5),
                        px(el.bounds.y + el.bounds.height * 0.5),
                    )
                })
            })
            .unwrap();
        self.headless_win.simulate_click(pt);
        self.platform.run_until_parked();
        self.platform.advance_clock(Duration::from_millis(400));
        self.platform.run_until_parked();
        self.headless_win.request_frame();
    }

    fn assert_a11y_matches_snapshot(&self, tag: &str, expected_ids: &[&str]) {
        self.headless_win.request_frame();
        self.app
            .update(|cx| {
                self.window_handle.update(cx, |v, window, _| {
                    let snap = window.frame_snapshot();
                    let tree = v.published_a11y_tree();
                    assert!(
                        validate_accessibility_tree(tree).is_empty(),
                        "{tag}: invalid a11y tree"
                    );
                    for a11y_id in expected_ids {
                        let node = tree
                            .nodes
                            .get(*a11y_id)
                            .unwrap_or_else(|| panic!("{tag}: missing a11y node `{a11y_id}`"));
                        let snap_id = if *a11y_id == "page.backlinks.pill" {
                            "mobile.page.backlinks_pill".to_string()
                        } else if *a11y_id == "app.sheet.dialog" {
                            "mobile.sheet.panel".to_string()
                        } else if let Some(slot) = a11y_id.strip_prefix("breadcrumb.slot.") {
                            format!("mobile.page.breadcrumb.slot.{slot}")
                        } else {
                            (*a11y_id).to_string()
                        };
                        let el = snap.elements.get(&snap_id).unwrap_or_else(|| {
                            panic!("{tag}: missing snapshot element `{snap_id}` for `{a11y_id}`")
                        });
                        let diff = (node.bounds.x - el.bounds.x)
                            .abs()
                            .max((node.bounds.y - el.bounds.y).abs())
                            .max((node.bounds.width - el.bounds.width).abs())
                            .max((node.bounds.height - el.bounds.height).abs());
                        assert!(
                            diff <= 1.0,
                            "{tag}: `{a11y_id}` bounds drift {diff:.2}px: tree={:?} vs screen={:?}",
                            node.bounds,
                            el.bounds
                        );
                    }
                })
            })
            .unwrap();
    }
}

#[test]
fn landscape_notch_a11y_bounds_match_rendered_snapshot_in_ltr_and_rtl() {
    let cases = [
        ("left-notch-ltr", MobileLocale::En, 44.0_f32, 0.0_f32),
        ("left-notch-rtl", MobileLocale::Ar, 44.0_f32, 0.0_f32),
        ("right-notch-ltr", MobileLocale::En, 0.0_f32, 44.0_f32),
        ("right-notch-rtl", MobileLocale::Ar, 0.0_f32, 44.0_f32),
    ];

    for (label, locale, safe_left, safe_right) in cases {
        let state = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
        let app = ParityApp::launch_with_state(844, 390, state);
        app.set_insets(safe_left, 0.0, safe_right, 21.0);

        // 1. Home + TabBar under landscape notch.
        app.assert_a11y_matches_snapshot(
            &format!("{label}/home"),
            &[
                "mobile.home.workspace_btn",
                "mobile.tab.home",
                "mobile.tab.explorer",
                "mobile.tab.journals",
                "mobile.tab.new_page",
            ],
        );

        // Verify physical LTR/RTL tab ordering respects horizontal notch + 16pt padding.
        app.app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, _| {
                    let tree = v.published_a11y_tree();
                    let home_x = tree.nodes["mobile.tab.home"].bounds.x;
                    let new_page_x = tree.nodes["mobile.tab.new_page"].bounds.x;
                    if locale.direction().is_rtl() {
                        assert!(
                            home_x > new_page_x,
                            "{label}: RTL home tab must sit right of New Page"
                        );
                        assert!(
                            (new_page_x - (safe_left + 16.0)).abs() <= 1.0,
                            "{label}: RTL leftmost tab x={new_page_x} expected {}",
                            safe_left + 16.0
                        );
                    } else {
                        assert!(
                            home_x < new_page_x,
                            "{label}: LTR home tab must sit left of New Page"
                        );
                        assert!(
                            (home_x - (safe_left + 16.0)).abs() <= 1.0,
                            "{label}: LTR leftmost tab x={home_x} expected {}",
                            safe_left + 16.0
                        );
                    }
                })
            })
            .unwrap();

        // 2. Page with multi-location breadcrumb + Backlinks pill.
        app.app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, cx| {
                    v.state
                        .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                    let arch_seq = v.state.active_workspace().history.current().unwrap().seq;
                    v.state.open_doc(
                        "doc-sync",
                        Origin::DocLink {
                            parent_seq: arch_seq,
                            block_id: None,
                        },
                    );
                    cx.notify();
                })
            })
            .unwrap();
        app.platform.run_until_parked();
        app.headless_win.request_frame();

        let slot_ids: Vec<String> = app
            .app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, _| {
                    v.published_a11y_tree()
                        .nodes
                        .keys()
                        .filter(|k| k.starts_with("breadcrumb.slot."))
                        .cloned()
                        .collect()
                })
            })
            .unwrap();
        assert!(!slot_ids.is_empty(), "{label}: breadcrumb slots expected");
        let mut page_ids = vec![
            "mobile.page.back_btn",
            "mobile.page.more_btn",
            "page.backlinks.pill",
        ];
        for s in &slot_ids {
            page_ids.push(s.as_str());
        }
        app.assert_a11y_matches_snapshot(&format!("{label}/page"), &page_ids);

        // 3. Settled Location & Trail modal sheet.
        app.app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, cx| {
                    v.state.open_sheet(MobileSheet::LocationAndTrail, 0.0);
                    v.state.settle_animations(500.0);
                    cx.notify();
                })
            })
            .unwrap();
        app.platform.run_until_parked();
        app.assert_a11y_matches_snapshot(
            &format!("{label}/location-sheet"),
            &[
                "app.sheet.dialog",
                "mobile.sheet.done_btn",
                "mobile.sheet.trail.0",
                "mobile.sheet.owner_loc.0",
                "mobile.sheet.loc.0",
            ],
        );
    }
}

#[test]
fn all_published_interactive_a11y_nodes_activate_and_modal_blocks_background() {
    type StateFactory = Box<dyn Fn() -> MobileAppState>;
    let factories: Vec<(&'static str, StateFactory)> = vec![
        (
            "home",
            Box::new(|| seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25")),
        ),
        (
            "ws-sheet",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.open_sheet(MobileSheet::WorkspaceSelector, 0.0);
                s.settle_animations(500.0);
                s
            }),
        ),
        (
            "explorer-folder",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.switch_tab(MobileTab::Explorer, 0.0);
                s.navigate_target(
                    NavTarget::Folder("f-eng".into()),
                    Origin::Direct(DirectKind::AllDocs),
                );
                s.navigate_target(
                    NavTarget::Folder("f-mobile".into()),
                    Origin::Direct(DirectKind::AllDocs),
                );
                s
            }),
        ),
        (
            "page-multi",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                s
            }),
        ),
        (
            "loc-sheet",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                let arch_seq = s.active_workspace().history.current().unwrap().seq;
                s.open_doc(
                    "doc-sync",
                    Origin::DocLink {
                        parent_seq: arch_seq,
                        block_id: None,
                    },
                );
                s.open_sheet(MobileSheet::LocationAndTrail, 0.0);
                s.settle_animations(500.0);
                s
            }),
        ),
        (
            "backlinks-sheet",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                s.open_sheet(MobileSheet::Backlinks, 0.0);
                s.settle_animations(500.0);
                s
            }),
        ),
        (
            "settings",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.open_settings();
                s
            }),
        ),
        (
            "explorer-root",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.switch_tab(MobileTab::Explorer, 0.0);
                s
            }),
        ),
        (
            "journals",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.switch_tab(MobileTab::Journals, 0.0);
                s
            }),
        ),
        (
            "page-trash",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
                s
            }),
        ),
        (
            "confirm-delete-sheet",
            Box::new(|| {
                let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
                s.open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
                s.request_delete_doc_scoped(
                    "ws-mobile-rust",
                    "doc-trash",
                    Some("mobile.page.trash_delete_btn.14:ws-mobile-rustdoc-trash"),
                    0.0,
                );
                s.settle_animations(500.0);
                s
            }),
        ),
    ];

    for (name, make_state) in factories {
        let initial = make_state();
        let is_modal = initial.active_sheet != MobileSheet::None;
        let app = ParityApp::launch_with_state(390, 844, initial);
        app.headless_win.request_frame();

        let tree = app
            .app
            .update(|cx| {
                app.window_handle
                    .update(cx, |v, _, _| v.published_a11y_tree().clone())
            })
            .unwrap();
        assert!(
            validate_accessibility_tree(&tree).is_empty(),
            "{name}: invalid tree"
        );

        if is_modal {
            assert!(
                !tree.nodes.contains_key("app.nav.tabbar")
                    && !tree.nodes.contains_key("app.main")
                    && !tree.nodes.contains_key("app.nav.breadcrumb"),
                "{name}: modal sheet must prune background landmarks"
            );
            // Background actions must be rejected while modal sheet is open.
            for bg_id in [
                "mobile.tab.explorer",
                "mobile.home.workspace_btn",
                "mobile.page.back_btn",
                "page.backlinks.pill",
            ] {
                let mut probe = make_state();
                let before_route = probe.route.clone();
                let before_tab = probe.active_tab;
                assert!(
                    !perform_a11y_action(&mut probe, bg_id, MobileA11yAction::Activate, 600.0),
                    "{name}: background action `{bg_id}` must be blocked while modal is open"
                );
                assert_eq!(probe.route, before_route);
                assert_eq!(probe.active_tab, before_tab);
            }
        }

        // Every published interactive node must succeed on Activate via the real view dispatcher.
        for (id, node) in &tree.nodes {
            if matches!(
                node.role,
                AccessibilityRole::Button | AccessibilityRole::Tab | AccessibilityRole::Link
            ) {
                let probe_app = ParityApp::launch_with_state(390, 844, make_state());
                probe_app.headless_win.request_frame();
                let handled = probe_app
                    .app
                    .update(|cx| {
                        probe_app.window_handle.update(cx, |v, _, cx| {
                            v.perform_a11y_action(id, MobileA11yAction::Activate, cx)
                        })
                    })
                    .unwrap();
                assert!(
                    handled,
                    "{name}: published interactive node `{id}` ({:?}) failed Activate",
                    node.role
                );
            }
        }
    }
}

#[test]
fn a11y_actions_match_real_clicks_for_explorer_back_breadcrumb_and_backlink() {
    // 1. Explorer drill-down back button parity.
    {
        let make_state = || {
            let mut init = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
            init.switch_tab(MobileTab::Explorer, 0.0);
            init.navigate_target(
                NavTarget::Folder("f-eng".into()),
                Origin::Direct(DirectKind::AllDocs),
            );
            init.navigate_target(
                NavTarget::Folder("f-mobile".into()),
                Origin::Direct(DirectKind::AllDocs),
            );
            init
        };

        let click_app = ParityApp::launch_with_state(390, 844, make_state());
        click_app.click_id("mobile.explorer.back_btn");
        let (click_route, click_len, click_target) = click_app
            .app
            .update(|cx| {
                click_app.window_handle.update(cx, |v, _, _| {
                    (
                        v.state.route.clone(),
                        v.state.active_workspace().history.len(),
                        v.state
                            .active_workspace()
                            .history
                            .current()
                            .map(|e| e.target.clone()),
                    )
                })
            })
            .unwrap();

        let mut a11y_state = make_state();
        assert!(perform_a11y_action(
            &mut a11y_state,
            "mobile.explorer.back_btn",
            MobileA11yAction::Activate,
            400.0
        ));
        assert_eq!(a11y_state.route, click_route);
        assert_eq!(a11y_state.active_workspace().history.len(), click_len);
        assert_eq!(
            a11y_state
                .active_workspace()
                .history
                .current()
                .map(|e| e.target.clone()),
            click_target
        );
    }

    // 2. Breadcrumb ancestor folder slot parity.
    {
        let make_state = || {
            let mut init = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
            init.open_doc(
                "doc-sync",
                Origin::Placement {
                    link_id: "l-sync-eng".into(),
                },
            );
            init
        };

        let click_app = ParityApp::launch_with_state(390, 844, make_state());
        click_app.click_id("mobile.page.breadcrumb.slot.folder:f-eng");
        let (click_route, click_len, click_target) = click_app
            .app
            .update(|cx| {
                click_app.window_handle.update(cx, |v, _, _| {
                    (
                        v.state.route.clone(),
                        v.state.active_workspace().history.len(),
                        v.state
                            .active_workspace()
                            .history
                            .current()
                            .map(|e| e.target.clone()),
                    )
                })
            })
            .unwrap();

        let mut a11y_state = make_state();
        assert!(perform_a11y_action(
            &mut a11y_state,
            "breadcrumb.slot.folder:f-eng",
            MobileA11yAction::Activate,
            400.0
        ));
        assert_eq!(a11y_state.route, click_route);
        assert_eq!(a11y_state.active_workspace().history.len(), click_len);
        assert_eq!(
            a11y_state
                .active_workspace()
                .history
                .current()
                .map(|e| e.target.clone()),
            click_target
        );
    }

    // 3. Backlinks sheet row parity.
    {
        let make_state = || {
            let mut init = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
            init.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            init.open_sheet(MobileSheet::Backlinks, 0.0);
            init.settle_animations(500.0);
            init
        };

        let click_app = ParityApp::launch_with_state(390, 844, make_state());
        click_app.click_id("mobile.sheet.backlink.0");
        let (click_route, click_sheet, click_len) = click_app
            .app
            .update(|cx| {
                click_app.window_handle.update(cx, |v, _, _| {
                    (
                        v.state.route.clone(),
                        v.state.active_sheet,
                        v.state.active_workspace().history.len(),
                    )
                })
            })
            .unwrap();

        let mut a11y_state = make_state();
        assert!(perform_a11y_action(
            &mut a11y_state,
            "mobile.sheet.backlink.0",
            MobileA11yAction::Activate,
            400.0
        ));
        assert_eq!(a11y_state.route, click_route);
        assert_eq!(a11y_state.active_sheet, click_sheet);
        assert_eq!(a11y_state.active_workspace().history.len(), click_len);
        assert_eq!(a11y_state.route, MobileRoute::Page("doc-journal".into()));
    }
}

#[test]
fn explorer_a11y_drilldown_and_origins_match_clicks_across_folder_collection_tag() {
    // 1. Full All Docs -> Engineering -> Mobile Rust -> doc-arch drilldown via a11y only.
    let make_root = || {
        let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        s.switch_tab(MobileTab::Explorer, 0.0);
        s
    };
    let click_app = ParityApp::launch_with_state(390, 844, make_root());
    for id in [
        "mobile.explorer.folder.f-eng",
        "mobile.explorer.folder.f-mobile",
        "mobile.explorer.doc.14:ws-mobile-rustdoc-arch",
    ] {
        click_app.click_id(id);
    }
    let (click_origin, click_crumbs, click_hist_len) = click_app
        .app
        .update(|cx| {
            click_app.window_handle.update(cx, |v, _, _| {
                let d = v.state.derive_breadcrumb();
                let ids: Vec<String> = d.crumbs.iter().map(|c| c.id.clone()).collect();
                (
                    v.state
                        .active_workspace()
                        .history
                        .current()
                        .unwrap()
                        .origin
                        .clone(),
                    ids,
                    v.state.active_workspace().history.len(),
                )
            })
        })
        .unwrap();

    let mut a11y_state = make_root();
    for id in [
        "mobile.explorer.folder.f-eng",
        "mobile.explorer.folder.f-mobile",
        "mobile.explorer.doc.14:ws-mobile-rustdoc-arch",
    ] {
        assert!(perform_a11y_action(
            &mut a11y_state,
            id,
            MobileA11yAction::Activate,
            400.0
        ));
    }
    let a11y_origin = a11y_state
        .active_workspace()
        .history
        .current()
        .unwrap()
        .origin
        .clone();
    let a11y_crumbs: Vec<String> = a11y_state
        .derive_breadcrumb()
        .crumbs
        .iter()
        .map(|c| c.id.clone())
        .collect();
    assert_eq!(
        a11y_origin,
        Origin::Placement {
            link_id: "l-arch-eng".into()
        }
    );
    assert_eq!(a11y_origin, click_origin);
    assert_eq!(
        a11y_crumbs,
        vec!["folder:f-eng", "folder:f-mobile", "doc:doc-arch"]
    );
    assert_eq!(a11y_crumbs, click_crumbs);
    assert_eq!(a11y_state.active_workspace().history.len(), click_hist_len);

    // 2. Folder, Collection, and Tag origins match clicks 100%.
    let origin_cases: [(&str, NavTarget, &str, Origin); 3] = [
        (
            "folder",
            NavTarget::Folder("f-mobile".into()),
            "mobile.explorer.doc.14:ws-mobile-rustdoc-arch",
            Origin::Placement {
                link_id: "l-arch-eng".into(),
            },
        ),
        (
            "collection",
            NavTarget::Collection("col-sync".into()),
            "mobile.explorer.doc.14:ws-mobile-rustdoc-sync",
            Origin::Collection("col-sync".into()),
        ),
        (
            "tag",
            NavTarget::Tag("rust".into()),
            "mobile.explorer.doc.14:ws-mobile-rustdoc-arch",
            Origin::Tag("rust".into()),
        ),
    ];
    for (label, target, doc_row_id, expected_origin) in origin_cases {
        let make_ctx = || {
            let mut s = make_root();
            s.navigate_target(target.clone(), Origin::Direct(DirectKind::AllDocs));
            s
        };
        let app = ParityApp::launch_with_state(390, 844, make_ctx());
        app.assert_a11y_matches_snapshot(&format!("explorer-{label}"), &[doc_row_id]);
        app.click_id(doc_row_id);
        let (c_origin, c_crumbs) = app
            .app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, _| {
                    let ids: Vec<String> = v
                        .state
                        .derive_breadcrumb()
                        .crumbs
                        .iter()
                        .map(|c| c.id.clone())
                        .collect();
                    (
                        v.state
                            .active_workspace()
                            .history
                            .current()
                            .unwrap()
                            .origin
                            .clone(),
                        ids,
                    )
                })
            })
            .unwrap();

        let mut s = make_ctx();
        assert!(perform_a11y_action(
            &mut s,
            doc_row_id,
            MobileA11yAction::Activate,
            400.0
        ));
        let a_origin = s
            .active_workspace()
            .history
            .current()
            .unwrap()
            .origin
            .clone();
        let a_crumbs: Vec<String> = s
            .derive_breadcrumb()
            .crumbs
            .iter()
            .map(|c| c.id.clone())
            .collect();
        assert_eq!(a_origin, expected_origin, "{label}: origin mismatch");
        assert_eq!(a_origin, c_origin, "{label}: click vs a11y origin mismatch");
        assert_eq!(a_crumbs, c_crumbs, "{label}: click vs a11y crumbs mismatch");
    }
}

#[test]
fn cross_sheet_stale_a11y_action_is_rejected() {
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    state.open_sheet(MobileSheet::Backlinks, 0.0);
    state.settle_animations(500.0);

    let ws_before = state.active_workspace_idx;
    let route_before = state.route.clone();
    assert!(!perform_a11y_action(
        &mut state,
        "mobile.sheet.ws.ws-personal",
        MobileA11yAction::Activate,
        600.0
    ));
    assert_eq!(state.active_workspace_idx, ws_before);
    assert_eq!(state.route, route_before);
    assert_eq!(state.active_sheet, MobileSheet::Backlinks);
}

#[test]
fn narrow_breadcrumb_ellipsis_sheet_close_restores_focus_to_ellipsis() {
    let mut init = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    init.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    let s1 = init.active_workspace().history.current().unwrap().seq;
    init.open_doc(
        "doc-sync",
        Origin::DocLink {
            parent_seq: s1,
            block_id: None,
        },
    );
    let s2 = init.active_workspace().history.current().unwrap().seq;
    init.open_doc(
        "doc-journal",
        Origin::DocLink {
            parent_seq: s2,
            block_id: None,
        },
    );

    let app = ParityApp::launch_with_state(320, 568, init);
    app.headless_win.request_frame();

    // Activate ellipsis -> opens LocationAndTrail -> close via Done -> focus returns to ellipsis.
    let ellipsis_id = "breadcrumb.slot.breadcrumb.ellipsis";
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                assert!(v.published_a11y_tree().nodes.contains_key(ellipsis_id));
                assert!(v.perform_a11y_action(ellipsis_id, MobileA11yAction::Activate, cx));
            })
        })
        .unwrap();
    app.platform.advance_clock(Duration::from_millis(400));
    app.platform.run_until_parked();
    app.headless_win.request_frame();

    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                assert!(v.perform_a11y_action(
                    "mobile.sheet.done_btn",
                    MobileA11yAction::Activate,
                    cx
                ));
            })
        })
        .unwrap();
    app.platform.advance_clock(Duration::from_millis(400));
    app.platform.run_until_parked();
    app.headless_win.request_frame();

    let focused_after_done: Vec<String> = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, _| {
                v.published_a11y_tree()
                    .nodes
                    .values()
                    .filter(|n| n.focused)
                    .map(|n| n.id.clone())
                    .collect()
            })
        })
        .unwrap();
    assert_eq!(focused_after_done, vec![ellipsis_id]);

    // Reopen via ellipsis and close via system Back -> focus returns to ellipsis.
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                assert!(v.perform_a11y_action(ellipsis_id, MobileA11yAction::Activate, cx));
                let t = v.clock_ms(cx) + 400.0;
                MobileBackCoordinator::handle_back(&mut v.state, t);
                cx.notify();
            })
        })
        .unwrap();
    app.platform.advance_clock(Duration::from_millis(400));
    app.platform.run_until_parked();
    app.headless_win.request_frame();

    let focused_after_back: Vec<String> = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, _| {
                v.published_a11y_tree()
                    .nodes
                    .values()
                    .filter(|n| n.focused)
                    .map(|n| n.id.clone())
                    .collect()
            })
        })
        .unwrap();
    assert_eq!(focused_after_back, vec![ellipsis_id]);
}

#[derive(Clone, Default)]
struct RecordingSink {
    publishes: Arc<Mutex<Vec<AccessibilityTree>>>,
}

impl PlatformAccessibility for RecordingSink {
    fn publish_tree(&mut self, tree: &AccessibilityTree) {
        self.publishes.lock().unwrap().push(tree.clone());
    }

    fn announce(&mut self, _message: &str, _polite: bool) {}
}

#[test]
fn a11y_sink_publishes_once_per_frame_with_measured_bounds_including_rotation() {
    let sink = RecordingSink::default();
    let sink_view = sink.clone();
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();

    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                move |_, cx| {
                    cx.new(|cx| {
                        MobileShellView::with_a11y_sink(state, Arc::new(Mutex::new(sink_view)), cx)
                    })
                },
            )
            .expect("open headless mobile window");
        *handle_out.borrow_mut() = Some(win);
    });
    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();

    // Initial window open renders frame 1: must publish exactly ONCE (post-measurement only).
    {
        let trees = sink.publishes.lock().unwrap();
        assert_eq!(
            trees.len(),
            1,
            "initial frame 1 must publish exactly once (zero unmeasured pre-paint publishes)"
        );
        let tree = &trees[0];
        app.update(|cx| {
            window_handle.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                for id in [
                    "mobile.home.workspace_btn",
                    "mobile.tab.home",
                    "mobile.tab.new_page",
                ] {
                    let a = tree.nodes[id].bounds;
                    let s = snap.elements[id].bounds;
                    let d = (a.x - s.x)
                        .abs()
                        .max((a.y - s.y).abs())
                        .max((a.width - s.width).abs())
                        .max((a.height - s.height).abs());
                    assert!(d <= 1.0, "frame 1 `{id}` drift {d:.2}px");
                }
            })
        })
        .unwrap();
    }

    // Rotate to 844x390 landscape with left notch 44pt -> single post-measurement publish.
    sink.publishes.lock().unwrap().clear();
    app.update(|cx| {
        window_handle.update(cx, |v, window, cx| {
            window.resize(size(px(844.0), px(390.0)));
            v.set_insets_override(Some(WindowInsets {
                safe_area: Edges {
                    top: px(0.0),
                    right: px(0.0),
                    bottom: px(21.0),
                    left: px(44.0),
                },
                ..WindowInsets::default()
            }));
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    headless_win.request_frame();

    let trees = sink.publishes.lock().unwrap();
    assert_eq!(trees.len(), 1, "rotated frame must publish exactly once");
    let tree = &trees[0];
    app.update(|cx| {
        window_handle.update(cx, |_, window, _| {
            let snap = window.frame_snapshot();
            for id in [
                "mobile.home.workspace_btn",
                "mobile.tab.home",
                "mobile.tab.new_page",
            ] {
                let a = tree.nodes[id].bounds;
                let s = snap.elements[id].bounds;
                let d = (a.x - s.x)
                    .abs()
                    .max((a.y - s.y).abs())
                    .max((a.width - s.width).abs())
                    .max((a.height - s.height).abs());
                assert!(d <= 1.0, "rotated `{id}` drift {d:.2}px");
            }
        })
    })
    .unwrap();
}

#[test]
fn stale_explorer_doc_action_from_previous_workspace_is_rejected() {
    let mut init = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    init.switch_tab(MobileTab::Explorer, 0.0);
    init.navigate_target(
        NavTarget::Folder("f-eng".into()),
        Origin::Direct(DirectKind::AllDocs),
    );
    init.navigate_target(
        NavTarget::Folder("f-mobile".into()),
        Origin::Direct(DirectKind::AllDocs),
    );

    let app = ParityApp::launch_with_state(390, 844, init);
    app.headless_win.request_frame();

    // Confirm `mobile.explorer.doc.14:ws-mobile-rustdoc-arch` is published in AFFiNE Core's Mobile Rust folder.
    let present_in_core = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, _| {
                v.published_a11y_tree()
                    .nodes
                    .contains_key("mobile.explorer.doc.14:ws-mobile-rustdoc-arch")
            })
        })
        .unwrap();
    assert!(present_in_core);

    // Switch workspace to Personal Notes (which does not contain `doc-arch`) and redraw.
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                let personal_idx = v
                    .state
                    .workspace_store
                    .iter()
                    .position(|w| w.summary.id == "ws-personal")
                    .expect("ws-personal exists");
                v.state.select_workspace(personal_idx, 500.0);
                v.state.settle_animations(1000.0);
                cx.notify();
            })
        })
        .unwrap();
    app.platform.run_until_parked();
    app.headless_win.request_frame();

    // Dispatching the stale `mobile.explorer.doc.doc-arch` action must return false and leave
    // workspace, route, and history completely untouched.
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                assert!(
                    !v.published_a11y_tree()
                        .nodes
                        .contains_key("mobile.explorer.doc.14:ws-mobile-rustdoc-arch")
                );
                let ws_before = v.state.active_workspace().scope.workspace_id.clone();
                let route_before = v.state.route.clone();
                let hist_before: Vec<NavTarget> = v
                    .state
                    .active_workspace()
                    .history
                    .entries()
                    .iter()
                    .map(|e| e.target.clone())
                    .collect();

                assert!(!v.perform_a11y_action(
                    "mobile.explorer.doc.14:ws-mobile-rustdoc-arch",
                    MobileA11yAction::Activate,
                    cx
                ));
                assert_eq!(v.state.active_workspace().scope.workspace_id, ws_before);
                assert_eq!(v.state.route, route_before);
                let hist_after: Vec<NavTarget> = v
                    .state
                    .active_workspace()
                    .history
                    .entries()
                    .iter()
                    .map(|e| e.target.clone())
                    .collect();
                assert_eq!(hist_after, hist_before);
            })
        })
        .unwrap();
}

#[test]
fn stale_breadcrumb_ellipsis_action_after_widening_viewport_is_rejected() {
    let mut init = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    init.open_doc(
        "doc-arch",
        Origin::Placement {
            link_id: "l-arch-mobile".into(),
        },
    );
    let arch_seq = init.active_workspace().history.current().unwrap().seq;
    init.open_doc(
        "doc-sync",
        Origin::DocLink {
            parent_seq: arch_seq,
            block_id: None,
        },
    );
    let sync_seq = init.active_workspace().history.current().unwrap().seq;
    init.open_doc(
        "doc-journal",
        Origin::DocLink {
            parent_seq: sync_seq,
            block_id: None,
        },
    );

    // 1. At narrow 320x568 viewport, the 3-doc trail overflows and publishes an ellipsis slot.
    let app = ParityApp::launch_with_state(320, 568, init);
    app.headless_win.request_frame();

    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                assert!(
                    v.published_a11y_tree()
                        .nodes
                        .contains_key("breadcrumb.slot.breadcrumb.ellipsis"),
                    "narrow 320px viewport must publish breadcrumb ellipsis slot"
                );
                assert!(v.perform_a11y_action(
                    "breadcrumb.slot.breadcrumb.ellipsis",
                    MobileA11yAction::Activate,
                    cx
                ));
                assert_eq!(v.state.active_sheet, MobileSheet::LocationAndTrail);
                assert!(v.perform_a11y_action(
                    "mobile.sheet.done_btn",
                    MobileA11yAction::Activate,
                    cx
                ));
                assert_eq!(v.state.active_sheet, MobileSheet::None);
            })
        })
        .unwrap();
    app.platform.run_until_parked();
    app.headless_win.request_frame();

    // 2. Widen viewport to 960x568 so all breadcrumb segments fit without an ellipsis slot.
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |_, window, cx| {
                window.resize(ui::size(ui::px(960.0), ui::px(568.0)));
                cx.notify();
            })
        })
        .unwrap();
    app.platform.run_until_parked();
    app.headless_win.request_frame();

    // 3. Dispatching the stale ellipsis slot ID must now be rejected.
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                assert!(
                    !v.published_a11y_tree()
                        .nodes
                        .contains_key("breadcrumb.slot.breadcrumb.ellipsis"),
                    "wide 960px viewport must not publish breadcrumb ellipsis slot"
                );
                assert!(!v.perform_a11y_action(
                    "breadcrumb.slot.breadcrumb.ellipsis",
                    MobileA11yAction::Activate,
                    cx
                ));
                assert_eq!(v.state.active_sheet, MobileSheet::None);
            })
        })
        .unwrap();
}

#[test]
fn dotted_workspace_and_doc_ids_do_not_collide_in_scoped_actions() {
    let enc_a = affine_mobile::encode_scoped_doc_target("team.eu", "notes");
    let enc_b = affine_mobile::encode_scoped_doc_target("team", "eu.notes");
    assert_ne!(enc_a, enc_b);
    assert_eq!(
        affine_mobile::decode_scoped_doc_target(&enc_a),
        Some(("team.eu", "notes"))
    );
    assert_eq!(
        affine_mobile::decode_scoped_doc_target(&enc_b),
        Some(("team", "eu.notes"))
    );

    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    state.workspace_store[0].summary.id = "team.eu".into();
    state.workspace_store[0].scope.workspace_id = "team.eu".into();
    state
        .active_workspace_mut()
        .docs_mut()
        .push(affine_mobile::MobileDocRecord {
            id: "notes".into(),
            title: "EU Team Notes".into(),
            body_preview: "EU workspace doc".into(),
            tags: Vec::new(),
            updated_at_ms: 1_764_000_500,
            is_favorite: false,
            trashed: true,
            journal_date: None,
            primary_mode: affine_mobile::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        });

    state.workspace_store[1].summary.id = "team".into();
    state.workspace_store[1].scope.workspace_id = "team".into();
    state.workspace_store[1]
        .docs_mut()
        .push(affine_mobile::MobileDocRecord {
            id: "eu.notes".into(),
            title: "Team EU Subnotes".into(),
            body_preview: "Team workspace doc".into(),
            tags: Vec::new(),
            updated_at_ms: 1_764_000_501,
            is_favorite: false,
            trashed: true,
            journal_date: None,
            primary_mode: affine_mobile::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        });

    // Open & restore `(team.eu, notes)` via scoped a11y actions.
    state.switch_tab(affine_mobile::MobileTab::Explorer, 0.0);
    state.navigate_target(NavTarget::Trash, Origin::Direct(DirectKind::AllDocs));
    let open_a = format!("mobile.explorer.doc.{enc_a}");
    assert!(affine_mobile::perform_a11y_action(
        &mut state,
        &open_a,
        MobileA11yAction::Activate,
        10.0,
    ));
    assert_eq!(state.route, MobileRoute::Page("notes".into()));

    let restore_a = format!("mobile.page.trash_restore_btn.{enc_a}");
    assert!(affine_mobile::perform_a11y_action(
        &mut state,
        &restore_a,
        MobileA11yAction::Activate,
        20.0,
    ));
    assert!(!state.doc_by_id("notes").unwrap().trashed);

    // Switch to `team`, open `(team, eu.notes)` delete confirmation sheet, and replay stale
    // `(team.eu, notes)` delete_confirm -> must return false and preserve `(team, eu.notes)`.
    state.select_workspace(1, 30.0);
    state.settle_animations(600.0);
    state.switch_tab(affine_mobile::MobileTab::Explorer, 610.0);
    state.navigate_target(NavTarget::Trash, Origin::Direct(DirectKind::AllDocs));
    let open_b = format!("mobile.explorer.doc.{enc_b}");
    assert!(affine_mobile::perform_a11y_action(
        &mut state,
        &open_b,
        MobileA11yAction::Activate,
        620.0,
    ));
    assert_eq!(state.route, MobileRoute::Page("eu.notes".into()));

    let del_btn_b = format!("mobile.page.trash_delete_btn.{enc_b}");
    assert!(affine_mobile::perform_a11y_action(
        &mut state,
        &del_btn_b,
        MobileA11yAction::Activate,
        630.0,
    ));
    assert_eq!(state.active_sheet, MobileSheet::ConfirmDeleteDoc);

    let confirm_tree = affine_mobile::build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(
        !confirm_tree.nodes.contains_key("mobile.sheet.done_btn"),
        "ConfirmDeleteDoc sheet must not expose ambiguous Done button in accessibility tree"
    );
    assert!(
        !affine_mobile::perform_a11y_action(
            &mut state,
            "mobile.sheet.done_btn",
            MobileA11yAction::Activate,
            635.0,
        ),
        "activating mobile.sheet.done_btn on ConfirmDeleteDoc must return false"
    );
    assert_eq!(state.active_sheet, MobileSheet::ConfirmDeleteDoc);

    let stale_confirm_a = format!("app.sheet.delete_confirm.{enc_a}");
    assert!(
        !affine_mobile::perform_a11y_action(
            &mut state,
            &stale_confirm_a,
            MobileA11yAction::Activate,
            640.0,
        ),
        "stale delete_confirm from (team.eu, notes) must be rejected when (team, eu.notes) is open"
    );
    assert!(
        state.doc_by_id("eu.notes").is_some(),
        "(team, eu.notes) must remain intact after rejected cross-workspace confirm"
    );

    let confirm_b = format!("app.sheet.delete_confirm.{enc_b}");
    assert!(affine_mobile::perform_a11y_action(
        &mut state,
        &confirm_b,
        MobileA11yAction::Activate,
        650.0,
    ));
    assert!(state.doc_by_id("eu.notes").is_none());
}

#[test]
fn screen_reader_scroll_actions_reach_34th_doc_and_30th_collection_and_tag() {
    // 1. 34 docs across both 390x844 and 320x568 viewports reachable via ScrollForward + Activate.
    for (w, h) in [(390u32, 844u32), (320u32, 568u32)] {
        let mut init = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        for i in 1..=34 {
            init.active_workspace_mut()
                .docs_mut()
                .push(affine_mobile::MobileDocRecord {
                    id: format!("doc-a11y-{i}"),
                    title: format!("A11y Document {i}"),
                    body_preview: format!("Body {i}"),
                    tags: Vec::new(),
                    updated_at_ms: 1_764_000_000 + i as i64,
                    is_favorite: false,
                    trashed: false,
                    journal_date: None,
                    primary_mode: affine_mobile::state::DocMode::Page,
                    clock: 1,
                    outgoing_edges: Vec::new(),
                    blocks: Vec::new(),
                });
        }
        init.switch_tab(affine_mobile::MobileTab::Explorer, 0.0);

        let app = ParityApp::launch_with_state(w, h, init);
        app.headless_win.request_frame();

        // At top, ScrollBackward returns false.
        let top_back = app
            .app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, cx| {
                    v.perform_a11y_action(
                        "mobile.explorer.scroll_viewport",
                        MobileA11yAction::ScrollBackward,
                        cx,
                    )
                })
            })
            .unwrap();
        assert!(
            !top_back,
            "{w}x{h}: ScrollBackward at top must return false"
        );

        let target_id = format!(
            "mobile.explorer.doc.{}",
            affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "doc-a11y-34")
        );
        let mut found = false;
        for _ in 0..20 {
            let visible = app
                .app
                .update(|cx| {
                    app.window_handle.update(cx, |v, _, _| {
                        v.published_a11y_tree().nodes.contains_key(&target_id)
                    })
                })
                .unwrap();
            if visible {
                found = true;
                break;
            }
            let moved = app
                .app
                .update(|cx| {
                    app.window_handle.update(cx, |v, _, cx| {
                        v.perform_a11y_action(
                            "mobile.explorer.scroll_viewport",
                            MobileA11yAction::ScrollForward,
                            cx,
                        )
                    })
                })
                .unwrap();
            app.platform.run_until_parked();
            app.headless_win.request_frame();
            if !moved {
                break;
            }
        }
        assert!(
            found,
            "{w}x{h}: 34th doc must become reachable via ScrollForward"
        );

        // Scroll to absolute bottom and assert next ScrollForward returns false.
        for _ in 0..10 {
            let moved = app
                .app
                .update(|cx| {
                    app.window_handle.update(cx, |v, _, cx| {
                        v.perform_a11y_action(
                            "mobile.explorer.scroll_viewport",
                            MobileA11yAction::ScrollForward,
                            cx,
                        )
                    })
                })
                .unwrap();
            app.platform.run_until_parked();
            app.headless_win.request_frame();
            if !moved {
                break;
            }
        }
        let bottom_fwd = app
            .app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, cx| {
                    v.perform_a11y_action(
                        "mobile.explorer.scroll_viewport",
                        MobileA11yAction::ScrollForward,
                        cx,
                    )
                })
            })
            .unwrap();
        assert!(
            !bottom_fwd,
            "{w}x{h}: ScrollForward at bottom must return false"
        );

        let activated = app
            .app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, cx| {
                    v.perform_a11y_action(&target_id, MobileA11yAction::Activate, cx)
                })
            })
            .unwrap();
        assert!(activated, "{w}x{h}: Activate on 34th doc must succeed");
        let route = app
            .app
            .update(|cx| {
                app.window_handle
                    .update(cx, |v, _, _| v.state.route.clone())
            })
            .unwrap();
        assert_eq!(route, MobileRoute::Page("doc-a11y-34".into()));
    }

    // 2. 30 collections and 30 tags scroll to bottom and activate 30th item.
    let mut init = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    init.active_workspace_mut().collections.clear();
    init.active_workspace_mut().tags.clear();
    for i in 1..=30 {
        init.active_workspace_mut()
            .collections
            .push(affine_mobile::MobileCollection {
                id: format!("col-bulk-{i}"),
                name: format!("Collection #{i}"),
                doc_ids: vec!["doc-arch".into()],
            });
        init.active_workspace_mut()
            .tags
            .push((format!("tag-bulk-{i}"), format!("tag-{i}")));
    }
    init.switch_tab(affine_mobile::MobileTab::Explorer, 0.0);
    init.navigate_target(
        NavTarget::Collection(String::new()),
        Origin::Direct(DirectKind::AllDocs),
    );
    let app = ParityApp::launch_with_state(390, 844, init);
    app.headless_win.request_frame();

    for _ in 0..10 {
        let moved = app
            .app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, cx| {
                    v.perform_a11y_action(
                        "mobile.explorer.scroll_viewport",
                        MobileA11yAction::ScrollForward,
                        cx,
                    )
                })
            })
            .unwrap();
        app.platform.run_until_parked();
        app.headless_win.request_frame();
        if !moved {
            break;
        }
    }
    let col30_ok = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                assert!(
                    v.published_a11y_tree()
                        .nodes
                        .contains_key("mobile.explorer.collection.col-bulk-30")
                );
                v.perform_a11y_action(
                    "mobile.explorer.collection.col-bulk-30",
                    MobileA11yAction::Activate,
                    cx,
                )
            })
        })
        .unwrap();
    assert!(col30_ok);
    let col_target = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, _| {
                v.state
                    .active_workspace()
                    .history
                    .current()
                    .unwrap()
                    .target
                    .clone()
            })
        })
        .unwrap();
    assert_eq!(col_target, NavTarget::Collection("col-bulk-30".into()));

    // Navigate to Tags index, scroll to bottom, verify and activate 30th tag.
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                v.state.navigate_target(
                    NavTarget::Tag(String::new()),
                    Origin::Direct(DirectKind::AllDocs),
                );
                cx.notify();
            })
        })
        .unwrap();
    app.platform.run_until_parked();
    app.headless_win.request_frame();

    for _ in 0..10 {
        let moved = app
            .app
            .update(|cx| {
                app.window_handle.update(cx, |v, _, cx| {
                    v.perform_a11y_action(
                        "mobile.explorer.scroll_viewport",
                        MobileA11yAction::ScrollForward,
                        cx,
                    )
                })
            })
            .unwrap();
        app.platform.run_until_parked();
        app.headless_win.request_frame();
        if !moved {
            break;
        }
    }
    let tag30_ok = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                assert!(
                    v.published_a11y_tree()
                        .nodes
                        .contains_key("mobile.explorer.tag.tag-bulk-30")
                );
                v.perform_a11y_action(
                    "mobile.explorer.tag.tag-bulk-30",
                    MobileA11yAction::Activate,
                    cx,
                )
            })
        })
        .unwrap();
    assert!(tag30_ok);
    let tag_target = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, _| {
                v.state
                    .active_workspace()
                    .history
                    .current()
                    .unwrap()
                    .target
                    .clone()
            })
        })
        .unwrap();
    assert_eq!(tag_target, NavTarget::Tag("tag-bulk-30".into()));
}

#[test]
fn empty_title_uses_localized_untitled_in_main_landmark_and_backlinks_sheet() {
    let mut init = seed_showcase_state(MobileLocale::ZhHans, ThemeMode::Light, "2026-11-25");
    let new_doc_id = init.create_doc(None, 100.0);
    assert!(init.doc_by_id(&new_doc_id).unwrap().title.is_empty());

    let app = ParityApp::launch_with_state(390, 844, init);
    app.headless_win.request_frame();

    let main_name = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, _| {
                v.published_a11y_tree().nodes["app.main"].name.clone()
            })
        })
        .unwrap();
    assert_eq!(main_name, "无标题");

    // Link the untitled doc to `doc-arch`, open `doc-arch`, and open Backlinks sheet.
    let src_id = new_doc_id.clone();
    app.app
        .update(|cx| {
            app.window_handle.update(cx, |v, _, cx| {
                let edge = blocksuite_playground_doc::refs::DocRefEdge {
                    source_doc_id: src_id.clone(),
                    source_block_id: "b-untitled".into(),
                    target_doc_id: "doc-arch".into(),
                    kind: blocksuite_playground_doc::refs::OutboundRefKind::InlineMention,
                };
                if let Some(d) = v.state.active_workspace_mut().doc_mut(&src_id) {
                    d.outgoing_edges.push(edge.clone());
                }
                v.state
                    .active_workspace_mut()
                    .link_graph
                    .replace_edges(&src_id, vec![edge], 1);
                v.state
                    .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                v.state
                    .open_sheet_from(MobileSheet::Backlinks, Some("page.backlinks.pill"), 200.0);
                v.state.settle_animations(700.0);
                cx.notify();
            })
        })
        .unwrap();
    app.platform.run_until_parked();
    app.headless_win.request_frame();

    let (has_untitled_a11y, has_bl_snapshot) = app
        .app
        .update(|cx| {
            app.window_handle.update(cx, |v, window, _| {
                let tree = v.published_a11y_tree();
                let bl_nodes: Vec<_> = tree
                    .nodes
                    .iter()
                    .filter(|(id, _)| id.starts_with("mobile.sheet.backlink."))
                    .collect();
                let has_untitled = bl_nodes.iter().any(|(_, n)| n.name == "无标题");
                let no_empty = bl_nodes.iter().all(|(_, n)| !n.name.is_empty());
                assert!(no_empty, "no backlink row may have an empty a11y name");
                let snap = window.frame_snapshot();
                let has_snap = bl_nodes
                    .iter()
                    .any(|(id, _)| snap.elements.contains_key(id.as_str()));
                (has_untitled, has_snap)
            })
        })
        .unwrap();
    assert!(
        has_untitled_a11y,
        "backlinks sheet a11y row must show localized 无标题 for untitled source doc"
    );
    assert!(
        has_bl_snapshot,
        "backlinks sheet visual snapshot must contain the untitled source doc row"
    );
}

#[test]
fn confirm_trash_and_delete_sheets_expose_target_doc_title_and_localized_body() {
    for (vp_w, vp_h) in [(390u32, 844u32), (568u32, 320u32)] {
        for locale in MobileLocale::ALL {
            let tag = format!("{vp_w}x{vp_h}/{locale:?}");
            let strings = locale.strings();
            let mut init = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
            let ws = init.active_workspace_mut();
            let mut twin = ws.doc("doc-journal").expect("doc-journal exists").clone();
            twin.id = "doc-journal-twin".into();
            twin.title = "Journal twin".into();
            ws.docs_mut().push(twin);
            init.open_doc("doc-journal", Origin::Direct(DirectKind::AllDocs));

            let app = ParityApp::launch_with_state(vp_w, vp_h, init);
            app.headless_win.request_frame();

            let scoped =
                affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "doc-journal-twin");
            let activate = |node_id: &str| {
                app.app
                    .update(|cx| {
                        app.window_handle.update(cx, |v, _, cx| {
                            v.perform_a11y_action(node_id, MobileA11yAction::Activate, cx)
                        })
                    })
                    .unwrap()
            };

            // Open ConfirmTrashDoc for the second same-day journal ("Journal twin").
            for step in [
                "mobile.page.more_btn",
                "mobile.sheet.doc_action.journal_conflicts",
                "mobile.sheet.journal_conflict.edit.doc-journal-twin",
                "mobile.sheet.journal_conflict.trash",
            ] {
                assert!(activate(step), "{tag}: failed step `{step}`");
            }
            app.platform.advance_clock(Duration::from_millis(400));
            app.platform.run_until_parked();
            app.headless_win.request_frame();

            let expected_trash_body = strings
                .confirm_trash_body
                .replace("{title}", "Journal twin");
            let trash_body_id = format!("app.sheet.trash_body.{scoped}");
            let trash_cancel_id = format!("app.sheet.trash_cancel.{scoped}");
            let trash_confirm_id = format!("app.sheet.trash_confirm.{scoped}");
            app.app
                .update(|cx| {
                    app.window_handle.update(cx, |v, _, cx| {
                        assert_eq!(v.state.active_sheet, MobileSheet::ConfirmTrashDoc);
                        let tree = v.published_a11y_tree();
                        assert!(
                            validate_accessibility_tree(tree).is_empty(),
                            "{tag}: invalid ConfirmTrashDoc a11y tree"
                        );
                        let dialog = &tree.nodes["app.sheet.dialog"];
                        assert_eq!(dialog.role, AccessibilityRole::Dialog);
                        assert_eq!(dialog.name, strings.confirm_trash_title);
                        assert_eq!(dialog.value.as_deref(), Some(expected_trash_body.as_str()));
                        assert!(
                            dialog
                                .value
                                .as_deref()
                                .unwrap_or_default()
                                .contains("Journal twin"),
                            "{tag}: dialog value must contain selected journal title"
                        );

                        let body_node = tree
                            .nodes
                            .get(&trash_body_id)
                            .expect("trash body static a11y node");
                        let cancel_node = tree
                            .nodes
                            .get(&trash_cancel_id)
                            .expect("trash cancel a11y node");
                        let confirm_node = tree
                            .nodes
                            .get(&trash_confirm_id)
                            .expect("trash confirm a11y node");
                        assert_eq!(body_node.role, AccessibilityRole::Document);
                        assert_eq!(body_node.name, expected_trash_body);
                        assert_eq!(
                            dialog.children,
                            vec![
                                trash_body_id.clone(),
                                trash_cancel_id.clone(),
                                trash_confirm_id.clone(),
                            ]
                        );
                        assert!(
                            body_node.bounds.x >= dialog.bounds.x - 0.5
                                && body_node.bounds.x + body_node.bounds.width
                                    <= dialog.bounds.x + dialog.bounds.width + 0.5
                                && body_node.bounds.y >= dialog.bounds.y - 0.5
                                && body_node.bounds.y + body_node.bounds.height
                                    <= dialog.bounds.y + dialog.bounds.height + 0.5,
                            "{tag}: trash body bounds {:?} exceed dialog {:?}",
                            body_node.bounds,
                            dialog.bounds
                        );
                        assert!(
                            body_node.bounds.y > dialog.bounds.y + 44.0,
                            "{tag}: trash body {:?} must sit below dialog header {:?}",
                            body_node.bounds,
                            dialog.bounds
                        );
                        assert!(
                            body_node.bounds.y + body_node.bounds.height
                                <= cancel_node.bounds.y.min(confirm_node.bounds.y),
                            "{tag}: trash body {:?} must sit above cancel {:?} / confirm {:?}",
                            body_node.bounds,
                            cancel_node.bounds,
                            confirm_node.bounds
                        );

                        assert!(!v.perform_a11y_action(
                            &trash_body_id,
                            MobileA11yAction::Activate,
                            cx
                        ));
                        assert!(v.perform_a11y_action(&trash_body_id, MobileA11yAction::Focus, cx));
                    })
                })
                .unwrap();

            // Confirm moving "Journal twin" to trash, open it in Trash, then open ConfirmDeleteDoc.
            assert!(activate(&trash_confirm_id));
            app.platform.advance_clock(Duration::from_millis(400));
            app.platform.run_until_parked();
            app.app
                .update(|cx| {
                    app.window_handle.update(cx, |v, _, cx| {
                        assert!(v.state.doc_by_id("doc-journal-twin").unwrap().trashed);
                        v.state
                            .open_doc("doc-journal-twin", Origin::Direct(DirectKind::AllDocs));
                        cx.notify();
                    })
                })
                .unwrap();
            app.platform.run_until_parked();
            app.headless_win.request_frame();

            let trash_del_btn = format!("mobile.page.trash_delete_btn.{scoped}");
            assert!(activate(&trash_del_btn));
            app.platform.advance_clock(Duration::from_millis(400));
            app.platform.run_until_parked();
            app.headless_win.request_frame();

            let delete_title_id = format!("app.sheet.delete_title.{scoped}");
            let delete_body_id = format!("app.sheet.delete_body.{scoped}");
            let delete_cancel_id = format!("app.sheet.delete_cancel.{scoped}");
            let delete_confirm_id = format!("app.sheet.delete_confirm.{scoped}");
            app.app
                .update(|cx| {
                    app.window_handle.update(cx, |v, _, cx| {
                        assert_eq!(v.state.active_sheet, MobileSheet::ConfirmDeleteDoc);
                        let tree = v.published_a11y_tree();
                        assert!(
                            validate_accessibility_tree(tree).is_empty(),
                            "{tag}: invalid ConfirmDeleteDoc a11y tree"
                        );
                        let dialog = &tree.nodes["app.sheet.dialog"];
                        assert_eq!(dialog.role, AccessibilityRole::Dialog);
                        assert_eq!(dialog.name, strings.confirm_delete_title);
                        let dialog_val = dialog.value.as_deref().unwrap_or_default();
                        assert!(
                            dialog_val.contains("Journal twin")
                                && dialog_val.contains(strings.confirm_delete_body),
                            "{tag}: ConfirmDeleteDoc dialog value `{dialog_val}` must include title and body"
                        );

                        let title_node = tree
                            .nodes
                            .get(&delete_title_id)
                            .expect("delete title static a11y node");
                        assert_eq!(title_node.role, AccessibilityRole::Heading);
                        assert_eq!(title_node.name, "Journal twin");

                        let body_node = tree
                            .nodes
                            .get(&delete_body_id)
                            .expect("delete body static a11y node");
                        assert_eq!(body_node.role, AccessibilityRole::Document);
                        assert_eq!(body_node.name, strings.confirm_delete_body);

                        let cancel_node = tree
                            .nodes
                            .get(&delete_cancel_id)
                            .expect("delete cancel a11y node");
                        let confirm_node = tree
                            .nodes
                            .get(&delete_confirm_id)
                            .expect("delete confirm a11y node");

                        assert_eq!(
                            dialog.children,
                            vec![
                                delete_title_id.clone(),
                                delete_body_id.clone(),
                                delete_cancel_id.clone(),
                                delete_confirm_id.clone(),
                            ]
                        );
                        for child_node in [title_node, body_node] {
                            assert!(
                                child_node.bounds.x >= dialog.bounds.x - 0.5
                                    && child_node.bounds.x + child_node.bounds.width
                                        <= dialog.bounds.x + dialog.bounds.width + 0.5
                                    && child_node.bounds.y >= dialog.bounds.y - 0.5
                                    && child_node.bounds.y + child_node.bounds.height
                                        <= dialog.bounds.y + dialog.bounds.height + 0.5,
                                "{tag}: delete child `{}` {:?} exceeds dialog {:?}",
                                child_node.id,
                                child_node.bounds,
                                dialog.bounds
                            );
                        }
                        assert!(
                            title_node.bounds.y > dialog.bounds.y + 44.0,
                            "{tag}: delete title {:?} must sit below dialog header {:?}",
                            title_node.bounds,
                            dialog.bounds
                        );
                        assert!(
                            title_node.bounds.y + title_node.bounds.height
                                <= body_node.bounds.y + 2.0,
                            "{tag}: delete title {:?} must sit strictly above delete body {:?}",
                            title_node.bounds,
                            body_node.bounds
                        );
                        assert!(
                            body_node.bounds.y + body_node.bounds.height
                                <= cancel_node.bounds.y.min(confirm_node.bounds.y),
                            "{tag}: delete body {:?} must sit above cancel {:?} / confirm {:?}",
                            body_node.bounds,
                            cancel_node.bounds,
                            confirm_node.bounds
                        );

                        assert!(!v.perform_a11y_action(
                            &delete_title_id,
                            MobileA11yAction::Activate,
                            cx
                        ));
                        assert!(v.perform_a11y_action(
                            &delete_title_id,
                            MobileA11yAction::Focus,
                            cx
                        ));
                        assert!(!v.perform_a11y_action(
                            &delete_body_id,
                            MobileA11yAction::Activate,
                            cx
                        ));
                        assert!(v.perform_a11y_action(
                            &delete_body_id,
                            MobileA11yAction::Focus,
                            cx
                        ));
                    })
                })
                .unwrap();
        }
    }
}

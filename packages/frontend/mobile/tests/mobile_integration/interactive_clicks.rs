//! End-to-end headless integration tests verifying real `.on_click(cx.listener(...))`
//! dispatch, multi-workspace isolation, Explorer drill-down & ancestor breadcrumbs,
//! `d0 -> cur` location pick + `Return to Trail`, Search focus + keyboard + IME commit,
//! live frame-1 `published_a11y_tree` Dialog children + focus restoration, closing-sheet
//! content retention & click-through, compact `568x320` landscape sheet reachability, editor
//! write gates, `Experimental` and `Doc Info` sheets, and the journal calendar.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use affine_client::{ContextState, DirectKind, NavTarget, Origin};
use affine_i18n::Key;
use affine_mobile::locale_format;
use affine_mobile::{
    BackOutcome, InMemoryPlatformAccessibility, Locale, MobileA11yAction, MobileBackCoordinator,
    MobileRoute, MobileSheet, MobileShellView, NativeSelectionUi, register_mobile_fonts,
    seed_showcase_state, validate_accessibility_tree,
};
use ui::{
    Application, Bounds, Edges, EntityInputHandler, HeadlessPlatform, KeyDownEvent, Keystroke,
    PlatformInput, WindowBounds, WindowHandle, WindowInsets, WindowOptions, point, prelude::*, px,
    size,
};
use ui_tokens::ThemeMode;

struct TestApp {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    window_handle: WindowHandle<MobileShellView>,
    headless_win: ui::HeadlessWindow,
}

impl TestApp {
    fn launch(width: u32, height: u32, locale: Locale) -> Self {
        Self::launch_with_state(
            width,
            height,
            seed_showcase_state(locale, ThemeMode::Light, "2026-11-25"),
        )
    }

    fn launch_with_state(width: u32, height: u32, state: affine_mobile::MobileAppState) -> Self {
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

    fn read<R>(&self, f: impl FnOnce(&MobileShellView, &ui::App) -> R) -> R {
        self.app
            .update(|cx| self.window_handle.update(cx, |v, _, cx| f(v, cx)))
            .expect("read shell")
    }

    /// Open the folder list of `folder_id`, as Home and the `Doc Info` path do: the `Docs` tab
    /// lists no folders.
    fn open_folder(&self, folder_id: &str) {
        self.app
            .update(|cx| {
                self.window_handle.update(cx, |v, _, cx| {
                    v.state.navigate_target(
                        NavTarget::Folder(folder_id.to_string()),
                        Origin::Direct(DirectKind::AllDocs),
                    );
                    cx.notify();
                })
            })
            .expect("open folder");
        self.platform.run_until_parked();
        self.headless_win.request_frame();
    }

    fn has_element(&self, id: &str) -> bool {
        self.headless_win.request_frame();
        self.app
            .update(|cx| {
                self.window_handle.update(cx, |_, window, _| {
                    window.frame_snapshot().elements.contains_key(id)
                })
            })
            .expect("read snapshot")
    }

    fn click_id(&self, id_or_prefix: &str) {
        self.click_id_with_advance(id_or_prefix, 400);
    }

    fn click_id_with_advance(&self, id_or_prefix: &str, advance_ms: u64) {
        self.headless_win.request_frame();
        let pt = self
            .app
            .update(|cx| {
                self.window_handle.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let el = snap
                        .elements
                        .get(id_or_prefix)
                        .or_else(|| {
                            snap.elements
                                .iter()
                                .find(|(k, _)| k.starts_with(id_or_prefix))
                                .map(|(_, v)| v)
                        })
                        .unwrap_or_else(|| {
                            panic!(
                                "element `{id_or_prefix}` missing from FrameSnapshot (keys: {:?})",
                                snap.elements.keys().collect::<Vec<_>>()
                            )
                        });
                    point(
                        px(el.bounds.x + el.bounds.width * 0.5),
                        px(el.bounds.y + el.bounds.height * 0.5),
                    )
                })
            })
            .expect("read snapshot");
        self.headless_win.simulate_click(pt);
        self.platform.run_until_parked();
        if advance_ms > 0 {
            self.platform
                .advance_clock(Duration::from_millis(advance_ms));
            self.platform.run_until_parked();
        }
        self.headless_win.request_frame();
    }
}

#[test]
fn headless_click_drives_tabs_doc_open_location_pick_and_back_navigation() {
    let t = TestApp::launch(390, 844, Locale::En);

    t.click_id("mobile.tab.explorer");
    let route = t
        .app
        .update(|cx| t.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(route, MobileRoute::Explorer);

    t.click_id("mobile.tab.home");
    t.click_id("mobile.home.doc.doc-arch");
    let (route, is_multi) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let d = v.state.derive_breadcrumb();
                (
                    v.state.route.clone(),
                    matches!(d.context, ContextState::MultiLocation { count: 2, .. }),
                )
            })
        })
        .unwrap();
    assert_eq!(route, MobileRoute::Page("doc-arch".into()));
    assert!(is_multi);

    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.view_info");
    t.click_id("mobile.sheet.doc_info.crumb.switcher:");
    t.click_id("mobile.sheet.loc.0");
    let (sheet_after, labels) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let d = v.state.derive_breadcrumb();
                let labels: Vec<String> = d.crumbs.iter().map(|c| c.label.clone()).collect();
                (v.state.active_sheet, labels)
            })
        })
        .unwrap();
    assert_eq!(sheet_after, MobileSheet::None);
    assert_eq!(
        labels,
        vec![
            "Engineering",
            "Mobile Rust",
            "Mobile Shell & Breadcrumb Spec"
        ]
    );

    t.click_id("mobile.page.back_btn");
    let route = t
        .app
        .update(|cx| t.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(route, MobileRoute::Home);
}

#[test]
fn workspace_switch_isolates_docs_backlinks_and_back_stack() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.workspace_btn");
    t.click_id("mobile.sheet.ws.ws-personal");

    let (ws_id, has_arch, has_personal, bl_count) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                (
                    v.state.active_workspace().scope.workspace_id.clone(),
                    v.state.doc_by_id("doc-arch").is_some(),
                    v.state.doc_by_id("doc-personal-1").is_some(),
                    v.state.backlinks_for("doc-personal-1").items.len(),
                )
            })
        })
        .unwrap();
    assert_eq!(ws_id, "ws-personal");
    assert!(!has_arch);
    assert!(has_personal);
    assert_eq!(bl_count, 1);

    t.click_id("mobile.home.doc.doc-personal-1");
    t.click_id("mobile.page.back_btn");
    let route = t
        .app
        .update(|cx| t.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(route, MobileRoute::Home);
}

#[test]
fn explorer_drilldown_and_breadcrumb_folder_navigation_roundtrip() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.tab.explorer");
    t.open_folder("f-eng");
    t.click_id("mobile.explorer.folder.f-mobile");
    t.click_id("mobile.explorer.doc.14:ws-mobile-rustdoc-arch");

    let route = t
        .app
        .update(|cx| t.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(route, MobileRoute::Page("doc-arch".into()));

    // Click ancestor folder crumb `Engineering` -> opens folder drilldown for `f-eng`.
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.view_info");
    t.click_id("mobile.sheet.doc_info.crumb.folder:f-eng");
    let (route, target) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                (
                    v.state.route.clone(),
                    v.state
                        .active_workspace()
                        .history
                        .current()
                        .map(|e| e.target.clone()),
                )
            })
        })
        .unwrap();
    assert_eq!(route, MobileRoute::Explorer);
    assert_eq!(target, Some(NavTarget::Folder("f-eng".into())));
}

#[test]
fn doc_link_cur_location_pick_preserves_d0_and_return_to_trail_restores_without_push() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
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
    t.platform.run_until_parked();

    let len_before = t
        .app
        .update(|cx| {
            t.window_handle
                .update(cx, |v, _, _| v.state.active_workspace().history.len())
        })
        .unwrap();

    // Open Location & Trail sheet via DocActions and pick cur (`doc-sync`)'s own folder location.
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.view_info");
    t.click_id("mobile.sheet.doc_info.crumb.switcher:");
    t.click_id("mobile.sheet.loc.0");

    let (can_return, d0_pick_is_none, len_after_pick) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let d = v.state.derive_breadcrumb();
                let arch_entry = v
                    .state
                    .active_workspace()
                    .history
                    .entries()
                    .iter()
                    .find(|e| e.target == NavTarget::Doc("doc-arch".into()))
                    .unwrap();
                (
                    d.can_return_to_trail,
                    arch_entry.pick.is_none(),
                    v.state.active_workspace().history.len(),
                )
            })
        })
        .unwrap();
    assert!(can_return, "must be able to return to trail after cur pick");
    assert!(d0_pick_is_none, "picking cur location MUST NOT mutate d0");
    assert_eq!(len_after_pick, len_before);

    // Reopen sheet and click `Return to Trail` -> restores `d0 -> cur` trail with zero history push.
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.view_info");
    t.click_id("mobile.sheet.doc_info.location_trail");
    t.click_id("mobile.sheet.use_trail_btn");
    let (trail_len, len_after_return) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let d = v.state.derive_breadcrumb();
                (d.trail.len(), v.state.active_workspace().history.len())
            })
        })
        .unwrap();
    assert_eq!(trail_len, 2);
    assert_eq!(len_after_return, len_before);
}

#[test]
fn search_focus_ime_composition_and_commit_opens_matching_doc() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.quick_search");
    t.click_id("mobile.search.clear_btn");
    t.click_id("mobile.search.input");

    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, cx| {
                v.replace_and_mark_text_in_range(None, "Sy", None, window, cx);
                assert!(v.marked_text_range(window, cx).is_some());
                v.replace_text_in_range(None, "Sync", window, cx);
                assert!(v.marked_text_range(window, cx).is_none());
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();

    t.click_id("mobile.search.hit.doc-sync");
    let route = t
        .app
        .update(|cx| t.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(route, MobileRoute::Page("doc-sync".into()));
}

#[test]
fn published_a11y_tree_exposes_dialog_children_restores_focus_and_sheet_close_passes_clicks() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.view_info");

    // Verify published_a11y_tree has valid Dialog with children.
    let (errors, has_done_child) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let tree = v.published_a11y_tree();
                let dialog = tree.nodes.get("app.sheet.dialog").expect("dialog node");
                (
                    validate_accessibility_tree(tree),
                    dialog.children.iter().any(|c| c == "mobile.sheet.done_btn"),
                )
            })
        })
        .unwrap();
    assert!(errors.is_empty(), "a11y errors: {errors:?}");
    assert!(has_done_child);

    // Click Done and advance only 60ms (mid-close transition!): content must remain mounted,
    // focus restored to trigger `mobile.page.more_btn`, AND underlying `< Back` button clickable!
    t.click_id_with_advance("mobile.sheet.done_btn", 60);
    let (panel_present, focus_restored) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, _| {
                let snap = window.frame_snapshot();
                let focused_more = v
                    .published_a11y_tree()
                    .nodes
                    .get("mobile.page.more_btn")
                    .is_some_and(|n| n.focused);
                (
                    snap.elements.contains_key("mobile.sheet.panel"),
                    focused_more,
                )
            })
        })
        .unwrap();
    assert!(
        panel_present,
        "closing sheet must retain content mid-flight"
    );
    assert!(
        focus_restored,
        "closing sheet must restore focus to trigger"
    );

    // Click `< Back` WHILE sheet is still closing -> input must pass through to underlying route!
    t.click_id("mobile.page.back_btn");
    let route = t
        .app
        .update(|cx| t.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(route, MobileRoute::Home);
}

#[test]
fn compact_landscape_location_sheet_keeps_owner_locations_and_use_trail_reachable() {
    let t = TestApp::launch(568, 320, Locale::En);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.state
                    .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                let parent_seq = v
                    .state
                    .active_workspace()
                    .history
                    .current()
                    .expect("doc-arch entry")
                    .seq;
                v.state.open_doc(
                    "doc-sync",
                    Origin::DocLink {
                        parent_seq,
                        block_id: Some("b-ref-sync".into()),
                    },
                );
                v.state.open_sheet(MobileSheet::LocationAndTrail, 0.0);
                v.state.settle_animations(500.0);
                cx.notify();
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();

    let (owner_bounds, use_trail_hidden_initially) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                let owner = snap
                    .elements
                    .get("mobile.sheet.owner_loc.0")
                    .expect("owner_loc.0 must remain mounted on 568x320 landscape")
                    .bounds;
                (
                    owner,
                    !snap.elements.contains_key("mobile.sheet.use_trail_btn"),
                )
            })
        })
        .expect("read compact landscape snapshot");

    assert!(owner_bounds.width >= 44.0 && owner_bounds.height >= 44.0);
    assert!(
        use_trail_hidden_initially,
        "use_trail_btn should only render when can_return_to_trail is true"
    );

    // Pick cur's own location, reopen sheet, and verify `Return to Trail` is mounted and >= 44x44.
    // The compact menu scrolls its rows, so the reopen goes through the accessibility actions.
    t.click_id("mobile.sheet.loc.0");
    t.click_id("mobile.page.more_btn");
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                assert!(v.perform_a11y_action(
                    "mobile.sheet.doc_action.view_info",
                    MobileA11yAction::Activate,
                    cx,
                ));
                assert!(v.perform_a11y_action(
                    "mobile.sheet.doc_info.location_trail",
                    MobileA11yAction::Activate,
                    cx
                ));
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.platform.advance_clock(Duration::from_millis(400));
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    let use_trail_bounds = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get("mobile.sheet.use_trail_btn")
                    .expect("use_trail_btn must be mounted after cur location pick")
                    .bounds
            })
        })
        .expect("read compact landscape snapshot after pick");
    assert!(use_trail_bounds.width >= 44.0 && use_trail_bounds.height >= 44.0);
}

#[test]
fn explorer_drilldown_back_pops_history_with_dynamic_parent_label() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.tab.explorer");
    t.open_folder("f-eng");
    t.click_id("mobile.explorer.folder.f-mobile");

    let (len_at_mobile, back_name_at_mobile) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let name = v
                    .published_a11y_tree()
                    .nodes
                    .get("mobile.explorer.back_btn")
                    .map(|n| n.name.clone())
                    .unwrap_or_default();
                (v.state.active_workspace().history.len(), name)
            })
        })
        .unwrap();
    assert_eq!(len_at_mobile, 3);
    assert_eq!(back_name_at_mobile, "Engineering");

    t.click_id("mobile.explorer.back_btn");
    let (target_after_1, len_after_1, back_name_at_eng) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let name = v
                    .published_a11y_tree()
                    .nodes
                    .get("mobile.explorer.back_btn")
                    .map(|n| n.name.clone())
                    .unwrap_or_default();
                (
                    v.state
                        .active_workspace()
                        .history
                        .current()
                        .map(|e| e.target.clone()),
                    v.state.active_workspace().history.len(),
                    name,
                )
            })
        })
        .unwrap();
    assert_eq!(target_after_1, Some(NavTarget::Folder("f-eng".into())));
    assert_eq!(len_after_1, 2, "drill-down back must pop rather than push");
    assert_eq!(back_name_at_eng, "All docs");

    t.click_id("mobile.explorer.back_btn");
    let (target_after_2, len_after_2, root_back_action) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let target = v
                    .state
                    .active_workspace()
                    .history
                    .current()
                    .map(|e| e.target.clone());
                let len = v.state.active_workspace().history.len();
                let action = MobileBackCoordinator::handle_back(&mut v.state, 1000.0);
                (target, len, action)
            })
        })
        .unwrap();
    assert_eq!(target_after_2, Some(NavTarget::AllDocs));
    assert_eq!(len_after_2, 1);
    assert_eq!(root_back_action, BackOutcome::YieldToHostExit);
}

#[test]
fn explorer_collections_and_tags_index_filter_exact_members() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.tab.explorer");
    t.click_id("mobile.explorer.tab.collections");
    t.click_id("mobile.explorer.collection.col-sync");

    let (has_sync, has_journal, has_arch) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                (
                    snap.elements
                        .contains_key("mobile.explorer.doc.14:ws-mobile-rustdoc-sync"),
                    snap.elements
                        .contains_key("mobile.explorer.doc.14:ws-mobile-rustdoc-journal"),
                    snap.elements
                        .contains_key("mobile.explorer.doc.14:ws-mobile-rustdoc-arch"),
                )
            })
        })
        .unwrap();
    assert!(
        has_sync && has_journal,
        "col-sync must show its member docs"
    );
    assert!(!has_arch, "col-sync must not show non-member doc-arch");

    t.click_id("mobile.explorer.back_btn");
    let target_index = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                v.state
                    .active_workspace()
                    .history
                    .current()
                    .map(|e| e.target.clone())
            })
        })
        .unwrap();
    assert_eq!(target_index, Some(NavTarget::Collection(String::new())));
    // The tab lists have the tab bar as their only header, without a back button.
    assert!(!t.has_element("mobile.explorer.back_btn"));

    t.click_id("mobile.explorer.tab.tags");
    t.click_id("mobile.explorer.tag.sync");
    let (tag_has_sync, tag_has_arch) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                (
                    snap.elements
                        .contains_key("mobile.explorer.doc.14:ws-mobile-rustdoc-sync"),
                    snap.elements
                        .contains_key("mobile.explorer.doc.14:ws-mobile-rustdoc-arch"),
                )
            })
        })
        .unwrap();
    assert!(tag_has_sync);
    assert!(!tag_has_arch);
}

#[test]
fn search_single_channel_input_and_reversed_range_clamping() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.quick_search");
    t.click_id("mobile.search.clear_btn");
    t.click_id("mobile.search.input");

    // Simulate both KeyDown('a') and EntityInputHandler::replace_text_in_range("a"):
    // query must receive "a" once, never "aa".
    let mut ks_a = Keystroke::parse("a").unwrap();
    ks_a.key_char = Some("a".into());
    t.headless_win
        .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: ks_a,
            is_held: false,
            prefer_character_input: false,
        }));
    t.platform.run_until_parked();
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, cx| {
                v.replace_text_in_range(None, "a", window, cx);
                assert_eq!(
                    v.state.search_query, "a",
                    "printable input must not duplicate across key_down + EntityInputHandler"
                );
                // Reversed / out-of-bounds range must clamp safely without panicking.
                let reversed = std::ops::Range { start: 5, end: 1 };
                v.replace_text_in_range(Some(reversed), "b", window, cx);
                assert_eq!(v.state.search_query, "ab");
            })
        })
        .unwrap();

    t.headless_win
        .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse("backspace").unwrap(),
            is_held: false,
            prefer_character_input: false,
        }));
    t.platform.run_until_parked();
    let query_after_bs = t
        .app
        .update(|cx| {
            t.window_handle
                .update(cx, |v, _, _| v.state.search_query.clone())
        })
        .unwrap();
    assert_eq!(query_after_bs, "a");
}

#[test]
fn host_a11y_sink_receives_published_tree_with_contained_dialog_bounds_and_actions() {
    let sink = InMemoryPlatformAccessibility::new();
    let sink_for_view = sink.clone();

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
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
                        MobileShellView::with_a11y_sink(
                            state,
                            Arc::new(Mutex::new(sink_for_view)),
                            cx,
                        )
                    })
                },
            )
            .expect("open headless mobile window");
        *handle_out.borrow_mut() = Some(win);
    });
    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    headless_win.request_frame();
    assert!(sink.publish_count() >= 1);

    app.update(|cx| {
        window_handle.update(cx, |v, _, cx| {
            v.state
                .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            assert!(v.perform_a11y_action("mobile.page.more_btn", MobileA11yAction::Activate, cx));
            assert!(v.perform_a11y_action(
                "mobile.sheet.doc_action.view_info",
                MobileA11yAction::Activate,
                cx
            ));
            let now = v.clock_ms(cx);
            v.state.open_sheet_from(
                MobileSheet::LocationAndTrail,
                Some("mobile.page.more_btn"),
                now,
            );
        })
    })
    .unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();
    headless_win.request_frame();

    let tree = sink.latest_tree().expect("latest published tree");
    assert!(validate_accessibility_tree(&tree).is_empty());
    let dialog = tree.nodes.get("app.sheet.dialog").expect("dialog node");
    assert!(dialog.bounds.y > 0.0);
    for child_id in &dialog.children {
        let c = tree.nodes.get(child_id).expect("dialog child");
        assert!(
            c.bounds.x >= dialog.bounds.x - 0.5
                && c.bounds.y >= dialog.bounds.y - 0.5
                && c.bounds.x + c.bounds.width <= dialog.bounds.x + dialog.bounds.width + 0.5
                && c.bounds.y + c.bounds.height <= dialog.bounds.y + dialog.bounds.height + 0.5,
            "dialog child `{child_id}` {:?} exceeds dialog {:?}",
            c.bounds,
            dialog.bounds
        );
    }

    app.update(|cx| {
        window_handle.update(cx, |v, _, cx| {
            assert!(v.perform_a11y_action("mobile.sheet.loc.0", MobileA11yAction::Activate, cx));
        })
    })
    .unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();
    headless_win.request_frame();

    let final_tree = sink.latest_tree().expect("post-action tree");
    assert!(!final_tree.nodes.contains_key("app.sheet.dialog"));
    assert!(
        final_tree
            .nodes
            .get("mobile.page.more_btn")
            .is_some_and(|n| n.focused)
    );
}

#[test]
fn single_click_sheet_animation_completes_via_request_animation_frame_without_extra_input() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");

    t.click_id("mobile.page.more_btn");
    t.click_id_with_advance("mobile.sheet.doc_action.view_info", 0);
    for _ in 0..24 {
        t.platform.advance_clock(Duration::from_millis(16));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
    }
    let (open_done, active_sheet) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                let now_ms = v.clock_ms(cx);
                (!v.state.has_active_animation(now_ms), v.state.active_sheet)
            })
        })
        .unwrap();
    assert_eq!(active_sheet, MobileSheet::DocInfo);
    assert!(open_done);

    t.click_id_with_advance("mobile.sheet.done_btn", 0);
    for _ in 0..24 {
        t.platform.advance_clock(Duration::from_millis(16));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
    }
    let (close_done, panel_mounted) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, cx| {
                let now_ms = v.clock_ms(cx);
                (
                    !v.state.has_active_animation(now_ms),
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("mobile.sheet.panel"),
                )
            })
        })
        .unwrap();
    assert!(close_done);
    assert!(!panel_mounted);
}

#[test]
fn create_doc_from_home_explorer_root_and_folder_opens_with_expected_origin() {
    let t = TestApp::launch(390, 844, Locale::ZhHans);

    // 1. Create doc from Home `+` button -> empty stored title, localized display_title,
    //    random id, Origin::Direct(AllDocs).
    t.click_id("mobile.tab.new_page");
    let (route1, stored_title1, display_zh, display_en, origin1) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let id = match &v.state.route {
                    MobileRoute::Page(id) => id.clone(),
                    other => panic!("expected Page route, got {other:?}"),
                };
                let doc = v.state.doc_by_id(&id).unwrap();
                let origin = v
                    .state
                    .active_workspace()
                    .history
                    .current()
                    .unwrap()
                    .origin
                    .clone();
                (
                    id,
                    doc.title.clone(),
                    doc.display_title(Locale::ZhHans),
                    doc.display_title(Locale::En),
                    origin,
                )
            })
        })
        .unwrap();
    assert!(
        route1.starts_with("doc-") && route1.len() > "doc-".len(),
        "{route1}"
    );
    assert!(
        stored_title1.is_empty(),
        "new doc stored title must stay empty so locale switches update display_title"
    );
    assert_eq!(display_zh, "无标题");
    assert_eq!(display_en, "Untitled");
    assert_eq!(origin1, Origin::Direct(DirectKind::AllDocs));

    // 2. Return to Home, go to All Docs root -> newly created doc and unfiled journal are listed.
    t.click_id("mobile.page.back_btn");
    t.click_id("mobile.tab.explorer");
    let (has_new_doc, has_journal) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                (
                    snap.elements
                        .contains_key(&format!("mobile.explorer.doc.14:ws-mobile-rust{route1}")),
                    snap.elements
                        .contains_key("mobile.explorer.doc.14:ws-mobile-rustdoc-journal"),
                )
            })
        })
        .unwrap();
    assert!(
        has_new_doc,
        "new doc must appear in All Docs Documents list"
    );
    assert!(
        has_journal,
        "unfiled journal doc must appear in All Docs Documents list"
    );

    // 3. Drill into folder `f-eng` and click `+` -> creates doc mounted in `f-eng` with valid fractional index.
    t.open_folder("f-eng");
    t.click_id("mobile.explorer.new_doc_btn");
    let (route2, origin2, folder_index) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let id = match &v.state.route {
                    MobileRoute::Page(id) => id.clone(),
                    other => panic!("expected Page route, got {other:?}"),
                };
                let origin = v
                    .state
                    .active_workspace()
                    .history
                    .current()
                    .unwrap()
                    .origin
                    .clone();
                let idx = v
                    .state
                    .active_workspace()
                    .folder_rows
                    .iter()
                    .find(|r| {
                        r.folder_type == "doc"
                            && r.data == id
                            && r.parent_id.as_deref() == Some("f-eng")
                    })
                    .map(|r| r.index.clone());
                (id, origin, idx)
            })
        })
        .unwrap();
    assert!(route2.starts_with("doc-") && route2 != route1, "{route2}");
    assert!(matches!(origin2, Origin::Placement { .. }));
    let idx = folder_index.expect("new folder doc must be linked under f-eng");
    assert!(
        idx.as_str() > "a0" && !idx.starts_with("z9"),
        "folder doc index {idx:?} must be a valid fractional index after existing siblings"
    );

    // 4. Opening a nonexistent doc renders explicit `Document not found` empty state.
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.state.route = MobileRoute::Page("doc-does-not-exist".into());
                cx.notify();
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    let has_not_found = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                snap.elements.contains_key("mobile.page.not_found")
                    && snap.elements.contains_key("mobile.page.not_found_back_btn")
            })
        })
        .unwrap();
    assert!(
        has_not_found,
        "missing doc id must render explicit Document not found state"
    );
}

#[test]
fn search_no_results_omits_bordered_list_and_shows_empty_state() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.quick_search");
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.state.search_query = "NonexistentQuery".to_string();
                cx.notify();
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();

    let (has_list, has_empty) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                (
                    snap.elements.contains_key("mobile.search.results"),
                    snap.elements.contains_key("mobile.search.empty_state"),
                )
            })
        })
        .unwrap();
    assert!(!has_list, "empty search must not render bordered list box");
    assert!(has_empty, "empty search must render centered empty state");
    assert_eq!(
        affine_i18n::Key::MobileShellSearchNoResults.t(Locale::En),
        "No results found"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellSearchNoResults.t(Locale::De),
        "Keine Ergebnisse gefunden"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellSearchNoResults.t(Locale::Fr),
        "Aucun résultat trouvé"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellSearchNoResults.t(Locale::Ja),
        "結果が見つかりません"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellSearchNoResults.t(Locale::ZhHans),
        "找到 0 个结果"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellSearchNoResults.t(Locale::ZhHk),
        "找到 0 個結果"
    );
    assert_eq!(
        affine_i18n::Key::MobileShellSearchNoResults.t(Locale::ZhTw),
        "找到 0 個結果"
    );
}

#[test]
fn journal_tab_opens_first_entry_and_cross_month_create_keeps_the_old_journal_in_trash() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    let mut duplicate = ws.doc("doc-journal").unwrap().clone();
    duplicate.id = "doc-journal-duplicate".into();
    ws.docs_mut().push(duplicate);
    ws.doc_mut("doc-trash").unwrap().journal_date = Some("2026-10-27".into());
    state.cloud.local_write_fenced_ws_id = Some(state.active_workspace_id().into());
    let t = TestApp::launch_with_state(390, 844, state);
    let count = t.read(|v, _| v.state.active_workspace().docs().len());
    t.click_id("mobile.tab.journals");
    assert_eq!(
        t.read(|v, _| v.state.route.clone()),
        MobileRoute::Page("doc-journal".into())
    );
    assert_eq!(
        t.read(|v, _| v.state.active_workspace().docs().len()),
        count
    );
    t.read(|v, _| {
        assert_eq!(v.state.active_tab, affine_mobile::MobileTab::Journals);
        assert_eq!(
            v.state
                .active_workspace()
                .history
                .peek_back()
                .unwrap()
                .target,
            affine_client::NavTarget::Home
        );
    });
    t.click_id("mobile.page.back_btn");
    assert_eq!(t.read(|v, _| v.state.route.clone()), MobileRoute::Home);
    t.click_id("mobile.tab.journals");
    t.click_id("mobile.page.journal_strip.calendar_btn");
    assert!(t.has_element("mobile.page.journal_strip.day.2026-11-01"));
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |v, _, cx| {
                assert!(v.perform_a11y_action(
                    "mobile.tab.journals",
                    MobileA11yAction::Activate,
                    cx,
                ));
            })
            .unwrap();
    });
    t.headless_win.request_frame();
    t.platform.run_until_parked();
    assert!(!t.has_element("mobile.page.journal_strip.day.2026-11-01"));
    t.click_id("mobile.page.journal_strip.calendar_btn");
    t.click_id("mobile.page.journal_strip.prev_btn");
    assert!(t.has_element("mobile.page.journal_strip.day.2026-10-01"));
    let day = "mobile.page.journal_strip.day.2026-10-27";
    let bounds = t.read(|v, _| v.published_a11y_tree().nodes[day].bounds);
    for phase in [ui::TouchPhase::Started, ui::TouchPhase::Ended] {
        t.headless_win
            .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                id: ui::TouchId(1),
                phase,
                position: point(
                    px(bounds.x + bounds.width * 0.5),
                    px(bounds.y + bounds.height * 0.5),
                ),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
    }
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    t.read(|v, _| {
        assert_eq!(v.state.route, MobileRoute::Journals);
        assert_eq!(v.state.selected_journal_date, "2026-10-27");
        assert!(v.state.doc_by_id("doc-trash").unwrap().trashed);
    });
    t.click_id("mobile.journals.today_card");
    t.click_id("mobile.journals.create_btn");
    assert_eq!(t.read(|v, _| v.state.route.clone()), MobileRoute::Journals);
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |v, _, cx| {
                v.state.cloud.local_write_fenced_ws_id = None;
                cx.notify();
            })
            .unwrap();
    });
    t.click_id("mobile.journals.day.2026-10-28");
    assert_eq!(
        t.read(|v, _| v.state.selected_journal_date.clone()),
        "2026-10-28"
    );
    assert_eq!(
        t.read(|v, _| v.state.active_workspace().docs().len()),
        count
    );
    t.click_id("mobile.journals.day.2026-10-27");
    t.click_id("mobile.journals.create_btn");
    let (new_route, new_title, new_date, origin) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                let id = match &v.state.route {
                    MobileRoute::Page(id) => id.clone(),
                    other => panic!("expected Page route, got {other:?}"),
                };
                let doc = v.state.doc_by_id(&id).unwrap();
                (
                    id,
                    doc.title.clone(),
                    doc.journal_date.clone(),
                    v.state
                        .active_workspace()
                        .history
                        .current()
                        .unwrap()
                        .origin
                        .clone(),
                )
            })
        })
        .unwrap();
    assert_ne!(new_route, "doc-journal");
    assert_ne!(new_route, "doc-trash");
    assert_eq!(new_title, "Journal 2026-10-27");
    assert_eq!(new_date.as_deref(), Some("2026-10-27"));
    assert_eq!(origin, Origin::Journal);
    t.read(|v, _| {
        let old = v.state.doc_by_id("doc-trash").unwrap();
        assert!(old.trashed);
        assert_eq!(old.journal_date.as_deref(), Some("2026-10-27"));
        assert_eq!(v.state.active_workspace().docs().len(), count + 1);
    });
}

#[test]
fn trashed_doc_supports_restore_ready_backlinks_two_step_delete_and_history_purge() {
    // 1. Restore clears trashed flag, hides banner, keeps backlinks `Ready` workspace-wide,
    //    and rejects late/stale delete or restore calls on non-trashed or wrong-workspace docs.
    let t1 = TestApp::launch(390, 844, Locale::En);
    t1.click_id("mobile.tab.explorer");
    t1.click_id("mobile.explorer.more_btn");
    t1.click_id("mobile.sheet.explorer_menu.trash");
    t1.click_id("mobile.explorer.doc.14:ws-mobile-rustdoc-trash");
    t1.click_id("mobile.page.trash_restore_btn.14:ws-mobile-rustdoc-trash");
    let (route_after_restore, still_trashed, has_banner, arch_bl_ready, arch_bl_len) = t1
        .app
        .update(|cx| {
            t1.window_handle.update(cx, |v, window, _| {
                let bl = v.state.backlinks_for("doc-arch");
                assert!(!v.state.restore_doc_scoped("ws-mobile-rust", "doc-trash"));
                assert!(!v.state.delete_doc_permanently_scoped(
                    "ws-mobile-rust",
                    "doc-trash",
                    500.0
                ));
                assert!(
                    !v.state
                        .delete_doc_permanently_scoped("ws-personal", "doc-trash", 500.0)
                );
                (
                    v.state.route.clone(),
                    v.state.doc_by_id("doc-trash").unwrap().trashed,
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("mobile.page.trash_banner"),
                    bl.completeness == affine_client::BacklinkCompleteness::Ready,
                    bl.items.len(),
                )
            })
        })
        .unwrap();
    assert_eq!(route_after_restore, MobileRoute::Page("doc-trash".into()));
    assert!(!still_trashed);
    assert!(!has_banner);
    assert!(
        arch_bl_ready,
        "restoring trashed doc must sync link_graph clock so backlinks stay Ready"
    );
    assert_eq!(arch_bl_len, 2);

    // 2. Delete permanently requires two-step confirmation; Cancel preserves doc; Confirm purges
    //    all history entries pointing to `doc-trash` (`Home -> doc-trash -> doc-arch -> doc-trash`).
    let t2 = TestApp::launch(390, 844, Locale::En);
    t2.app
        .update(|cx| {
            t2.window_handle.update(cx, |v, _, cx| {
                v.state
                    .open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
                v.state
                    .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                v.state
                    .open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
                cx.notify();
            })
        })
        .unwrap();
    t2.platform.run_until_parked();
    t2.headless_win.request_frame();

    // First click opens confirmation sheet without deleting.
    t2.click_id("mobile.page.trash_delete_btn.14:ws-mobile-rustdoc-trash");
    let (sheet_after_first, doc_still_exists) = t2
        .app
        .update(|cx| {
            t2.window_handle.update(cx, |v, _, _| {
                (
                    v.state.active_sheet,
                    v.state.doc_by_id("doc-trash").is_some(),
                )
            })
        })
        .unwrap();
    assert_eq!(sheet_after_first, MobileSheet::ConfirmDeleteDoc);
    assert!(doc_still_exists, "first click must NOT delete immediately");
    let has_done_btn = t2
        .app
        .update(|cx| {
            t2.window_handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("mobile.sheet.done_btn")
            })
        })
        .unwrap();
    assert!(
        !has_done_btn,
        "ConfirmDeleteDoc sheet must not render ambiguous top-right Done button"
    );

    // Cancel closes sheet and keeps doc intact.
    t2.click_id("app.sheet.delete_cancel.14:ws-mobile-rustdoc-trash");
    let (sheet_after_cancel, doc_after_cancel) = t2
        .app
        .update(|cx| {
            t2.window_handle.update(cx, |v, _, _| {
                (
                    v.state.active_sheet,
                    v.state.doc_by_id("doc-trash").is_some(),
                )
            })
        })
        .unwrap();
    assert_eq!(sheet_after_cancel, MobileSheet::None);
    assert!(doc_after_cancel);

    // Reopen and confirm delete -> doc removed, lands on `doc-arch`, one Back goes straight to `Home`.
    t2.click_id("mobile.page.trash_delete_btn.14:ws-mobile-rustdoc-trash");
    t2.click_id("app.sheet.delete_confirm.14:ws-mobile-rustdoc-trash");
    let (route_after_del, doc_exists) = t2
        .app
        .update(|cx| {
            t2.window_handle.update(cx, |v, _, _| {
                (
                    v.state.route.clone(),
                    v.state.doc_by_id("doc-trash").is_some(),
                )
            })
        })
        .unwrap();
    assert_eq!(route_after_del, MobileRoute::Page("doc-arch".into()));
    assert!(!doc_exists);

    t2.click_id("mobile.page.back_btn");
    let route_after_back = t2
        .app
        .update(|cx| t2.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(
        route_after_back,
        MobileRoute::Home,
        "Back after permanent delete must skip purged ghost entries and reach Home"
    );
}

#[test]
fn explorer_scrolls_30_docs_keeps_tabbar_fixed_and_opens_30th_doc() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                for i in 1..=30 {
                    v.state.active_workspace_mut().docs_mut().push(
                        affine_mobile::MobileDocRecord {
                            id: format!("doc-bulk-{i}"),
                            title: format!("Bulk Document {i}"),
                            body_preview: format!("Preview {i}"),
                            tags: Vec::new(),
                            updated_date_ms: Some(1_764_000_000 + (31 - i) as i64),
                            updated_at_ms: 1_764_000_000 + (31 - i) as i64,
                            is_favorite: false,
                            trashed: false,
                            journal_date: None,
                            primary_mode: affine_mobile::state::DocMode::Page,
                            clock: 1,
                            outgoing_edges: Vec::new(),
                            blocks: Vec::new(),
                        },
                    );
                }
                v.state.switch_tab(affine_mobile::MobileTab::Explorer, 0.0);
                cx.notify();
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();

    let tabbar_before = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                window.frame_snapshot().elements["mobile.tabbar"].bounds
            })
        })
        .unwrap();

    // Dispatch real scroll-wheel events to scroll to the bottom of the 30-doc list.
    for _ in 0..8 {
        t.headless_win
            .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                position: point(px(195.0), px(400.0)),
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-300.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                ..Default::default()
            }));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
    }

    let doc30_id = "mobile.explorer.doc.14:ws-mobile-rustdoc-bulk-30";
    let (tabbar_after, snap_bounds, a11y_bounds) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, _| {
                let snap = window.frame_snapshot();
                let tb = snap.elements["mobile.tabbar"].bounds;
                let element = snap
                    .elements
                    .get(doc30_id)
                    .expect("30th doc must be visible in FrameSnapshot after scrolling");
                let rect = element.bounds;
                let clip = element.content_mask;
                let x = rect.x.max(clip.x);
                let y = rect.y.max(clip.y);
                let sb = (
                    x,
                    y,
                    rect.right().min(clip.right()) - x,
                    rect.bottom().min(clip.bottom()) - y,
                );
                let ab = v
                    .published_a11y_tree()
                    .nodes
                    .get(doc30_id)
                    .expect("30th doc must be published in AccessibilityTree after scrolling")
                    .bounds;
                (tb, sb, ab)
            })
        })
        .unwrap();

    assert!((tabbar_after.y - tabbar_before.y).abs() <= 0.5);
    let drift = (snap_bounds.0 - a11y_bounds.x)
        .abs()
        .max((snap_bounds.1 - a11y_bounds.y).abs())
        .max((snap_bounds.2 - a11y_bounds.width).abs())
        .max((snap_bounds.3 - a11y_bounds.height).abs());
    assert!(drift <= 1.0, "30th doc a11y drift {drift:.2}px");

    t.click_id(doc30_id);
    let route = t
        .app
        .update(|cx| t.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(route, MobileRoute::Page("doc-bulk-30".into()));
}

#[test]
fn touch_swipe_scrolls_30_docs_without_accidental_click_and_back_restores_scroll() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.state.active_workspace_mut().docs_mut().clear();
                for i in 1..=30 {
                    v.state.active_workspace_mut().docs_mut().push(
                        affine_mobile::MobileDocRecord {
                            id: format!("doc-bulk-{i}"),
                            title: format!("Bulk Document {i}"),
                            body_preview: format!("Preview {i}"),
                            tags: Vec::new(),
                            updated_date_ms: Some(1_764_000_000 + (31 - i) as i64),
                            updated_at_ms: 1_764_000_000 + (31 - i) as i64,
                            is_favorite: false,
                            trashed: false,
                            journal_date: None,
                            primary_mode: affine_mobile::state::DocMode::Page,
                            clock: 1,
                            outgoing_edges: Vec::new(),
                            blocks: Vec::new(),
                        },
                    );
                }
                v.state.switch_tab(affine_mobile::MobileTab::Explorer, 0.0);
                cx.notify();
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();

    let tabbar_before = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                window.frame_snapshot().elements["mobile.tabbar"].bounds
            })
        })
        .unwrap();

    // Pan over the cards to the end of the document grid.
    for swipe in 0..6u64 {
        let touch_id = ui::TouchId(swipe + 1);
        t.headless_win
            .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                id: touch_id,
                phase: ui::TouchPhase::Started,
                position: point(px(100.0), px(600.0)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
        for step in 1..=8 {
            let y = 600.0 - (step as f32) * 55.0;
            t.headless_win
                .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                    id: touch_id,
                    phase: ui::TouchPhase::Moved,
                    position: point(px(100.0), px(y)),
                    predicted_position: None,
                    force: None,
                    timestamp_ms: None,
                }));
        }
        t.headless_win
            .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                id: touch_id,
                phase: ui::TouchPhase::Ended,
                position: point(px(100.0), px(160.0)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
    }

    let doc30_id = format!(
        "mobile.explorer.doc.{}",
        affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "doc-bulk-30")
    );
    let (route_after_swipe, scroll_after_swipe, tabbar_after, doc30_bounds) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, _| {
                let snap = window.frame_snapshot();
                (
                    v.state.route.clone(),
                    v.state.explorer_scroll_y,
                    snap.elements["mobile.tabbar"].bounds,
                    snap.elements
                        .get(&doc30_id)
                        .expect("30th doc must be visible after touch swipe")
                        .bounds,
                )
            })
        })
        .unwrap();
    assert_eq!(
        route_after_swipe,
        MobileRoute::Explorer,
        "touch swipe must never accidentally open an intermediate document"
    );
    assert!(
        scroll_after_swipe > 600.0,
        "expected scroll_y > 600 after swipes, got {scroll_after_swipe}"
    );
    assert!((tabbar_after.y - tabbar_before.y).abs() <= 0.5);

    // Tap the 30th document via native Touch Started -> Ended.
    let tap_pos = point(
        px(doc30_bounds.x + doc30_bounds.width * 0.5),
        px(doc30_bounds.y + doc30_bounds.height * 0.5),
    );
    t.headless_win
        .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
            id: ui::TouchId(99),
            phase: ui::TouchPhase::Started,
            position: tap_pos,
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
    t.headless_win
        .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
            id: ui::TouchId(99),
            phase: ui::TouchPhase::Ended,
            position: tap_pos,
            predicted_position: None,
            force: None,
            timestamp_ms: None,
        }));
    t.platform.run_until_parked();
    t.headless_win.request_frame();

    let route_after_tap = t
        .app
        .update(|cx| t.window_handle.update(cx, |v, _, _| v.state.route.clone()))
        .unwrap();
    assert_eq!(route_after_tap, MobileRoute::Page("doc-bulk-30".into()));

    // Pressing Back must restore the exact saved Explorer scroll position.
    t.click_id("mobile.page.back_btn");
    let (route_after_back, restored_scroll) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                (v.state.route.clone(), v.state.explorer_scroll_y)
            })
        })
        .unwrap();
    assert_eq!(route_after_back, MobileRoute::Explorer);
    assert!(
        (restored_scroll - scroll_after_swipe).abs() <= 1.0,
        "expected restored scroll {scroll_after_swipe}, got {restored_scroll}"
    );
}

#[test]
fn mouse_drag_off_list_and_hover_does_not_scroll_or_open_doc() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                for i in 1..=30 {
                    v.state.active_workspace_mut().docs_mut().push(
                        affine_mobile::MobileDocRecord {
                            id: format!("doc-bulk-{i}"),
                            title: format!("Bulk Document {i}"),
                            body_preview: format!("Preview {i}"),
                            tags: Vec::new(),
                            updated_date_ms: Some(1_764_000_000 + (31 - i) as i64),
                            updated_at_ms: 1_764_000_000 + (31 - i) as i64,
                            is_favorite: false,
                            trashed: false,
                            journal_date: None,
                            primary_mode: affine_mobile::state::DocMode::Page,
                            clock: 1,
                            outgoing_edges: Vec::new(),
                            blocks: Vec::new(),
                        },
                    );
                }
                v.state.switch_tab(affine_mobile::MobileTab::Explorer, 0.0);
                cx.notify();
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();

    // Press mouse on a list row, drag onto the bottom TabBar, release on TabBar, then hover back across list.
    t.headless_win
        .dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: ui::MouseButton::Left,
            position: point(px(195.0), px(450.0)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
    t.headless_win
        .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(px(195.0), px(810.0)),
            pressed_button: Some(ui::MouseButton::Left),
            modifiers: ui::Modifiers::default(),
        }));
    t.headless_win
        .dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: ui::MouseButton::Left,
            position: point(px(195.0), px(810.0)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
        }));
    for y in [700.0_f32, 550.0, 400.0, 250.0] {
        t.headless_win
            .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
                position: point(px(195.0), px(y)),
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
    }
    t.platform.run_until_parked();
    t.headless_win.request_frame();

    let (route, scroll_y) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, _| {
                (v.state.route.clone(), v.state.explorer_scroll_y)
            })
        })
        .unwrap();
    assert_eq!(route, MobileRoute::Explorer);
    assert_eq!(
        scroll_y, 0.0,
        "mouse drag off-list and subsequent unpressed hover must not scroll Explorer"
    );
}

#[test]
fn doc_actions_view_switch_default_mode_and_header_readonly_toggle_drive_the_editor() {
    use affine_mobile::state::DocMode;
    use playground::PlaygroundMode;

    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    let editor = |t: &TestApp| {
        t.read(|v, cx| {
            let pv = v.page_editor().expect("editor").read(cx);
            (pv.mode(), pv.page_readonly())
        })
    };
    assert_eq!(editor(&t), (PlaygroundMode::Page, false));
    assert!(t.has_element("mobile.page.readonly_toggle"));

    // Header toggle: Editing -> Read-only -> Editing.
    for readonly in [true, false] {
        t.click_id("mobile.page.readonly_toggle");
        assert_eq!(editor(&t), (PlaygroundMode::Page, readonly));
    }

    // `EditorModeSwitch` changes the view only and closes the menu.
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.mode.edgeless");
    assert_eq!(editor(&t).0, PlaygroundMode::Edgeless);
    let (sheet, primary) = t.read(|v, _| {
        (
            v.state.active_sheet,
            v.state.doc_by_id("doc-arch").unwrap().primary_mode,
        )
    });
    assert_eq!((sheet, primary), (MobileSheet::None, DocMode::Page));
    assert!(
        !t.has_element("mobile.page.readonly_toggle"),
        "Edgeless stays read-only on mobile"
    );

    // `Default to Edgeless mode` then `Default to Page mode` set the primary and view modes.
    for (mode, view) in [
        (DocMode::Edgeless, PlaygroundMode::Edgeless),
        (DocMode::Page, PlaygroundMode::Page),
    ] {
        t.click_id("mobile.page.more_btn");
        t.click_id("mobile.sheet.doc_action.default_mode");
        let primary = t.read(|v, _| v.state.doc_by_id("doc-arch").unwrap().primary_mode);
        assert_eq!((primary, editor(&t).0), (mode, view));
    }
}

#[test]
fn toc_sheet_refreshes_headings_after_an_edit_and_reveals_the_tapped_heading() {
    use blocksuite_playground_doc::schema::ParagraphType;

    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    add_headings(
        &t,
        [
            (
                "toc-h1".to_string(),
                ParagraphType::H1,
                "Overview".to_string(),
            ),
            (
                "toc-h2".to_string(),
                ParagraphType::H2,
                "Gestures".to_string(),
            ),
        ],
    );

    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.toc");
    let toc = t.read(|v, _| {
        v.state
            .page_session
            .toc
            .iter()
            .map(|e| (e.level, e.text.clone()))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        toc,
        [
            (0, "Mobile Shell & Breadcrumb Spec".to_string()),
            (1, "Overview".to_string()),
            (2, "Gestures".to_string()),
        ]
    );
    assert!(t.has_element("mobile.sheet.toc.2"));

    add_headings(
        &t,
        [("toc-h3".into(), ParagraphType::H3, "Appendix".into())],
    );
    assert!(t.has_element("mobile.sheet.toc.3"));
    assert_eq!(
        t.read(|v, _| v.published_a11y_tree().nodes["mobile.sheet.toc.3"]
            .name
            .clone()),
        "Appendix"
    );

    t.click_id("mobile.sheet.toc.2");
    let (sheet, active) = t.read(|v, cx| {
        let pv = v.page_editor().expect("editor").read(cx);
        (
            v.state.active_sheet,
            pv.active_outline_heading().map(str::to_string),
        )
    });
    assert_eq!(sheet, MobileSheet::None);
    assert_eq!(active.as_deref(), Some("toc-h2"));
}

#[test]
fn journal_conflicts_open_a_same_day_journal_and_remove_its_journal_mark() {
    let t = launch_on_journal_with_twin();

    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.journal_conflicts");
    for id in ["doc-journal", "doc-journal-twin"] {
        assert!(t.has_element(&format!("mobile.sheet.journal_conflict.doc.{id}")));
    }
    t.click_id("mobile.sheet.journal_conflict.doc.doc-journal-twin");
    let route = t.read(|v, _| v.state.route.clone());
    assert_eq!(route, MobileRoute::Page("doc-journal-twin".into()));

    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.journal_conflicts");
    t.click_id("mobile.sheet.journal_conflict.edit.doc-journal");
    t.click_id("mobile.sheet.journal_conflict.remove_mark");
    let (journal, twin, sheet) = t.read(|v, _| {
        (
            v.state
                .doc_by_id("doc-journal")
                .unwrap()
                .journal_date
                .clone(),
            v.state
                .doc_by_id("doc-journal-twin")
                .unwrap()
                .journal_date
                .clone(),
            v.state.active_sheet,
        )
    });
    assert_eq!(journal, None);
    assert_eq!(twin.as_deref(), Some("2026-11-25"));
    assert_eq!(sheet, MobileSheet::None);
    t.click_id("mobile.page.more_btn");
    assert!(
        !t.has_element("mobile.sheet.doc_action.journal_conflicts"),
        "one journal left for the day"
    );
}

/// Append headings `(block id, level, text)` to `doc-arch` in the embedded editor.
fn add_headings(
    t: &TestApp,
    headings: impl IntoIterator<
        Item = (
            String,
            blocksuite_playground_doc::schema::ParagraphType,
            String,
        ),
    >,
) {
    use blocksuite_playground_doc::schema::BlockSpec;
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("editor").clone();
                editor.update(cx, |pv, cx| {
                    pv.edit_document(cx, |doc| {
                        let page = doc.workspace.page_mut("doc-arch").expect("page");
                        for (id, kind, text) in headings {
                            let spec = BlockSpec::Paragraph {
                                paragraph_type: kind,
                                text,
                            };
                            page.add_block(id, spec, Some("note-root"), None, 1)
                                .expect("add heading");
                        }
                    });
                });
            })
        })
        .unwrap();
}

/// The shell on `doc-journal` with a second untrashed journal of the same date.
fn launch_on_journal_with_twin() -> TestApp {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    let mut twin = ws.doc("doc-journal").expect("journal").clone();
    twin.id = "doc-journal-twin".into();
    twin.title = "Journal twin".into();
    ws.docs_mut().push(twin);
    let t = TestApp::launch_with_state(390, 844, state);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.state
                    .open_doc("doc-journal", Origin::Direct(DirectKind::AllDocs));
                cx.notify();
            })
        })
        .unwrap();
    t
}

#[test]
fn toc_sheet_virtualizes_rows_and_reveals_them_by_click_or_accessibility() {
    use blocksuite_playground_doc::schema::ParagraphType;

    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    add_headings(
        &t,
        (1..=32).map(|i| {
            (
                format!("toc-{i}"),
                ParagraphType::H2,
                format!("Section {i}"),
            )
        }),
    );
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.toc");
    let last = "mobile.sheet.toc.32";
    let visible = |t: &TestApp| {
        t.headless_win.request_frame();
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let panel = snap.elements["mobile.sheet.panel"].bounds;
                    snap.elements.get(last).is_some_and(|row| {
                        row.bounds.y >= panel.y
                            && row.bounds.y + row.bounds.height <= panel.y + panel.height
                    })
                })
            })
            .unwrap()
    };
    assert!(
        !t.has_element(last),
        "screen readers can reach unmounted rows"
    );
    t.read(|v, _| {
        let tree = v.published_a11y_tree();
        let expected: Vec<_> = (0..=32).map(|i| format!("mobile.sheet.toc.{i}")).collect();
        let children: Vec<_> = tree.nodes["app.sheet.dialog"]
            .children
            .iter()
            .filter(|id| id.starts_with("mobile.sheet.toc."))
            .cloned()
            .collect();
        assert_eq!(children, expected);
        assert_eq!(tree.nodes[last].name, "Section 32");
    });
    assert_eq!(t.read(|v, _| v.state.sheet_extent.content), 33.0 * 44.0);

    let mut scrolls = Vec::new();
    for _ in 0..12 {
        t.headless_win
            .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                position: point(px(195.0), px(700.0)),
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-300.0))),
                modifiers: ui::Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                ..Default::default()
            }));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
        scrolls.push(t.read(|v, _| v.state.sheet_scroll_y));
    }
    let max = t.read(|v, _| v.state.sheet_extent.max_scroll());
    assert!(max > 360.0, "the scroll range follows the content: {max}");
    assert_eq!(scrolls.last().copied(), Some(max), "{scrolls:?}");
    assert!(visible(&t), "the last heading scrolls into the sheet");

    let assert_revealed = |t: &TestApp| {
        t.read(|v, cx| {
            let pv = v.page_editor().expect("editor").read(cx);
            assert_eq!(v.state.active_sheet, MobileSheet::None);
            assert_eq!(pv.active_outline_heading(), Some("toc-32"));
        });
    };
    t.click_id_with_advance(last, 0);
    assert_revealed(&t);
    assert_eq!(t.read(|v, _| v.state.page_session.toc.len()), 33);
    t.platform.advance_clock(Duration::from_millis(400));
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    assert_eq!(t.read(|v, _| v.state.page_session.toc.capacity()), 0);

    let open_toc = || {
        t.click_id("mobile.page.more_btn");
        t.click_id("mobile.sheet.doc_action.toc");
        assert!(!t.has_element(last));
    };
    let action = |action| {
        let handled = t
            .app
            .update(|cx| {
                t.window_handle
                    .update(cx, |v, _, cx| v.perform_a11y_action(last, action, cx))
            })
            .unwrap();
        assert!(handled);
        t.platform.run_until_parked();
        t.headless_win.request_frame();
    };
    open_toc();
    action(MobileA11yAction::Focus);
    assert!(visible(&t), "focus reveals the offscreen semantic row");
    t.read(|v, _| {
        let node = &v.published_a11y_tree().nodes[last];
        assert!(node.focused);
        assert_eq!(node.bounds.height, 44.0);
    });
    t.click_id("mobile.sheet.done_btn");

    open_toc();
    action(MobileA11yAction::Activate);
    assert_revealed(&t);
}

#[test]
fn published_mode_switch_bounds_and_touch_targets_match_in_all_locales() {
    for (locale, labels) in [
        (Locale::En, ["Page", "Edgeless"]),
        (Locale::ZhHans, ["页面", "无界"]),
        (Locale::Ar, ["صفحة", "بدون حواف"]),
    ] {
        let t = TestApp::launch(390, 844, locale);
        t.click_id("mobile.home.doc.doc-arch");
        t.click_id("mobile.page.more_btn");
        let [page, edgeless] = t
            .app
            .update(|cx| {
                t.window_handle.update(cx, |v, window, _| {
                    let tree = v.published_a11y_tree();
                    let frame = window.frame_snapshot();
                    [
                        "mobile.sheet.doc_action.mode.page",
                        "mobile.sheet.doc_action.mode.edgeless",
                    ]
                    .map(|id| {
                        let b = tree.nodes[id].bounds;
                        let visual = frame.elements[id].bounds;
                        assert_eq!(
                            (b.x, b.y, b.width, b.height),
                            (visual.x, visual.y, visual.width, visual.height),
                            "{locale:?} {id}"
                        );
                        assert!(b.width >= 44.0 && b.height >= 44.0);
                        (b, tree.nodes[id].name.clone())
                    })
                })
            })
            .unwrap();
        assert_eq!([page.1.as_str(), edgeless.1.as_str()], labels);
        assert_eq!(page.0.y, edgeless.0.y);
        let (left, right) = if locale == Locale::Ar {
            (edgeless.0, page.0)
        } else {
            (page.0, edgeless.0)
        };
        assert!((left.x + left.width - right.x).abs() < 0.01);
        let seam_edge = if locale == Locale::Ar {
            edgeless.0.x + edgeless.0.width - 0.5
        } else {
            edgeless.0.x + 0.5
        };
        t.headless_win
            .simulate_click(point(px(seam_edge), px(edgeless.0.y + 2.0)));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
        t.read(|v, cx| {
            assert_eq!(v.state.active_sheet, MobileSheet::None);
            assert_eq!(
                v.page_editor().unwrap().read(cx).mode(),
                playground::PlaygroundMode::Edgeless
            );
        });
    }
}

fn sheet_scroll(t: &TestApp, position: ui::Point<ui::Pixels>, dy: f32) {
    t.headless_win
        .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
            position,
            delta: ui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
            modifiers: ui::Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            ..Default::default()
        }));
    t.platform.run_until_parked();
    t.headless_win.request_frame();
}

#[test]
fn journal_conflict_list_clamps_after_shrinking_and_keeps_edit_bounds() {
    for locale in [Locale::En, Locale::ZhHans, Locale::Ar] {
        let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        let journal = ws.doc("doc-journal").unwrap().clone();
        ws.docs_mut().extend((1..32).map(|i| {
            let mut copy = journal.clone();
            copy.id = format!("duplicate-{i}");
            copy.title = format!("Duplicate {i}");
            copy
        }));
        state.open_doc("doc-journal", Origin::Direct(DirectKind::AllDocs));
        let t = TestApp::launch_with_state(390, 844, state);
        t.click_id("mobile.page.more_btn");
        t.click_id("mobile.sheet.doc_action.journal_conflicts");

        let edit_id = "mobile.sheet.journal_conflict.edit.doc-journal";
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, window, _| {
                    let measured = window.frame_snapshot().elements[edit_id].bounds;
                    let published = v.published_a11y_tree().nodes[edit_id].bounds;
                    assert_eq!(
                        (published.x, published.y, published.width, published.height),
                        (measured.x, measured.y, measured.width, measured.height),
                        "{locale:?}"
                    );
                    assert!(published.width >= 44.0 && published.height >= 44.0);
                    if locale == Locale::Ar {
                        assert!(published.x < 45.0);
                    } else {
                        assert!(published.x > 300.0);
                    }
                })
            })
            .unwrap();

        sheet_scroll(&t, point(px(195.0), px(700.0)), -3000.0);
        let extent_and_offset = || t.read(|v, _| (v.state.sheet_extent, v.state.sheet_scroll_y));
        let (before, old_offset) = extent_and_offset();
        assert_eq!(before.max_scroll(), old_offset);
        assert!(old_offset > 500.0);

        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, _, cx| {
                    v.state.active_workspace_mut().docs_mut().retain(|doc| {
                        doc.id
                            .strip_prefix("duplicate-")
                            .and_then(|i| i.parse::<usize>().ok())
                            .is_none_or(|i| i < 16)
                    });
                    cx.notify();
                })
            })
            .unwrap();
        t.headless_win.request_frame();
        let (after, offset) = extent_and_offset();
        assert!(after.max_scroll() < old_offset);
        assert_eq!(offset, after.max_scroll(), "{locale:?}");

        t.platform.run_until_parked();
        t.headless_win.request_frame();
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    let last = elements["mobile.sheet.journal_conflict.doc.duplicate-15"].bounds;
                    let viewport = elements["mobile.sheet.scroll_viewport"].bounds;
                    assert!(
                        last.y >= viewport.y
                            && last.y + last.height <= viewport.y + viewport.height
                    );
                })
            })
            .unwrap();
        assert_eq!(extent_and_offset().1, offset);
    }
}

#[test]
fn compact_landscape_delete_confirmation_scrolls_the_full_button_into_view() {
    for locale in [Locale::En, Locale::ZhHans, Locale::Ar] {
        let t = TestApp::launch(640, 204, locale);
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, _, cx| {
                    let now = v.clock_ms(cx);
                    let ws_id = v.state.active_workspace_id().to_owned();
                    assert!(
                        v.state
                            .request_delete_doc_scoped(&ws_id, "doc-trash", None, now)
                    );
                    cx.notify();
                })
            })
            .unwrap();
        t.platform.advance_clock(Duration::from_millis(400));
        t.platform.run_until_parked();
        t.headless_win.request_frame();

        let bounds = || {
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |_, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        (
                            elements["mobile.sheet.scroll_viewport"].bounds,
                            elements["app.sheet.delete_confirm.14:ws-mobile-rustdoc-trash"].bounds,
                        )
                    })
                })
                .unwrap()
        };
        let (viewport, before) = bounds();
        assert!(before.y + before.height > viewport.y + viewport.height);
        sheet_scroll(&t, point(px(320.0), px(viewport.y + 10.0)), -300.0);
        let (viewport, after) = bounds();
        assert!(after.height >= 44.0);
        assert!(after.y >= viewport.y && after.y + after.height <= viewport.y + viewport.height);
    }
}

#[test]
fn journal_conflict_move_to_trash_writes_only_after_confirmation() {
    let t = launch_on_journal_with_twin();
    let trashed =
        |t: &TestApp| t.read(|v, _| v.state.doc_by_id("doc-journal-twin").unwrap().trashed);
    let open_confirm = |t: &TestApp| {
        t.click_id("mobile.page.more_btn");
        t.click_id("mobile.sheet.doc_action.journal_conflicts");
        t.click_id("mobile.sheet.journal_conflict.edit.doc-journal-twin");
        t.click_id("mobile.sheet.journal_conflict.trash");
        assert_eq!(
            t.read(|v, _| v.state.active_sheet),
            MobileSheet::ConfirmTrashDoc
        );
        assert!(!trashed(t), "opening the confirmation writes nothing");
    };

    open_confirm(&t);
    t.click_id("app.sheet.trash_cancel.");
    assert_eq!(t.read(|v, _| v.state.active_sheet), MobileSheet::None);
    assert!(!trashed(&t), "Cancel writes nothing");

    // The accessibility action shares the confirmation: it writes nothing until confirmed.
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.journal_conflicts");
    t.click_id("mobile.sheet.journal_conflict.edit.doc-journal-twin");
    let a11y = |t: &TestApp, id: &str| {
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, _, cx| {
                    v.perform_a11y_action(id, MobileA11yAction::Activate, cx)
                })
            })
            .unwrap()
    };
    assert!(a11y(&t, "mobile.sheet.journal_conflict.trash"));
    assert_eq!(
        t.read(|v, _| v.state.active_sheet),
        MobileSheet::ConfirmTrashDoc
    );
    assert!(
        !trashed(&t),
        "the accessibility action opens the confirmation only"
    );
    t.headless_win.request_frame();
    let confirm_id = format!(
        "app.sheet.trash_confirm.{}",
        affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "doc-journal-twin")
    );
    assert!(a11y(&t, &confirm_id));
    let (twin, journal, route) = t.read(|v, _| {
        (
            v.state.doc_by_id("doc-journal-twin").unwrap().trashed,
            v.state.doc_by_id("doc-journal").unwrap().trashed,
            v.state.route.clone(),
        )
    });
    assert!(twin && !journal, "only the target journal moves to trash");
    assert_eq!(route, MobileRoute::Page("doc-journal".into()));
}

#[test]
fn journals_tab_publishes_conflict_row_and_opens_a_same_day_journal() {
    let t = launch_on_journal_with_twin();
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.state.switch_tab(affine_mobile::MobileTab::Journals, 0.0);
                cx.notify();
            })
        })
        .unwrap();
    let conflict_id = "mobile.journals.conflicts_btn";
    let published = || t.read(|v, _| v.published_a11y_tree().nodes.contains_key(conflict_id));
    assert!(t.has_element(conflict_id));
    assert!(published());
    t.click_id(conflict_id);
    assert_eq!(
        t.read(|v, _| v.state.active_sheet),
        MobileSheet::JournalConflicts
    );
    for id in ["doc-journal", "doc-journal-twin"] {
        assert!(t.has_element(&format!("mobile.sheet.journal_conflict.doc.{id}")));
    }
    t.click_id("mobile.sheet.journal_conflict.doc.doc-journal-twin");
    let route = t.read(|v, _| v.state.route.clone());
    assert_eq!(route, MobileRoute::Page("doc-journal-twin".into()));

    t.click_id("mobile.page.back_btn");
    t.click_id("mobile.journals.day.2026-11-24");
    assert!(
        !t.has_element(conflict_id) && !published(),
        "a date with one journal or none has no conflict row"
    );
}

#[test]
fn editor_gates_follow_the_readonly_toggle_and_the_edgeless_editing_flag() {
    use playground::PlaygroundMode;

    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    // `(page, database, edgeless)` read-only gates of the embedded editor.
    let gates = |t: &TestApp| {
        t.read(|v, cx| {
            let pv = v.page_editor().expect("editor").read(cx);
            (
                pv.page_readonly(),
                pv.database_readonly(),
                pv.edgeless_readonly(),
            )
        })
    };
    assert_eq!(
        gates(&t),
        (false, false, true),
        "an editable doc unlocks Database"
    );
    t.click_id("mobile.page.readonly_toggle");
    assert_eq!(gates(&t), (true, true, true));
    t.click_id("mobile.page.readonly_toggle");

    t.click_id("mobile.page.back_btn");
    t.click_id("mobile.home.settings_btn");
    t.click_id("mobile.settings.row.experimental");
    assert_eq!(
        t.read(|v, _| v.state.active_sheet),
        MobileSheet::Experimental
    );
    t.click_id("mobile.sheet.experimental.enable_mobile_edgeless_editing");
    let (enabled, checked) = t.read(|v, _| {
        (
            v.state.settings.enable_mobile_edgeless_editing,
            v.published_a11y_tree().nodes["mobile.sheet.experimental.enable_mobile_edgeless_editing"]
                .state
                .checked,
        )
    });
    assert_eq!((enabled, checked), (true, Some(true)));
    t.click_id("mobile.sheet.done_btn");
    t.click_id("mobile.settings.back_btn");

    t.click_id("mobile.home.doc.doc-arch");
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.mode.edgeless");
    let mode = t.read(|v, cx| v.page_editor().expect("editor").read(cx).mode());
    assert_eq!(mode, PlaygroundMode::Edgeless);
    assert_eq!(
        gates(&t),
        (false, false, false),
        "the flag unlocks Edgeless edits"
    );
    assert!(t.has_element("mobile.page.readonly_toggle"));
    t.click_id("mobile.page.readonly_toggle");
    assert_eq!(gates(&t), (true, true, true));
}

#[test]
fn view_info_sheet_toggles_doc_tags_and_lists_times_and_link_counts() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    ws.doc_created_ms
        .insert("doc-arch".into(), 1_763_712_000_000);
    ws.doc_mut("doc-arch").expect("doc").updated_at_ms = 1_764_072_000_000;
    let t = TestApp::launch_with_state(390, 844, state);
    t.click_id("mobile.home.doc.doc-arch");
    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.view_info");
    assert_eq!(t.read(|v, _| v.state.active_sheet), MobileSheet::DocInfo);
    let tags = |t: &TestApp| t.read(|v, _| v.state.doc_by_id("doc-arch").unwrap().tags.clone());
    for expected in [vec!["rust", "mobile", "sync"], vec!["rust", "mobile"]] {
        t.click_id("mobile.sheet.doc_info.tag.sync");
        assert_eq!(tags(&t), expected);
    }
    t.click_id("mobile.sheet.doc_info.tag.rust");
    assert_eq!(tags(&t), vec!["mobile"]);
    let result = t.read(|v, _| {
        let tree = v.published_a11y_tree();
        (
            [
                "mobile.sheet.doc_info.created",
                "mobile.sheet.doc_info.updated",
                "mobile.sheet.doc_info.backlinks",
            ]
            .map(|id| tree.nodes[id].name.clone()),
            tree.nodes
                .contains_key("mobile.sheet.doc_info.outgoing_links"),
            tree.nodes["mobile.sheet.doc_info.tag.rust"].state.checked,
            validate_accessibility_tree(tree),
        )
    });
    assert_eq!(
        result,
        (
            [
                "Created: 2025-11-21 08:00".to_string(),
                "Updated: 2025-11-25 12:00".to_string(),
                "Backlinks: 2".to_string(),
            ],
            false,
            Some(false),
            vec![],
        )
    );
}

#[test]
fn journal_strip_returns_to_today_and_opens_existing_journals_or_placeholders() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    let mut monday = ws.doc("doc-journal").expect("journal").clone();
    monday.id = "doc-journal-monday".into();
    monday.journal_date = Some("2026-11-23".into());
    ws.docs_mut().push(monday);
    let t = TestApp::launch_with_state(390, 844, state);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.state.open_doc("doc-journal", Origin::Journal);
                cx.notify();
            })
        })
        .unwrap();
    let can_back = |t: &TestApp| t.read(|v, _| v.state.active_workspace().history.can_back());
    let back_before = can_back(&t);
    assert!(!t.has_element("mobile.page.journal_strip.today_btn"));
    // The week of the strip runs from Sunday to Saturday, and its first cell reads `S`.
    assert!(t.has_element("mobile.page.journal_strip.day.2026-11-22"));
    assert!(t.has_element("mobile.page.journal_strip.day.2026-11-28"));
    assert!(!t.has_element("mobile.page.journal_strip.day.2026-11-29"));
    let first = element_bounds(&t, "mobile.page.journal_strip.day.2026-11-22").unwrap();
    let last = element_bounds(&t, "mobile.page.journal_strip.day.2026-11-28").unwrap();
    assert!(first.0 < last.0);
    let first_name = t.read(|v, _| {
        v.published_a11y_tree().nodes["mobile.page.journal_strip.day.2026-11-22"]
            .name
            .clone()
    });
    assert_eq!(first_name, "S 22, 2026-11-22");

    // Two weeks back from today's journal, `Today` returns the strip without navigating.
    t.click_id("mobile.page.journal_strip.prev_btn");
    t.click_id("mobile.page.journal_strip.prev_btn");
    assert!(t.has_element("mobile.page.journal_strip.day.2026-11-09"));
    let today_node = t.read(|v, _| {
        v.published_a11y_tree()
            .nodes
            .contains_key("mobile.page.journal_strip.today_btn")
    });
    assert!(today_node);
    t.click_id("mobile.page.journal_strip.today_btn");
    assert!(t.has_element("mobile.page.journal_strip.day.2026-11-25"));
    assert!(!t.has_element("mobile.page.journal_strip.today_btn"));
    let route = t.read(|v, _| v.state.route.clone());
    assert_eq!(route, MobileRoute::Page("doc-journal".into()));
    assert_eq!(
        can_back(&t),
        back_before,
        "returning the strip keeps the history"
    );

    t.click_id("mobile.page.journal_strip.day.2026-11-23");
    let route = t.read(|v, _| v.state.route.clone());
    assert_eq!(route, MobileRoute::Page("doc-journal-monday".into()));
    assert_eq!(
        can_back(&t),
        back_before,
        "the picked journal replaces the entry"
    );
    t.click_id("mobile.page.journal_strip.today_btn");
    let route = t.read(|v, _| v.state.route.clone());
    assert_eq!(route, MobileRoute::Page("doc-journal".into()));

    t.click_id("mobile.page.journal_strip.prev_btn");
    assert!(t.has_element("mobile.page.journal_strip.day.2026-11-16"));
    t.click_id("mobile.page.journal_strip.next_btn");
    t.click_id("mobile.page.journal_strip.day.2026-11-27");
    t.read(|v, _| {
        assert_eq!(v.state.route, MobileRoute::Journals);
        assert_eq!(v.state.selected_journal_date, "2026-11-27");
        assert!(!v.state.has_journal_on("2026-11-27"));
    });
}

fn element_bounds(t: &TestApp, id: &str) -> Option<(f32, f32, f32, f32)> {
    t.headless_win.request_frame();
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .map(|el| (el.bounds.x, el.bounds.y, el.bounds.width, el.bounds.height))
            })
        })
        .unwrap()
}

/// Report a `safe_bottom` home indicator and a `keyboard` software keyboard over the bottom
/// edge, as a native host does.
fn set_bottom_insets(t: &TestApp, safe_bottom: f32, keyboard: f32) {
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.set_insets_override(Some(WindowInsets {
                    safe_area: Edges {
                        bottom: px(safe_bottom),
                        ..Edges::default()
                    },
                    ime: Edges {
                        bottom: px(keyboard),
                        ..Edges::default()
                    },
                    ..WindowInsets::default()
                }));
                cx.notify();
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    t.platform.run_until_parked();
}

/// Click into the first body paragraph of the embedded editor.
fn click_editor_body(t: &TestApp) {
    t.headless_win.request_frame();
    let pt = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, cx| {
                let pv = v.page_editor().expect("embedded editor").read(cx);
                let (origin, canvas) = pv.canvas_rect(window);
                let geom = playground::block_flow::page_geometry(f32::from(canvas.width));
                let layout = pv.flow_layout().expect("editor layout");
                let body = layout
                    .blocks
                    .iter()
                    .find(|b| {
                        b.editable()
                            && !matches!(b.body.kind, playground::block_flow::FlowKind::Title)
                    })
                    .expect("editable body paragraph")
                    .rect();
                point(
                    px(f32::from(origin.x) + geom.column_x + body.x + 16.0),
                    px(f32::from(origin.y) + body.y + body.h * 0.5),
                )
            })
        })
        .unwrap();
    t.headless_win.simulate_click(pt);
    t.platform.run_until_parked();
    t.headless_win.request_frame();
}

fn shell_has_focus(t: &TestApp) -> bool {
    t.headless_win.request_frame();
    t.platform.run_until_parked();
    t.app
        .update(|cx| {
            t.window_handle
                .update(cx, |v, window, _| v.search_focus.is_focused(window))
        })
        .unwrap()
}

#[test]
fn page_editor_sits_above_the_tab_bar_or_places_its_toolbar_on_the_keyboard() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    set_bottom_insets(&t, 34.0, 0.0);
    click_editor_body(&t);
    let canvas_bottom = |t: &TestApp| {
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, window, cx| {
                    let (origin, size) = v.page_editor().unwrap().read(cx).canvas_rect(window);
                    f32::from(origin.y) + f32::from(size.height)
                })
            })
            .unwrap()
    };

    // With the keyboard up, the editor owns the bottom edge and positions its toolbar.
    for (keyboard, toolbar_bottom) in [
        (336.0, Some(844.0 - 336.0)),
        (291.0, Some(844.0 - 291.0)),
        (0.0, None),
    ] {
        set_bottom_insets(&t, 34.0, keyboard);
        let expected_bottom = if keyboard > 0.0 {
            844.0
        } else {
            844.0 - 34.0 - 49.0
        };
        assert_eq!(canvas_bottom(&t), expected_bottom, "keyboard {keyboard}");
        let toolbar =
            element_bounds(&t, "overlay.keyboard_toolbar").map(|(_, y, _, h)| (y + h).round());
        assert_eq!(toolbar, toolbar_bottom, "keyboard {keyboard}");
    }

    // The portrait Edgeless canvas also leaves space for the tab bar and safe area.
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                let now_ms = v.clock_ms(cx);
                v.state.set_page_view_mode(
                    "doc-arch",
                    affine_mobile::state::DocMode::Edgeless,
                    now_ms,
                );
                cx.notify();
            })
        })
        .unwrap();
    set_bottom_insets(&t, 34.0, 0.0);
    assert_eq!(canvas_bottom(&t), 844.0 - 34.0 - 49.0);
}

#[test]
fn overlay_sheets_over_a_page_take_the_editor_focus() {
    // A host opens the sheet (an accessibility action or a deep link), so no click on the
    // shell moves the focus first. `(sheet, the shell takes the focus)`
    for (sheet, shell_focus) in [
        (MobileSheet::DocActions, true),
        (MobileSheet::DocInfo, true),
        (MobileSheet::ConfirmTrashDoc, true),
        (MobileSheet::WorkspaceSelector, true),
    ] {
        let t = TestApp::launch(390, 844, Locale::En);
        t.click_id("mobile.home.doc.doc-arch");
        click_editor_body(&t);
        assert!(
            !shell_has_focus(&t),
            "the editor has the focus before {sheet:?}"
        );
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, _, cx| {
                    let now_ms = v.clock_ms(cx);
                    v.state.open_sheet_from(sheet, None, now_ms);
                    cx.notify();
                })
            })
            .unwrap();
        assert_eq!(t.read(|v, _| v.state.active_sheet), sheet);
        assert_eq!(shell_has_focus(&t), shell_focus, "{sheet:?}");
    }
}

#[test]
fn tabbar_hides_while_the_software_keyboard_is_up() {
    let t = TestApp::launch(390, 844, Locale::En);
    // `(tab, keyboard, TabBar shows)` — Search always hides the tabbar (JS search.tsx:138).
    for (tab, keyboard, shows) in [
        ("mobile.tab.home", 0.0, true),
        ("mobile.tab.home", 300.0, false),
        ("mobile.tab.explorer", 0.0, true),
        ("mobile.tab.explorer", 300.0, false),
        ("mobile.tab.journals", 0.0, true),
        ("mobile.tab.journals", 300.0, false),
        ("mobile.home.quick_search", 0.0, false),
        ("mobile.home.quick_search", 300.0, false),
    ] {
        set_bottom_insets(&t, 34.0, 0.0);
        if t.has_element("mobile.search.cancel_btn") {
            t.click_id("mobile.search.cancel_btn");
        }
        t.click_id("mobile.tab.home");
        if tab != "mobile.tab.home" {
            t.click_id(tab);
        }
        set_bottom_insets(&t, 34.0, keyboard);
        assert_eq!(t.has_element("mobile.tabbar"), shows, "{tab} {keyboard}");
        let a11y_tabbar =
            t.read(|v, _| v.published_a11y_tree().nodes.contains_key("app.nav.tabbar"));
        assert_eq!(a11y_tabbar, shows, "{tab} {keyboard}");
    }
}

/// Run `f` on the embedded page editor, then draw a frame.
fn with_page_editor<R>(
    t: &TestApp,
    f: impl FnOnce(
        &mut playground::PlaygroundView,
        &mut ui::Window,
        &mut ui::Context<playground::PlaygroundView>,
    ) -> R,
) -> R {
    let out = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, cx| {
                let editor = v.page_editor().expect("embedded editor").clone();
                editor.update(cx, |pv, cx| f(pv, window, cx))
            })
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    t.platform.run_until_parked();
    out
}

fn shows_tabbar(t: &TestApp) -> bool {
    let shown = t.has_element("mobile.tab.home");
    let published = t.read(|v, _| v.published_a11y_tree().nodes.contains_key("app.nav.tabbar"));
    assert_eq!(
        shown, published,
        "the accessibility tree follows the drawn tab bar"
    );
    shown
}

#[test]
fn tabbar_stays_hidden_while_the_keyboard_toolbar_or_its_panel_holds_the_bottom_edge() {
    let bottom = |t: &TestApp, id: &str| element_bounds(t, id).map(|(_, y, _, h)| (y + h).round());
    let wants_keyboard = |t: &TestApp| with_page_editor(t, |pv, _, _| pv.wants_software_keyboard());
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    set_bottom_insets(&t, 34.0, 0.0);
    assert!(shows_tabbar(&t));
    click_editor_body(&t);
    set_bottom_insets(&t, 34.0, 300.0);
    assert!(!shows_tabbar(&t));

    // `+` replaces the keyboard with its panel, which docks on the bottom edge.
    t.click_id("overlay.keyboard_toolbar.more_panel");
    set_bottom_insets(&t, 34.0, 0.0);
    assert!(!wants_keyboard(&t));
    assert!(!shows_tabbar(&t));
    // The editor reads the safe area from the window, which has none in a headless run.
    assert_eq!(bottom(&t, "overlay.keyboard_toolbar.panel"), Some(844.0));

    // A tap in the text closes the panel and asks for the keyboard again.
    click_editor_body(&t);
    assert!(!t.has_element("overlay.keyboard_toolbar.panel"));
    assert!(wants_keyboard(&t));
    assert!(!shows_tabbar(&t));

    // `Dismiss` takes the keyboard down and keeps the toolbar on the bottom edge.
    set_bottom_insets(&t, 34.0, 300.0);
    t.click_id("overlay.keyboard_toolbar.dismiss");
    set_bottom_insets(&t, 34.0, 0.0);
    assert!(!wants_keyboard(&t));
    assert!(!shows_tabbar(&t));
    assert_eq!(bottom(&t, "overlay.keyboard_toolbar"), Some(844.0));

    // A caption takes the text focus and asks for the keyboard again.
    with_page_editor(&t, |pv, window, cx| {
        pv.edit_page(cx, |page| {
            page.add_block(
                "caption-code",
                blocksuite_playground_doc::schema::BlockSpec::Code {
                    text: "let total = 1;".into(),
                    language: Some("rust".into()),
                    caption: "Total".into(),
                },
                Some("note-root"),
                Some(0),
                5_000_000,
            )
        })
        .expect("add a captioned block");
        pv.dispatch_overlay(
            playground::overlays::OverlayEvent::EditCaption {
                block_id: "caption-code".into(),
            },
            window,
            cx,
        );
    });
    assert!(t.has_element("page.caption_focus"));
    assert!(wants_keyboard(&t));
    set_bottom_insets(&t, 34.0, 300.0);
    assert!(!shows_tabbar(&t));

    // Back on Home with the keyboard down the tab bar shows again.
    set_bottom_insets(&t, 34.0, 0.0);
    t.click_id("mobile.page.back_btn");
    assert!(shows_tabbar(&t));
}

#[test]
fn tabbar_follows_the_keyboard_toolbar_in_the_same_frame_without_a_keyboard() {
    use affine_mobile::state::DocMode;

    // `(drawn, published)`: the tab bar in the frame and in the accessibility tree.
    let tabbar = |t: &TestApp| {
        let drawn = t.has_element("mobile.tab.home");
        let published = t.read(|v, _| v.published_a11y_tree().nodes.contains_key("app.nav.tabbar"));
        (drawn, published)
    };
    // A tap in the text shows the toolbar and hides the tab bar before any keyboard comes up.
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    set_bottom_insets(&t, 34.0, 0.0);
    click_editor_body(&t);
    assert!(t.has_element("overlay.keyboard_toolbar"));
    assert_eq!(tabbar(&t), (false, false), "tap in the text");

    // `(step, action, published)`: each leaves the toolbar that `Dismiss` kept on the bottom
    // edge, and the tab bar comes back in the next frame. A sheet is modal, so the
    // accessibility tree leaves out the tab bar under it.
    let clear_selection = |t: &TestApp| {
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, window, cx| {
                    let editor = v.page_editor().expect("embedded editor").clone();
                    editor.update(cx, |pv, cx| {
                        pv.dispatch_overlay(
                            playground::overlays::OverlayEvent::SetSelection(None),
                            window,
                            cx,
                        );
                    });
                })
            })
            .unwrap();
        t.platform.run_until_parked();
    };
    let read_only = |t: &TestApp| t.click_id("mobile.page.readonly_toggle");
    let doc_actions = |t: &TestApp| t.click_id("mobile.page.more_btn");
    let edgeless = |t: &TestApp| {
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, _, cx| {
                    let now_ms = v.clock_ms(cx);
                    v.state
                        .set_page_view_mode("doc-arch", DocMode::Edgeless, now_ms);
                    cx.notify();
                })
            })
            .unwrap();
        t.platform.run_until_parked();
    };
    let steps: [(&str, &dyn Fn(&TestApp), bool); 4] = [
        ("clear the selection", &clear_selection, true),
        ("read-only", &read_only, true),
        ("doc actions", &doc_actions, false),
        ("edgeless", &edgeless, true),
    ];
    for (step, action, published) in steps {
        let t = TestApp::launch(390, 844, Locale::En);
        t.click_id("mobile.home.doc.doc-arch");
        set_bottom_insets(&t, 34.0, 0.0);
        click_editor_body(&t);
        set_bottom_insets(&t, 34.0, 300.0);
        t.click_id("overlay.keyboard_toolbar.dismiss");
        set_bottom_insets(&t, 34.0, 0.0);
        assert!(t.has_element("overlay.keyboard_toolbar"), "{step}");
        assert_eq!(tabbar(&t), (false, false), "{step}: dismissed");
        action(&t);
        assert_eq!(tabbar(&t), (true, published), "{step}");
    }
}

#[test]
fn native_selection_ui_takes_the_caret_from_the_gpu_editor() {
    // `(selection UI of the host, the GPU editor draws the caret)`
    for (selection_ui, gpu_caret) in [
        (NativeSelectionUi::default(), true),
        (
            NativeSelectionUi {
                native_selection_ui: true,
                native_suppresses_gpu_caret_and_selection: false,
            },
            true,
        ),
        (
            NativeSelectionUi {
                native_selection_ui: true,
                native_suppresses_gpu_caret_and_selection: true,
            },
            false,
        ),
    ] {
        let t = TestApp::launch(390, 844, Locale::En);
        t.app
            .update(|cx| {
                t.window_handle
                    .update(cx, |v, _, _| v.set_native_selection_ui(selection_ui))
            })
            .unwrap();
        t.click_id("mobile.home.doc.doc-arch");
        click_editor_body(&t);
        assert_eq!(
            t.has_element("page.local_caret"),
            gpu_caret,
            "{selection_ui:?}"
        );
    }
}

#[test]
fn long_field_text_scrolls_to_keep_the_caret_inside_the_field() {
    const QUERY: &str = "mobile shell breadcrumb architecture sync design note";
    let t = TestApp::launch(390, 844, Locale::En);
    let key = |keystroke: &'static str| {
        t.headless_win
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(keystroke).unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
        t.platform.run_until_parked();
    };
    let type_query = || {
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, window, cx| {
                    v.replace_text_in_range(None, QUERY, window, cx);
                })
            })
            .unwrap();
        t.platform.run_until_parked();
    };

    let field = "mobile.search.input";
    let clear = "mobile.search.clear_btn";
    t.click_id("mobile.home.quick_search");
    t.click_id(field);
    {
        type_query();
        assert_eq!(QUERY.len(), 53);
        let (field_x, _, _, _) = element_bounds(&t, field).unwrap();
        let (clear_x, _, _, _) = element_bounds(&t, clear).unwrap();
        let caret_id = format!("{field}.caret");
        let caret = |t: &TestApp| element_bounds(t, &caret_id).map(|(x, _, w, _)| (x, x + w));
        let mut carets = Vec::new();
        for keys in [
            &["end"][..],
            &["left", "left"],
            &["home"],
            &["shift-right", "shift-right"],
            &["end", "shift-left"],
            &["end", "backspace"],
        ] {
            for k in keys {
                key(k);
            }
            let (start, end) = caret(&t).unwrap_or_else(|| panic!("{field} {keys:?}"));
            assert!(
                start >= field_x && end <= clear_x,
                "{field} {keys:?}: caret {start}..{end} leaves {field_x}..{clear_x}"
            );
            carets.push(start);
        }
        // `End` puts the caret at the end edge of the line. Two steps back move the caret
        // and keep the text still, and `Home` puts the caret back at the start edge.
        assert!(carets[0] > carets[2] + 100.0, "{field} {carets:?}");
        assert!(carets[0] - carets[1] > 8.0, "{field} {carets:?}");
        assert!(carets[2] - field_x < 48.0, "{field} {carets:?}");
    }
}

#[test]
fn search_ime_rects_and_touch_offsets_follow_shaped_glyphs() {
    const ARABIC: &str = "بحث عربي";
    const MIXED: &str = "AFFiNE بحث notes";
    const QUERY: &str = "mobile shell breadcrumb architecture sync design note";
    assert_eq!(QUERY.len(), 53);

    for locale in [Locale::En, Locale::Ar] {
        let t = TestApp::launch(390, 844, locale);
        t.click_id("mobile.home.quick_search");
        t.click_id("mobile.search.clear_btn");
        let field_id = "mobile.search.input";
        t.click_id(field_id);
        let field_bounds = || {
            let (x, y, w, h) = element_bounds(&t, field_id).unwrap();
            Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
        };
        let caret_id = format!("{field_id}.caret");
        let context = format!("{locale:?} {field_id}");
        let edit = |f: &dyn Fn(&mut MobileShellView, &mut ui::Window, &mut ui::Context<_>)| {
            t.app
                .update(|cx| t.window_handle.update(cx, |v, window, cx| f(v, window, cx)))
                .unwrap();
        };
        let settle = || {
            // A frame measures the text viewport and schedules a redraw if its width changes.
            for _ in 0..3 {
                t.headless_win.request_frame();
                t.platform.run_until_parked();
            }
        };
        let set_text = |text: &str| {
            edit(&|v, window, cx| {
                let len = v.text_length_utf16(window, cx).unwrap();
                v.replace_text_in_range(Some(0..len), text, window, cx);
            });
            settle();
        };
        let rect = |offset| {
            let field = field_bounds();
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |v, window, cx| {
                        v.bounds_for_range(offset..offset, field, window, cx)
                            .expect("caret rect")
                    })
                })
                .unwrap()
        };
        let agrees = |rect: Bounds<ui::Pixels>| {
            let (x, y, w, h) = element_bounds(&t, &caret_id).unwrap();
            for (expected, shown) in [
                (rect.left(), x),
                (rect.top(), y),
                (rect.size.width, w),
                (rect.size.height, h),
            ] {
                assert!(
                    (f32::from(expected) - shown).abs() <= 1.0,
                    "{context} IME {rect:?}, rendered caret ({x}, {y}, {w}, {h})"
                );
            }
            let field = field_bounds();
            assert!(
                field.contains(&point(px(x), px(y)))
                    && field.contains(&point(px(x + w), px(y + h))),
                "{context} caret ({x}, {y}, {w}, {h}) in {field:?}"
            );
            point(px(x + w / 2.0), px(y + h / 2.0))
        };
        let hit = |position| {
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |v, window, cx| {
                        v.character_index_for_point(position, window, cx)
                    })
                })
                .unwrap()
        };

        agrees(rect(0));

        let widths = ["iiii", "WWWW"].map(|text| {
            set_text(text);
            let end = rect(4);
            agrees(end);
            f32::from(end.left() - rect(0).left())
        });
        assert!(widths[1] > widths[0] + 20.0, "{context} {widths:?}");

        for (text, offsets, insert) in [
            (ARABIC, &[0, 2, 4, 8][..], Some((2, "بح!ث عربي"))),
            ("لا", &[0, 1, 2], Some((1, "ل!ا"))),
            ("سلام", &[0, 1, 2, 3, 4], Some((2, "سل!ام"))),
            (MIXED, &[0, 2, 9, 16], None),
            (
                QUERY,
                &[QUERY.len(), QUERY.len() - 5, 10, QUERY.len()],
                None,
            ),
        ] {
            set_text(text);
            let len = text.encode_utf16().count();
            for &offset in offsets {
                edit(&|v, window, cx| v.set_selected_text_range(offset..offset, window, cx));
                settle();
                let position = agrees(rect(offset));
                assert_eq!(
                    hit(position),
                    Some(offset),
                    "{context} {text:?} at {offset}"
                );
                if let Some((target, expected)) = insert
                    && offset == target
                {
                    edit(&|v, window, cx| v.set_selected_text_range(len..len, window, cx));
                    settle();
                    t.headless_win.simulate_click(position);
                    edit(&|v, window, cx| {
                        v.replace_text_in_range(None, "!", window, cx);
                        let mut adjusted = None;
                        assert_eq!(
                            v.text_for_range(0..len + 1, &mut adjusted, window, cx)
                                .as_deref(),
                            Some(expected),
                            "{context}"
                        );
                    });
                    set_text(text);
                }
            }
            if text == "لا" {
                let [start, middle, end] = [0, 1, 2].map(|offset| rect(offset).center().x);
                assert!(
                    end < middle && middle < start,
                    "{context} {start:?} {middle:?} {end:?}"
                );
                let field = field_bounds();
                edit(&|v, window, cx| {
                    for (range, left, right) in [(0..1, middle, start), (1..2, end, middle)] {
                        let span = v.bounds_for_range(range, field, window, cx).unwrap();
                        assert!((span.left() - left).abs() <= px(0.25), "{context} {span:?}");
                        assert!(
                            (span.right() - right).abs() <= px(0.25),
                            "{context} {span:?}"
                        );
                    }
                });
            }
        }

        // Ask for the empty caret rectangle in the edit that clears a scrolled line.
        let field = field_bounds();
        let before_frame = t
            .app
            .update(|cx| {
                t.window_handle.update(cx, |v, window, cx| {
                    v.replace_text_in_range(Some(0..QUERY.len()), "", window, cx);
                    v.bounds_for_range(0..0, field, window, cx).unwrap()
                })
            })
            .unwrap();
        assert_eq!(before_frame.center().y, field.center().y, "{context}");
        settle();
        let empty = rect(0);
        assert!(
            (before_frame.left() - empty.left()).abs() <= px(1.0),
            "{context}"
        );
        agrees(empty);

        // Test the edges of the text viewport, within the icon and clear button.
        set_text(ARABIC);
        edit(&|v, window, cx| v.set_selected_text_range(4..4, window, cx));
        settle();
        let scroll = t.read(|v, _| v.state.search_scroll);
        for (x, expected) in [
            (scroll.origin_x + 0.25, 8),
            (scroll.origin_x + scroll.visible_width - 0.25, 0),
        ] {
            let position = point(px(x), field_bounds().center().y);
            assert_eq!(hit(position), Some(expected), "{context} x={x}");
            t.headless_win.simulate_click(position);
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |v, window, cx| {
                        let selection = v.selected_text_range(false, window, cx).unwrap();
                        assert_eq!(selection.range, expected..expected, "{context} x={x}");
                    })
                })
                .unwrap();
        }
    }
}

#[test]
fn search_ime_underlines_are_visible_for_ltr_rtl_and_mixed_text() {
    for locale in [Locale::En, Locale::Ar] {
        let t = TestApp::launch(390, 844, locale);
        let field_id = "mobile.search.input";
        t.click_id("mobile.home.quick_search");
        t.click_id(field_id);
        let frame = || {
            for _ in 0..3 {
                t.headless_win.request_frame();
                t.platform.run_until_parked();
            }
            t.app
                .update(|cx| {
                    t.window_handle
                        .update(cx, |_, window, _| window.render_to_image().unwrap())
                })
                .unwrap()
        };
        for (text, marked, segments) in
            [("abcd", 1..3, 1), ("بحث", 0..2, 1), ("ab بحث cd", 1..4, 2)]
        {
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |v, window, cx| {
                        let len = v.text_length_utf16(window, cx).unwrap();
                        v.replace_text_in_range(Some(0..len), text, window, cx);
                    })
                })
                .unwrap();
            let plain = frame();
            let (x, y, w, h) = element_bounds(&t, "mobile.search.input.caret").unwrap();
            let accent = plain.get_pixel((x + w / 2.0) as u32, (y + h / 2.0) as u32);
            let start = text.char_indices().nth(marked.start).unwrap().0;
            let end = text.char_indices().nth(marked.end).unwrap().0;
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |v, window, cx| {
                        v.replace_and_mark_text_in_range(
                            Some(marked.clone()),
                            &text[start..end],
                            None,
                            window,
                            cx,
                        );
                        assert_eq!(v.marked_text_range(window, cx), Some(marked.clone()));
                    })
                })
                .unwrap();
            let composition = frame();
            let (x, y, w, h) = element_bounds(&t, field_id).unwrap();
            let mut visible_segments = Vec::new();
            let mut previous = None;
            for col in x as u32..(x + w) as u32 {
                let ink = (y as u32..(y + h) as u32).any(|row| {
                    composition.get_pixel(col, row) == accent && plain.get_pixel(col, row) != accent
                });
                if ink {
                    if previous == Some(col - 1) {
                        *visible_segments.last_mut().unwrap() += 1;
                    } else {
                        visible_segments.push(1);
                    }
                    previous = Some(col);
                }
            }
            assert_eq!(
                visible_segments.len(),
                segments,
                "{locale:?} {text:?}: {visible_segments:?}"
            );
            assert!(
                visible_segments.iter().all(|&width| width >= 3),
                "{locale:?} {text:?}: {visible_segments:?}"
            );
        }
    }
}

#[test]
fn search_query_drops_pasted_line_breaks_and_ignores_a_return() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.quick_search");
    t.click_id("mobile.search.input");
    for (typed, expected) in [
        ("roadmap\r\nnotes", "roadmapnotes"),
        ("\n", "roadmapnotes"),
        ("\r\n", "roadmapnotes"),
    ] {
        let query = t
            .app
            .update(|cx| {
                t.window_handle.update(cx, |v, window, cx| {
                    let len = v.text_length_utf16(window, cx).unwrap();
                    let range = if typed.trim().is_empty() {
                        len..len
                    } else {
                        0..len
                    };
                    v.replace_text_in_range(Some(range), typed, window, cx);
                    v.state.search_query.clone()
                })
            })
            .unwrap();
        assert_eq!(query, expected, "{typed:?}");
    }
}

#[test]
fn field_pointer_clicks_stop_at_extended_grapheme_boundaries() {
    for locale in [Locale::En, Locale::Ar] {
        let t = TestApp::launch(390, 844, locale);
        t.click_id("mobile.home.quick_search");
        let field_id = "mobile.search.input";
        t.click_id(field_id);
        for text in [
            "🇯🇵",
            "か\u{3099}",
            "कि",
            "가",
            "e\u{0301}",
            "👍🏽",
            "👨‍👩‍👧",
            "ب\u{064E}",
        ] {
            let len = text.encode_utf16().count();
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |v, window, cx| {
                        let previous = v.text_length_utf16(window, cx).unwrap();
                        v.replace_text_in_range(Some(0..previous), text, window, cx);
                    })
                })
                .unwrap();
            for _ in 0..3 {
                t.headless_win.request_frame();
                t.platform.run_until_parked();
            }
            let (x, y, w, h) = element_bounds(&t, field_id).unwrap();
            let field = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
            let span = t
                .app
                .update(|cx| {
                    t.window_handle.update(cx, |v, window, cx| {
                        v.bounds_for_range(0..len, field, window, cx).unwrap()
                    })
                })
                .unwrap();
            let first = f32::from(span.left()).floor() as i32 - 2;
            let last = f32::from(span.right()).ceil() as i32 + 2;
            let mut seen = [false; 2];
            for x in first..=last {
                let position = point(px(x as f32), field.center().y);
                t.headless_win.simulate_click(position);
                t.app
                    .update(|cx| {
                        t.window_handle.update(cx, |v, window, cx| {
                            let found = v.character_index_for_point(position, window, cx).unwrap();
                            let clicked = v.selected_text_range(false, window, cx).unwrap();
                            assert!(
                                found == 0 || found == len,
                                "{locale:?} {field_id} {text:?} at x={x}: {found}"
                            );
                            assert_eq!(
                                clicked.range,
                                found..found,
                                "{locale:?} {field_id} {text:?} at x={x}"
                            );
                            seen[usize::from(found == len)] = true;
                        })
                    })
                    .unwrap();
            }
            assert_eq!(seen, [true; 2], "{locale:?} {field_id} {text:?}");
        }
    }
}

#[test]
fn home_recent_favorite_and_section_controls_do_not_open_the_card() {
    let t = TestApp::launch(390, 844, Locale::En);
    let favorite = "mobile.home.star.doc-arch";
    let before = t.read(|view, _| view.state.doc_by_id("doc-arch").unwrap().is_favorite);
    t.click_id(favorite);
    assert_eq!(
        t.read(|view, _| view.state.route.clone()),
        MobileRoute::Home
    );
    assert_eq!(
        t.read(|view, _| view.state.doc_by_id("doc-arch").unwrap().is_favorite),
        !before,
    );
    t.click_id("mobile.home.section.recent");
    assert!(!t.has_element("mobile.home.doc.doc-arch"));
    t.click_id("mobile.home.section.recent");
    assert!(t.has_element("mobile.home.doc.doc-arch"));
    t.click_id("mobile.home.doc.doc-arch");
    assert!(t.has_element("mobile.tab.home"));
    t.click_id("mobile.tab.home");
    assert_eq!(
        t.read(|view, _| view.state.route.clone()),
        MobileRoute::Home
    );
}

#[test]
fn home_doc_disclosure_and_add_are_separate_a11y_actions() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.section.recent");
    let arrow = "mobile.home.fav.doc-arch.toggle";
    let action = "mobile.home.fav.doc-arch.add";
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |view, _, cx| {
                let tree = view.published_a11y_tree();
                assert_eq!(tree.nodes[arrow].state.expanded, Some(false));
                assert!(!tree.nodes.contains_key(action));
                assert!(view.perform_a11y_action(arrow, MobileA11yAction::Focus, cx));
                assert!(view.perform_a11y_action(arrow, MobileA11yAction::Activate, cx));
                assert_eq!(view.state.route, MobileRoute::Home);
            })
            .unwrap();
    });
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |view, _, cx| {
                let tree = view.published_a11y_tree();
                assert_eq!(tree.nodes[arrow].state.expanded, Some(true));
                assert_eq!(tree.nodes[action].name, "New linked doc");
                assert!(view.perform_a11y_action(action, MobileA11yAction::Focus, cx));
                assert!(view.perform_a11y_action(action, MobileA11yAction::Activate, cx));
                let child = view
                    .state
                    .page_doc_id()
                    .expect("created and opened linked doc");
                assert_eq!(
                    view.state.doc_by_id("doc-arch").unwrap().outgoing_edges[0].target_doc_id,
                    child
                );
                assert_eq!(
                    view.state
                        .active_workspace()
                        .history
                        .current()
                        .unwrap()
                        .origin,
                    Origin::Direct(DirectKind::Home)
                );
            })
            .unwrap();
    });
}

#[test]
fn home_folder_body_and_toggle_fold_its_subtree() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.section.recent");
    t.click_id("mobile.home.folder.f-eng");
    assert_eq!(
        t.read(|view, _| view.state.route.clone()),
        MobileRoute::Home
    );
    assert!(!t.has_element("mobile.home.folder.f-eng.add"));
    t.click_id("mobile.home.folder.f-eng.toggle");
    assert!(t.has_element("mobile.home.folder.f-eng.add"));
}

#[test]
fn sheet_header_drag_dismisses_or_returns_after_an_interruption() {
    use ui::TouchPhase::{Cancelled, Ended, Moved, Started};

    for interruption in [None, Some(Cancelled), Some(Started)] {
        let t = TestApp::launch(390, 844, Locale::En);
        t.click_id("mobile.home.workspace_btn");
        let (x, y, w, h) = element_bounds(&t, "mobile.sheet.grabber").unwrap();
        let panel_y = element_bounds(&t, "mobile.sheet.panel").unwrap().1;
        let panel_h = element_bounds(&t, "mobile.sheet.panel").unwrap().3;
        let start = y + h + 28.0;
        let delta = panel_h * 0.6;
        let touch = |id, phase, x, y| {
            t.headless_win
                .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                    id: ui::TouchId(id),
                    phase,
                    position: point(px(x), px(y)),
                    predicted_position: None,
                    force: None,
                    timestamp_ms: None,
                }));
            t.platform.run_until_parked();
            t.headless_win.request_frame();
        };
        let x = x + w * 0.5;
        touch(1, Started, x, start);
        touch(1, Moved, x, start + delta);
        let displaced = element_bounds(&t, "mobile.sheet.panel").unwrap().1;
        assert!(
            (displaced - panel_y - delta).abs() <= 1.0,
            "sheet moved {}",
            displaced - panel_y
        );
        if interruption == Some(Started) {
            touch(2, Started, x + 25.0, start + delta);
            touch(2, Ended, x + 25.0, start + delta);
        }
        touch(
            1,
            if interruption == Some(Cancelled) {
                Cancelled
            } else {
                Ended
            },
            x,
            start + delta,
        );
        t.platform.advance_clock(Duration::from_millis(400));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
        if interruption.is_some() {
            assert_eq!(
                t.read(|view, _| view.state.active_sheet),
                MobileSheet::WorkspaceSelector,
                "interruption: {interruption:?}"
            );
            assert!((element_bounds(&t, "mobile.sheet.panel").unwrap().1 - panel_y).abs() <= 1.0);
            t.click_id("mobile.sheet.done_btn");
        }
        assert_eq!(t.read(|view, _| view.state.active_sheet), MobileSheet::None);
        assert!(!t.has_element("mobile.sheet.panel"));
    }
}

fn recent_accessibility_action(t: &TestApp, id: &str, action: MobileA11yAction) -> bool {
    let handled = t
        .app
        .update(|cx| {
            t.window_handle
                .update(cx, |view, _, cx| view.perform_a11y_action(id, action, cx))
        })
        .unwrap();
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    handled
}

#[test]
fn recent_a11y_card_steps_open_all_five_documents_and_toggle_the_middle_star() {
    for locale in [Locale::En, Locale::Ar] {
        let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
        let template = state.active_workspace().docs()[0].clone();
        let docs = state.active_workspace_mut().docs_mut();
        docs.clear();
        docs.extend((1..=5).map(|number| {
            let mut doc = template.clone();
            doc.id = format!("ordered-{number}");
            doc.updated_at_ms = 100 - number;
            doc.is_favorite = false;
            doc
        }));
        let t = TestApp::launch_with_state(390, 844, state);
        let viewport = "mobile.home.recent.viewport";
        let mut opened = std::collections::BTreeSet::new();
        for step in 0..=3 {
            let published = t.read(|view, _| {
                view.published_a11y_tree()
                    .nodes
                    .keys()
                    .filter_map(|id| id.strip_prefix("mobile.home.doc.").map(str::to_owned))
                    .collect::<Vec<_>>()
            });
            if step == 1 {
                assert!(recent_accessibility_action(
                    &t,
                    "mobile.home.star.ordered-3",
                    MobileA11yAction::Activate
                ));
                assert!(t.read(|view, _| view.state.doc_by_id("ordered-3").unwrap().is_favorite));
            }
            for id in published {
                if opened.insert(id.clone()) {
                    assert!(recent_accessibility_action(
                        &t,
                        &format!("mobile.home.doc.{id}"),
                        MobileA11yAction::Activate
                    ));
                    assert_eq!(
                        t.read(|view, _| view.state.route.clone()),
                        MobileRoute::Page(id)
                    );
                    t.click_id("mobile.tab.home");
                }
            }
            assert_eq!(
                recent_accessibility_action(&t, viewport, MobileA11yAction::ScrollForward),
                step < 3
            );
        }
        assert_eq!(opened.len(), 5);
        for step in 0..=3 {
            assert_eq!(
                recent_accessibility_action(&t, viewport, MobileA11yAction::ScrollBackward),
                step < 3
            );
        }
    }
}

#[test]
fn recent_a11y_exposes_clipped_card_and_star_above_the_landscape_safe_area() {
    for locale in [Locale::En, Locale::Ar] {
        let t = TestApp::launch(568, 320, locale);
        set_bottom_insets(&t, 20.0, 0.0);
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |view, _, cx| {
                    view.state.home_scroll_y = 100.0;
                    cx.notify();
                })
            })
            .unwrap();
        t.headless_win.request_frame();
        let card =
            t.read(|view, _| view.published_a11y_tree().nodes["mobile.home.doc.doc-arch"].bounds);
        let star =
            t.read(|view, _| view.published_a11y_tree().nodes["mobile.home.star.doc-arch"].bounds);
        assert!(card.height > 0.0 && card.height < 210.0 && card.y + card.height <= 251.0);
        assert!(star.height > 0.0 && star.y + star.height <= card.y + card.height);
        let before = t.read(|view, _| view.state.doc_by_id("doc-arch").unwrap().is_favorite);
        t.headless_win.simulate_click(point(
            px(star.x + star.width * 0.5),
            px(star.y + star.height * 0.5),
        ));
        t.platform.run_until_parked();
        assert_eq!(
            t.read(|view, _| view.state.route.clone()),
            MobileRoute::Home
        );
        assert_eq!(
            t.read(|view, _| view.state.doc_by_id("doc-arch").unwrap().is_favorite),
            !before
        );
    }
}

#[test]
fn edits_skip_backlink_lookups_until_doc_info_opens() {
    use blocksuite_playground_doc::schema::ParagraphType;

    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.doc.doc-arch");
    let before = t.read(|view, _| view.state.work_stats());
    add_headings(
        &t,
        [("lazy-info".into(), ParagraphType::H2, "New heading".into())],
    );
    let after_edit = t.read(|view, _| view.state.work_stats());
    assert_eq!(after_edit.backlinks_builds, before.backlinks_builds);
    assert_eq!(after_edit.live_clocks_builds, before.live_clocks_builds);
    assert_eq!(after_edit.breadcrumb_builds, before.breadcrumb_builds);
    assert!(!t.has_element("mobile.page.breadcrumb_bar"));
    assert!(!t.has_element("mobile.page.backlinks_pill"));

    t.click_id("mobile.page.more_btn");
    t.click_id("mobile.sheet.doc_action.view_info");
    t.read(|view, _| {
        let nodes = &view.published_a11y_tree().nodes;
        assert!(
            nodes
                .values()
                .any(|node| node.id.starts_with("mobile.sheet.doc_info.crumb.")
                    && node.name == "Mobile Shell & Breadcrumb Spec")
        );
        assert!(nodes.contains_key("mobile.sheet.backlink.0"));
        assert!(nodes.contains_key("mobile.sheet.backlink.1"));
        assert_eq!(
            view.state.work_stats().backlinks_builds,
            before.backlinks_builds + 1
        );
    });
}

#[test]
fn read_only_doc_role_closes_editor_and_semantic_write_actions() {
    use affine_mobile::state::DocRole;

    for role in [DocRole::Unknown, DocRole::Reader] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.active_workspace_mut().set_doc_role("doc-arch", role);
        state.settings.enable_mobile_edgeless_editing = true;
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        let t = TestApp::launch_with_state(390, 844, state);
        t.read(|view, cx| {
            let editor = view.page_editor().unwrap().read(cx);
            assert!(
                editor.page_readonly() && editor.database_readonly() && editor.edgeless_readonly()
            );
            assert!(
                !view
                    .published_a11y_tree()
                    .nodes
                    .contains_key("mobile.page.readonly_toggle")
            );
            assert_eq!(
                view.published_a11y_tree().nodes["mobile.page.readonly_status"].name,
                "Read only"
            );
        });
        t.click_id("mobile.page.more_btn");
        for id in [
            "mobile.sheet.doc_action.default_mode",
            "mobile.sheet.doc_action.trash",
        ] {
            assert!(t.has_element(id));
            assert!(t.read(|view, _| view.published_a11y_tree().nodes[id].state.disabled));
            assert!(!recent_accessibility_action(
                &t,
                id,
                MobileA11yAction::Activate
            ));
        }
        let fav_id = "mobile.sheet.doc_action.favorite";
        assert!(t.has_element(fav_id));
        let expect_fav = role == DocRole::Reader;
        assert_eq!(
            t.read(|view, _| !view.published_a11y_tree().nodes[fav_id].state.disabled),
            expect_fav
        );
        if expect_fav {
            let initial_fav =
                t.read(|view, _| view.state.doc_by_id("doc-arch").unwrap().is_favorite);
            assert!(recent_accessibility_action(
                &t,
                fav_id,
                MobileA11yAction::Activate
            ));
            assert_eq!(
                t.read(|view, _| view.state.doc_by_id("doc-arch").unwrap().is_favorite),
                !initial_fav
            );
            t.click_id("mobile.page.more_btn");
            assert!(recent_accessibility_action(
                &t,
                fav_id,
                MobileA11yAction::Activate
            ));
            assert_eq!(
                t.read(|view, _| view.state.doc_by_id("doc-arch").unwrap().is_favorite),
                initial_fav
            );
            t.click_id("mobile.page.more_btn");
        } else {
            assert!(!recent_accessibility_action(
                &t,
                fav_id,
                MobileA11yAction::Activate
            ));
        }
        t.click_id("mobile.sheet.doc_action.view_info");
        let tag_id = "mobile.sheet.doc_info.tag.rust";
        assert!(t.read(|view, _| view.published_a11y_tree().nodes[tag_id].state.disabled));
        assert!(!recent_accessibility_action(
            &t,
            tag_id,
            MobileA11yAction::Activate
        ));
    }
}

#[test]
fn empty_search_lists_recent_visits_in_order_and_opens_the_chosen_document() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    for id in ["doc-arch", "doc-sync", "doc-arch"] {
        state.open_doc(id, Origin::Direct(DirectKind::Home));
    }
    state.switch_tab(affine_mobile::MobileTab::Search, 0.0);
    state.search_query.clear();
    state.search_selection = 0..0;
    let t = TestApp::launch_with_state(390, 844, state);
    let (arch, sync) = t.read(|view, _| {
        let nodes = &view.published_a11y_tree().nodes;
        assert!(!nodes.contains_key("mobile.search.hit.doc-journal"));
        (
            nodes["mobile.search.hit.doc-arch"].bounds,
            nodes["mobile.search.hit.doc-sync"].bounds,
        )
    });
    assert!(arch.y < sync.y);
    t.click_id("mobile.search.hit.doc-sync");
    assert_eq!(
        t.read(|view, _| view.state.route.clone()),
        MobileRoute::Page("doc-sync".into())
    );
}

#[test]
fn home_workspace_menu_preserves_local_switch_sync_and_cloud_setup_entries() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.home.workspace_btn");
    t.read(|view, _| {
        let nodes = &view.published_a11y_tree().nodes;
        let active = &nodes["mobile.sheet.ws.ws-mobile-rust"];
        assert!(active.state.selected);
        assert_eq!(active.name, view.state.active_workspace().summary.name);
        assert!(!active.name.contains("Offline"));
        assert!(nodes.contains_key("mobile.sheet.ws.ws-personal"));
        assert!(nodes.contains_key("mobile.sheet.ws.enable_cloud_btn"));
        assert!(!nodes.contains_key("mobile.sheet.ws.members_btn"));
    });
    t.click_id("mobile.sheet.done_btn");
    t.click_id("mobile.home.settings_btn");
    t.click_id("mobile.settings.row.workspace");
    assert_eq!(
        t.read(|view, _| view.state.active_sheet),
        MobileSheet::WorkspaceSelector
    );
}

#[test]
fn explorer_card_swipe_opens_actions_and_duplicate_keeps_document_content() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.click_id("mobile.tab.explorer");
    let row = "mobile.explorer.doc.14:ws-mobile-rustdoc-arch";
    let (x, y, width, height) = element_bounds(&t, row).unwrap();
    let origin = x + width * 0.75;
    for (phase, offset) in [
        (ui::TouchPhase::Started, 0.0),
        (ui::TouchPhase::Moved, -25.0),
        (ui::TouchPhase::Moved, -60.0),
        (ui::TouchPhase::Ended, -60.0),
    ] {
        t.headless_win
            .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                id: ui::TouchId(11),
                phase,
                position: point(px(origin + offset), px(y + height * 0.6)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
    }
    t.platform.advance_clock(Duration::from_millis(400));
    t.platform.run_until_parked();
    assert_eq!(
        t.read(|view, _| view.state.active_sheet),
        MobileSheet::ExplorerDocActions
    );
    assert!(t.has_element("mobile.sheet.explorer_doc.favorite"));
    assert!(t.has_element("mobile.sheet.explorer_doc.trash"));
    t.click_id("mobile.sheet.explorer_doc.duplicate");
    t.read(|view, _| {
        let ws = view.state.active_workspace();
        let source = ws.doc("doc-arch").unwrap();
        let copy = ws
            .docs()
            .iter()
            .find(|doc| doc.title == format!("{}(1)", source.title))
            .unwrap();
        assert!(!copy.is_favorite);
        assert_eq!(copy.tags, source.tags);
        assert_eq!(copy.body_preview, source.body_preview);
        assert!(ws.doc_crdt_updates().contains_key(&copy.id));
    });
}

#[test]
fn compact_journal_month_scrolls_to_late_dates_for_accessibility() {
    let t = TestApp::launch(568, 320, Locale::En);
    t.click_id("mobile.tab.journals");
    t.click_id("mobile.page.journal_strip.calendar_btn");
    let month = "mobile.page.journal_strip.month";
    let last = "mobile.page.journal_strip.day.2026-11-30";
    assert!(!t.has_element(last));
    for _ in 0..6 {
        if !recent_accessibility_action(&t, month, MobileA11yAction::ScrollForward) {
            break;
        }
    }
    assert!(t.has_element(last));
    assert!(recent_accessibility_action(
        &t,
        last,
        MobileA11yAction::Activate
    ));
    t.read(|view, _| {
        assert_eq!(view.state.route, MobileRoute::Journals);
        assert_eq!(view.state.selected_journal_date, "2026-11-30");
        assert!(!view.state.has_journal_on("2026-11-30"));
    });
}

#[test]
fn saved_collection_rules_and_allow_list_share_the_same_members_and_count() {
    use affine_client::{EditorDocMode, HostKind, WorkspaceSession};
    use affine_store::workspace_db::{CollectionFilter, NavigationEdit, WorkspaceCollection};

    // A rule match, an unrelated page, and one explicit member.
    let mut session = WorkspaceSession::new(
        "ws-mobile-rust",
        "reviewer",
        41,
        HostKind::Native,
        "local",
        "https://example.org",
        100,
    )
    .unwrap();
    let ids = ["North report", "Elsewhere", "Explicit"].map(|title| {
        session
            .create_document(title, EditorDocMode::Page, None, 120)
            .unwrap()
            .0
            .id
            .as_str()
            .to_owned()
    });
    let filter = CollectionFilter {
        kind: "system".into(),
        key: "title".into(),
        method: "match".into(),
        value: Some("North".into()),
    };
    assert!(
        session
            .set_doc_page_width(&ids[1], "fullWidth", 140)
            .unwrap()
    );
    let width = CollectionFilter {
        kind: "system".into(),
        key: "pageWidth".into(),
        method: "is".into(),
        value: Some("fullWidth".into()),
    };
    for (id, filters, allow_list) in [
        ("curated", vec![filter.clone()], vec![ids[2].clone()]),
        ("manual", vec![], vec![ids[0].clone()]),
        ("wide", vec![width], vec![]),
    ] {
        assert!(
            session
                .edit_workspace_navigation(
                    &NavigationEdit::CreateCollection(WorkspaceCollection {
                        id: id.into(),
                        name: id.into(),
                        allow_list,
                        filters
                    }),
                    150
                )
                .unwrap()
        );
    }
    let saved = session
        .directory()
        .lock_directory()
        .db()
        .root()
        .navigation_collections()
        .unwrap()
        .unwrap();
    assert_eq!(
        saved
            .iter()
            .find(|entry| entry.id == "curated")
            .unwrap()
            .filters,
        [filter]
    );
    let t = TestApp::launch(390, 844, Locale::En);
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |view, _, cx| {
                view.attach_workspace_bridge(
                    affine_mobile::MobileWorkspaceBridge::new(session),
                    170,
                )
                .unwrap();
                cx.notify();
            })
            .unwrap()
    });
    t.click_id("mobile.tab.explorer");
    t.click_id("mobile.explorer.tab.collections");
    let seen = || {
        ids.each_ref()
            .map(|id| t.has_element(&format!("mobile.explorer.doc.14:ws-mobile-rust{id}")))
    };
    for (id, count, expected) in [
        ("manual", 1, [true, false, false]),
        ("curated", 2, [true, false, true]),
        ("wide", 1, [false, true, false]),
    ] {
        let collection = format!("mobile.explorer.collection.{id}");
        assert_eq!(
            t.read(|view, _| view.published_a11y_tree().nodes[&collection].value.clone()),
            Some(count.to_string()),
        );
        t.click_id(&collection);
        let members = seen();
        eprintln!("{id}: {count} documents, [North report, Elsewhere, Explicit] = {members:?}");
        assert_eq!(members, expected);
        if id == "curated"
            && let Some(dir) = std::env::var_os("AFFINE_MOBILE_R2_EVIDENCE_DIR")
        {
            let frame = t
                .app
                .update(|cx| {
                    t.window_handle
                        .update(cx, |_, window, _| window.render_to_image().unwrap())
                })
                .unwrap();
            frame
                .save(std::path::PathBuf::from(dir).join("P3-M2b-R2-collection.png"))
                .unwrap();
        }
        t.click_id("mobile.explorer.back_btn");
    }
}

#[test]
fn tall_landscape_card_has_clipped_semantic_bounds_and_a_swipe_action() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state
        .active_workspace_mut()
        .docs_mut()
        .retain(|doc| doc.id == "doc-arch");
    state
        .active_workspace_mut()
        .doc_mut("doc-arch")
        .unwrap()
        .body_preview = "Four lines of body preview. ".repeat(8);
    // Below the 44 px tab bar, a 280 px window is too short for the whole 180 px card.
    let t = TestApp::launch_with_state(568, 280, state);
    t.click_id("mobile.tab.explorer");
    let row = "mobile.explorer.doc.14:ws-mobile-rustdoc-arch";
    let menu = format!("mobile.explorer.card_menu.{row}");
    let (card, more) = t.read(|v, _| {
        let nodes = &v.published_a11y_tree().nodes;
        (nodes[row].bounds, nodes[&menu].bounds)
    });
    assert!(card.height > 0.0 && card.height < 180.0);
    assert!(more.height > 0.0 && more.height <= 44.0);
    assert!(more.y >= card.y && more.y + more.height <= card.y + card.height + 1.0);
    assert!(card.y >= 44.0 && card.y + card.height <= 280.0);
    let x = card.x + card.width * 0.75;
    let y = card.y + card.height * 0.6;
    for (phase, offset) in [
        (ui::TouchPhase::Started, 0.0),
        (ui::TouchPhase::Moved, -25.0),
        (ui::TouchPhase::Moved, -65.0),
        (ui::TouchPhase::Ended, -65.0),
    ] {
        t.headless_win
            .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                id: ui::TouchId(23),
                phase,
                position: point(px(x + offset), px(y)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
        t.platform.run_until_parked();
        t.headless_win.request_frame();
    }
    assert_eq!(
        t.read(|view, _| view.state.active_sheet),
        MobileSheet::ExplorerDocActions
    );
}

#[test]
fn bridged_write_actions_reject_read_only_and_unknown_roles() {
    use affine_client::{EditorDocMode, HostKind, WorkspaceSession};
    use affine_mobile::{
        MobileWorkspaceBridge,
        state::{DocMode, DocRole},
    };

    let mut session = WorkspaceSession::new(
        "ws-mobile-rust",
        "reviewer",
        42,
        HostKind::Native,
        "local",
        "https://example.org",
        100,
    )
    .unwrap();
    let active = session
        .create_document("Active", EditorDocMode::Page, None, 120)
        .unwrap()
        .0
        .id
        .as_str()
        .to_owned();
    let trashed = session
        .create_document("Trashed", EditorDocMode::Page, None, 130)
        .unwrap()
        .0
        .id
        .as_str()
        .to_owned();
    session
        .set_doc_journal_date(&active, "2026-11-25", 140)
        .unwrap();
    assert!(session.trash_document(&trashed, 150).unwrap());
    let t = TestApp::launch(390, 844, Locale::En);
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |view, _, _| {
                view.attach_workspace_bridge(MobileWorkspaceBridge::new(session), 160)
                    .unwrap();
                view.state.active_workspace_mut().tags = vec![("rust".into(), "Rust".into())];
                for role in [DocRole::Reader, DocRole::Unknown] {
                    let ws = view.state.active_workspace_id().to_owned();
                    view.state
                        .active_workspace_mut()
                        .set_doc_role(&active, role);
                    view.state
                        .active_workspace_mut()
                        .set_doc_role(&trashed, role);
                    let pending = view
                        .workspace_bridge()
                        .unwrap()
                        .session()
                        .pending_persist_count();
                    assert!(!view.rename_doc_action(&active, "Denied", 170));
                    assert!(!view.move_doc_to_trash_action(&ws, &active, 170.0));
                    assert!(!view.set_doc_primary_mode_action(
                        &ws,
                        &active,
                        DocMode::Edgeless,
                        170.0
                    ));
                    assert!(!view.toggle_doc_tag_action(&ws, &active, "rust", 170.0));
                    assert!(!view.remove_journal_date_action(&ws, &active, 170.0));
                    assert!(!view.restore_doc_action(&ws, &trashed, 170.0));
                    assert!(!view.delete_doc_permanently_action(&ws, &trashed, 170.0));
                    assert_eq!(
                        view.workspace_bridge()
                            .unwrap()
                            .session()
                            .pending_persist_count(),
                        pending
                    );
                    assert_eq!(
                        view.toggle_favorite_action(&ws, &active, 170.0),
                        role == DocRole::Reader
                    );
                    if role == DocRole::Reader {
                        assert!(view.toggle_favorite_action(&ws, &active, 170.0));
                    }
                    assert_eq!(view.state.doc_by_id(&active).unwrap().title, "Active");
                    assert!(view.state.doc_by_id(&trashed).unwrap().trashed);
                }
            })
            .unwrap()
    });
}

#[test]
fn bridged_trash_and_delete_confirmations_store_the_write_and_close_their_sheet() {
    use affine_client::{EditorDocMode, HostKind, WorkspaceSession};
    use affine_mobile::MobileWorkspaceBridge;

    const WS: &str = "ws-mobile-rust";
    let mut session = WorkspaceSession::new(
        WS,
        "reviewer",
        42,
        HostKind::Native,
        "local",
        "https://example.org",
        100,
    )
    .unwrap();
    let doc = session
        .create_document("Doomed", EditorDocMode::Page, None, 120)
        .unwrap()
        .0
        .id
        .as_str()
        .to_owned();
    let t = TestApp::launch(390, 844, Locale::En);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |view, _, _| {
                view.attach_workspace_bridge(MobileWorkspaceBridge::new(session), 160)
                    .unwrap();
            })
        })
        .unwrap();
    let settle = || {
        for _ in 0..24 {
            t.platform.advance_clock(Duration::from_millis(16));
            t.platform.run_until_parked();
            t.headless_win.request_frame();
        }
    };
    let scoped = affine_mobile::encode_scoped_doc_target(WS, &doc);
    for kind in ["trash", "delete"] {
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |view, _, cx| {
                    let now = view.clock_ms(cx);
                    let opened = match kind {
                        "trash" => view.state.request_trash_doc_scoped(WS, &doc, None, now),
                        _ => view.state.request_delete_doc_scoped(WS, &doc, None, now),
                    };
                    assert!(opened, "{kind}");
                    cx.notify();
                })
            })
            .unwrap();
        settle();
        t.click_id_with_advance(&format!("app.sheet.{kind}_confirm.{scoped}"), 0);
        settle();
        let (sheet, animating, panel, stored) = t
            .app
            .update(|cx| {
                t.window_handle.update(cx, |view, window, cx| {
                    let now = view.clock_ms(cx);
                    // The trash date that the store holds, on the scale of real dates.
                    let stored = view
                        .workspace_bridge()
                        .unwrap()
                        .session()
                        .directory()
                        .lock_directory()
                        .db()
                        .root()
                        .list_pages()
                        .unwrap()
                        .into_iter()
                        .find(|page| page.id == doc)
                        .map(|page| {
                            page.trashed
                                && page.trash_date_ms.is_some_and(|ms| ms > 1_700_000_000_000)
                        });
                    // The line toast of a move to the trash still fades in; the sheet is done.
                    (
                        view.state.active_sheet,
                        view.state.sheet_motion.is_animating(now),
                        window
                            .frame_snapshot()
                            .elements
                            .contains_key("mobile.sheet.panel"),
                        stored,
                    )
                })
            })
            .unwrap();
        let expected = if kind == "trash" { Some(true) } else { None };
        assert_eq!(
            (sheet, animating, panel, stored),
            (MobileSheet::None, false, false, expected),
            "{kind}"
        );
    }
}

#[test]
fn doc_info_backlink_window_matches_touch_and_accessibility_at_scale() {
    const ROW: &str = "mobile.sheet.backlink.";
    const VIEWPORT: &str = "mobile.sheet.scroll_viewport";
    const FORWARD: MobileA11yAction = MobileA11yAction::ScrollForward;
    const DIALOG: &str = "app.sheet.dialog";

    for count in [0, 2, 1_002] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let source = state.doc_by_id("doc-sync").unwrap().clone();
        let workspace = state.active_workspace_mut();
        if count == 0 {
            for source_id in ["doc-sync", "doc-journal"] {
                let doc = workspace.doc_mut(source_id).unwrap();
                doc.outgoing_edges.clear();
                let clock = doc.clock;
                workspace
                    .link_graph
                    .replace_edges(source_id, Vec::new(), clock);
            }
        } else if count == 1_002 {
            let extra_docs = 1_000 - workspace.docs().len();
            for index in 0..extra_docs {
                let mut doc = source.clone();
                doc.id = format!("scroll-backlink-{index:04}");
                doc.title = format!("Reference document {index:04}");
                let edge = &mut doc.outgoing_edges[0];
                edge.source_doc_id.clone_from(&doc.id);
                if index == 0 {
                    let edge = edge.clone();
                    doc.outgoing_edges
                        .extend((0..(count - 2 - extra_docs)).map(|block| {
                            let mut edge = edge.clone();
                            edge.source_block_id = format!("extra-block-{block}");
                            edge
                        }));
                }
                workspace
                    .link_graph
                    .replace_edges(&doc.id, doc.outgoing_edges.clone(), doc.clock);
                workspace.docs_mut().push(doc);
            }
            assert_eq!(workspace.docs().len(), 1_000);
        }
        let backlinks = state.backlinks_for("doc-arch");
        assert_eq!(backlinks.items.len(), count);
        let expected_source = backlinks
            .items
            .last()
            .map(|item| item.source_doc_id.clone());

        let t = TestApp::launch_with_state(390, 844, state);
        t.click_id("mobile.home.doc.doc-arch");
        let open_info = || {
            t.click_id("mobile.page.more_btn");
            t.click_id("mobile.sheet.doc_action.view_info");
        };
        open_info();

        let check_window = || {
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |view, window, _| {
                        let snap = window.frame_snapshot();
                        let viewport = snap.elements[VIEWPORT].bounds;
                        let nodes = &view.published_a11y_tree().nodes;
                        let semantic_rows = nodes
                            .iter()
                            .filter(|(id, _)| id.starts_with(ROW))
                            .collect::<Vec<_>>();
                        let budget = (viewport.height / 44.0).ceil() as usize + 1;
                        assert!(semantic_rows.len() <= count.min(budget));
                        for (id, node) in &semantic_rows {
                            let bounds = node.bounds;
                            assert!(bounds.y >= viewport.y - 0.5, "{id} {bounds:?}");
                            assert!(
                                bounds.y + bounds.height <= viewport.y + viewport.height + 0.5,
                                "{id} {bounds:?}"
                            );
                            assert!(bounds.height > 0.0 && bounds.height <= 44.0);
                        }
                        let mut full_rows = 0;
                        for (id, row) in snap.elements.iter().filter(|(id, _)| id.starts_with(ROW))
                        {
                            let visual = row.bounds;
                            let semantic = nodes[id.as_str()].bounds;
                            assert!(
                                [
                                    visual.x - semantic.x,
                                    visual.y - semantic.y,
                                    visual.width - semantic.width,
                                    visual.height - semantic.height,
                                ]
                                .into_iter()
                                .all(|delta| delta.abs() <= 0.5),
                                "{id}: snapshot {visual:?}, accessibility {semantic:?}"
                            );
                            full_rows += 1;
                        }
                        assert!(full_rows <= semantic_rows.len());
                        (full_rows, semantic_rows.len())
                    })
                })
                .unwrap()
        };

        let (visible, semantic) = check_window();
        if count <= 2 {
            assert_eq!((visible, semantic), (count, count));
        } else {
            let last = format!("{ROW}{}", count - 1);
            assert!(!t.read(|view, _| view.published_a11y_tree().nodes.contains_key(&last)));
            let extent = t.read(|view, _| view.state.sheet_extent);
            assert!(extent.content >= count as f32 * 44.0);
            let steps = (extent.max_scroll() / (extent.viewport - 44.0)).ceil() as usize;
            let scroll_to_end = || {
                for index in 0..steps {
                    assert!(recent_accessibility_action(&t, DIALOG, FORWARD));
                    if index == steps / 2 {
                        assert!(check_window().0 > 0);
                    }
                }
                assert!(!recent_accessibility_action(&t, DIALOG, FORWARD));
                assert!(t.has_element(&last));
                assert!(check_window().0 > 0);
            };
            scroll_to_end();
            assert!(recent_accessibility_action(
                &t,
                &last,
                MobileA11yAction::Focus
            ));
            assert!(t.read(|view, _| view.published_a11y_tree().nodes[&last].focused));
            assert!(recent_accessibility_action(
                &t,
                &last,
                MobileA11yAction::Activate
            ));
            let expected_route = MobileRoute::Page(expected_source.unwrap());
            assert_eq!(t.read(|view, _| view.state.route.clone()), expected_route);

            t.click_id("mobile.page.back_btn");
            open_info();
            scroll_to_end();
            t.click_id(&last);
            assert_eq!(t.read(|view, _| view.state.route.clone()), expected_route);
        }
    }
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test]
async fn page_body_semantics_focus_the_flushed_text_after_cold_reopen() {
    use affine_client::{HostKind, SqliteWorkspaceStore};
    use affine_mobile::MobileWorkspaceBridge;

    let root = std::env::temp_dir().join(format!("mobile-semantic-ime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ws = "ws-mobile-rust";
    let server = "https://example.org";
    let store = SqliteWorkspaceStore::open(&root, "workspace", "local", ws)
        .await
        .unwrap();
    let session = store
        .load_workspace_session("user", 70, HostKind::Native, "local", server, 100)
        .await
        .unwrap();
    let t = TestApp::launch(390, 844, Locale::En);
    mount_test_bridge(&t, MobileWorkspaceBridge::new(session));
    t.click_id("mobile.tab.new_page");
    let doc = t.read(|view, _| view.state.page_doc_id().unwrap().to_owned());

    tap_first_semantic_body(&t);
    let saved = "Saved 本地";
    page_ime_text(&t, Some(saved), saved.encode_utf16().count());
    assert_eq!(
        page_ime_text(&t, None, saved.encode_utf16().count()).as_deref(),
        Some(saved)
    );
    let mut bridge = take_test_bridge(&t);
    assert!(
        store
            .flush_session_mutations(bridge.session_mut(), None, 300)
            .await
            .unwrap()
            > 0
    );
    drop(bridge);
    drop(t);
    store.close().await;

    let store = SqliteWorkspaceStore::open(&root, "workspace", "local", ws)
        .await
        .unwrap();
    let mut session = store
        .load_workspace_session("user", 71, HostKind::Native, "local", server, 400)
        .await
        .unwrap();
    store
        .open_or_hydrate_document(&mut session, &doc, 410)
        .await
        .unwrap();
    let t = TestApp::launch(390, 844, Locale::En);
    mount_test_bridge(&t, MobileWorkspaceBridge::new(session));
    t.click_id(&format!("mobile.home.doc.{doc}"));
    tap_first_semantic_body(&t);
    assert_eq!(
        page_ime_text(&t, None, saved.encode_utf16().count()).as_deref(),
        Some(saved)
    );
    store.close().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test]
async fn copied_explorer_document_opens_and_accepts_edits_after_sqlite_reopen() {
    use affine_client::{HostKind, SqliteWorkspaceStore};
    use affine_mobile::MobileWorkspaceBridge;

    let root = std::env::temp_dir().join(format!("mobile-persisted-copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ws = "ws-mobile-rust";
    let server = "https://example.org";
    let store = SqliteWorkspaceStore::open(&root, "workspace", "local", ws)
        .await
        .unwrap();
    let session = store
        .load_workspace_session("user", 81, HostKind::Native, "local", server, 100)
        .await
        .unwrap();
    let t = TestApp::launch(390, 844, Locale::En);
    mount_test_bridge(&t, MobileWorkspaceBridge::new(session));

    t.click_id("mobile.tab.new_page");
    let source = t.read(|view, _| view.state.page_doc_id().unwrap().to_owned());
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |view, _, _| {
                assert!(view.rename_doc_action(&source, "Source page", 210));
            })
            .unwrap()
    });
    tap_first_semantic_body_at(&t, "source page");
    page_ime_text(&t, Some("Source body"), 11);

    // The keyboard toolbar holds the bottom edge while the page has the text focus.
    t.click_id("mobile.page.back_btn");
    t.click_id("mobile.tab.explorer");
    let menu = format!("mobile.explorer.card_menu.mobile.explorer.doc.14:ws-mobile-rust{source}");
    t.click_id(&menu);
    t.click_id("mobile.sheet.explorer_doc.duplicate");
    let copy = t.read(|view, _| {
        view.state
            .active_workspace()
            .docs()
            .iter()
            .find(|doc| doc.title == "Source page(1)")
            .unwrap()
            .id
            .clone()
    });
    let row = format!("mobile.explorer.doc.14:ws-mobile-rust{copy}");
    t.click_id(&row);
    assert_eq!(
        t.read(|view, _| view.state.route.clone()),
        MobileRoute::Page(copy.clone())
    );
    tap_first_semantic_body_at(&t, "open copy");
    assert_eq!(page_ime_text(&t, None, 11).as_deref(), Some("Source body"));
    let mut bridge = take_test_bridge(&t);
    assert!(
        store
            .flush_session_mutations(bridge.session_mut(), None, 300)
            .await
            .unwrap()
            > 0
    );
    drop(bridge);
    drop(t);
    store.close().await;

    let store = SqliteWorkspaceStore::open(&root, "workspace", "local", ws)
        .await
        .unwrap();
    let session = store
        .load_workspace_session("user", 82, HostKind::Native, "local", server, 400)
        .await
        .unwrap();
    assert!(!session.is_doc_loaded(&copy));
    let t = TestApp::launch(390, 844, Locale::En);
    mount_test_bridge(&t, MobileWorkspaceBridge::new(session));
    t.click_id("mobile.tab.explorer");
    t.click_id(&row);
    assert_eq!(
        t.read(|view, _| view.state.route.clone()),
        MobileRoute::Page(copy.clone())
    );
    let mut bridge = take_test_bridge(&t);
    store
        .open_or_hydrate_document(bridge.session_mut(), &copy, 410)
        .await
        .unwrap();
    mount_test_bridge(&t, bridge);
    tap_first_semantic_body_at(&t, "cold hydrated copy");
    assert_eq!(page_ime_text(&t, None, 11).as_deref(), Some("Source body"));
    page_ime_text(&t, Some("!"), 12);
    let edited = page_ime_text(&t, None, 12).unwrap();
    assert_eq!(edited.replace('!', ""), "Source body");
    assert!(edited.contains('!'));
    let mut bridge = take_test_bridge(&t);
    assert!(
        store
            .flush_session_mutations(bridge.session_mut(), None, 500)
            .await
            .unwrap()
            > 0
    );
    store.close().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(not(target_family = "wasm"))]
fn mount_test_bridge(t: &TestApp, bridge: affine_mobile::MobileWorkspaceBridge) {
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |view, _, cx| {
                view.attach_workspace_bridge(bridge, 200).unwrap();
                cx.notify();
            })
            .unwrap()
    });
    t.platform.run_until_parked();
    t.headless_win.request_frame();
}

#[cfg(not(target_family = "wasm"))]
fn take_test_bridge(t: &TestApp) -> affine_mobile::MobileWorkspaceBridge {
    t.app.update(|cx| {
        t.window_handle
            .update(cx, |view, _, _| {
                view.take_workspace_bridge(290).unwrap().unwrap()
            })
            .unwrap()
    })
}

#[cfg(not(target_family = "wasm"))]
fn tap_first_semantic_body(t: &TestApp) {
    tap_first_semantic_body_at(t, "page body");
}

#[cfg(not(target_family = "wasm"))]
fn tap_first_semantic_body_at(t: &TestApp, stage: &str) {
    t.headless_win.request_frame();
    let bounds = t.read(|view, _| {
        view.published_a11y_tree()
            .nodes
            .values()
            .filter(|node| node.id.starts_with("mobile.page.block.") && node.bounds.height > 0.0)
            .min_by(|a, b| a.bounds.y.total_cmp(&b.bounds.y))
            .unwrap_or_else(|| panic!("missing visible semantic body on {stage}"))
            .bounds
    });
    for phase in [ui::TouchPhase::Started, ui::TouchPhase::Ended] {
        t.headless_win
            .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                id: ui::TouchId(33),
                phase,
                position: point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
    }
    t.platform.run_until_parked();
    t.headless_win.request_frame();
}

#[cfg(not(target_family = "wasm"))]
fn page_ime_text(t: &TestApp, insert: Option<&str>, len: usize) -> Option<String> {
    let result = t.app.update(|cx| {
        t.window_handle
            .update(cx, |view, window, cx| {
                view.page_editor().unwrap().update(cx, |editor, cx| {
                    if let Some(text) = insert {
                        editor.replace_text_in_range(None, text, window, cx);
                    }
                    editor.text_for_range(0..len, &mut None, window, cx)
                })
            })
            .unwrap()
    });
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    result
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn journals_week_strip_touch_swipe_switches_weeks_in_ltr_and_rtl() {
    use affine_mobile::MobileTab;

    for (locale, swipe_right_date, swipe_left_date) in [
        (Locale::En, "2026-11-18", "2026-12-02"),
        (Locale::Ar, "2026-12-02", "2026-11-18"),
    ] {
        let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
        state.switch_tab(MobileTab::Journals, 0.0);
        let t = TestApp::launch_with_state(390, 844, state);
        t.headless_win.request_frame();
        let strip =
            t.read(|v, _| v.published_a11y_tree().nodes["mobile.journals.week_strip"].bounds);
        let start_x = strip.x + strip.width * 0.5;
        let y = strip.y + strip.height * 0.6;

        let dispatch_touch = |touch_id: u64, dx_steps: &[f32]| {
            for (idx, dx) in dx_steps.iter().enumerate() {
                let phase = if idx == 0 {
                    ui::TouchPhase::Started
                } else if idx + 1 == dx_steps.len() {
                    ui::TouchPhase::Ended
                } else {
                    ui::TouchPhase::Moved
                };
                t.headless_win
                    .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                        id: ui::TouchId(touch_id),
                        phase,
                        position: point(px(start_x + dx), px(y)),
                        predicted_position: None,
                        force: None,
                        timestamp_ms: None,
                    }));
                t.platform.run_until_parked();
                t.headless_win.request_frame();
            }
        };

        // Short swipe stays on the current week.
        dispatch_touch(51, &[0.0, -15.0, -30.0, -30.0]);
        assert_eq!(
            t.read(|v, _| v.state.selected_journal_date.clone()),
            "2026-11-25"
        );

        // Horizontal swipe right moves one week toward reading-start (earlier LTR, later RTL).
        dispatch_touch(52, &[0.0, 40.0, 90.0, 90.0]);
        assert_eq!(
            t.read(|v, _| v.state.selected_journal_date.clone()),
            swipe_right_date
        );

        // Two swipes left go back to 2026-11-25, then +1 week in the opposite direction.
        dispatch_touch(53, &[0.0, -40.0, -90.0, -90.0]);
        assert_eq!(
            t.read(|v, _| v.state.selected_journal_date.clone()),
            "2026-11-25"
        );
        dispatch_touch(54, &[0.0, -40.0, -90.0, -90.0]);
        assert_eq!(
            t.read(|v, _| v.state.selected_journal_date.clone()),
            swipe_left_date
        );
    }

    // Stored CRDT/doc journal title remains canonical ISO while UI copy localizes by date.
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    let today_doc = state
        .active_workspace()
        .docs()
        .iter()
        .find(|d| d.journal_date.as_deref() == Some("2026-11-25"));
    assert_eq!(
        today_doc.map(|d| d.title.as_str()),
        Some("Journal 2026-11-25")
    );
    assert_eq!(
        locale_format::journal_day_title(Locale::En, "2026-12-05"),
        "Dec 5, 2026"
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn journals_week_strip_pointer_drag_switches_week_without_selecting_day() {
    use affine_mobile::MobileTab;
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
    state.switch_tab(MobileTab::Journals, 0.0);
    // Tablet width gives wide day cells (~138 px) so a 90 px drag ends inside the starting cell.
    let t = TestApp::launch_with_state(1024, 768, state);
    t.headless_win.request_frame();
    let day = t.read(|v, _| v.published_a11y_tree().nodes["mobile.journals.day.2026-11-25"].bounds);
    // The week runs from Sunday to Saturday, in the reading order of the accessibility tree.
    let week_x = t.read(|v, _| {
        let nodes = &v.published_a11y_tree().nodes;
        (
            nodes["mobile.journals.day.2026-11-22"].bounds.x,
            nodes["mobile.journals.day.2026-11-28"].bounds.x,
            nodes.contains_key("mobile.journals.day.2026-11-29"),
        )
    });
    assert!(week_x.0 < week_x.1);
    assert!(!week_x.2);
    let down_x = day.x + day.width * 0.85;
    let up_x = down_x - 90.0;
    let y = day.y + day.height * 0.5;

    t.headless_win
        .dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: ui::MouseButton::Left,
            position: point(px(down_x), px(y)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
    t.headless_win
        .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(px(up_x), px(y)),
            pressed_button: Some(ui::MouseButton::Left),
            modifiers: ui::Modifiers::default(),
        }));
    t.headless_win
        .dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: ui::MouseButton::Left,
            position: point(px(up_x), px(y)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
        }));
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    assert_eq!(
        t.read(|v, _| v.state.selected_journal_date.clone()),
        "2026-12-02"
    );

    // A normal tap/click on a day cell selects that day rather than shifting weeks.
    let target =
        t.read(|v, _| v.published_a11y_tree().nodes["mobile.journals.day.2026-12-04"].bounds);
    let cx = target.x + target.width * 0.5;
    let cy = target.y + target.height * 0.5;
    t.headless_win
        .dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: ui::MouseButton::Left,
            position: point(px(cx), px(cy)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
    t.headless_win
        .dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: ui::MouseButton::Left,
            position: point(px(cx + 2.0), px(cy)),
            modifiers: ui::Modifiers::default(),
            click_count: 1,
        }));
    t.platform.run_until_parked();
    t.headless_win.request_frame();
    assert_eq!(
        t.read(|v, _| v.state.selected_journal_date.clone()),
        "2026-12-04"
    );
}

#[test]
fn explorer_collection_and_tag_favorite_buttons_toggle_without_navigating_and_sync_a11y() {
    let t = TestApp::launch(390, 844, Locale::En);
    let render_frame = || {
        t.app
            .update(|cx| {
                t.window_handle
                    .update(cx, |_, window, _| window.render_to_image().unwrap())
            })
            .unwrap()
    };
    let count_pixels =
        |img: &ui::RgbaImage, bx: f32, by: f32, bw: f32, bh: f32, bg_sample: (u32, u32)| {
            let bg = img.get_pixel(bg_sample.0, bg_sample.1).0;
            let x0 = bx.round().max(0.0) as u32;
            let y0 = by.round().max(0.0) as u32;
            let x1 = (bx + bw).round().min(img.width() as f32) as u32;
            let y1 = (by + bh).round().min(img.height() as f32) as u32;
            let mut ink = 0usize;
            let mut blue_accent = 0usize;
            let mut red_dot = 0usize;
            for py in y0..y1 {
                for px in x0..x1 {
                    let p = img.get_pixel(px, py).0;
                    let diff = [0, 1, 2]
                        .into_iter()
                        .map(|c| p[c].abs_diff(bg[c]))
                        .max()
                        .unwrap_or(0);
                    if diff >= 20 {
                        ink += 1;
                    }
                    if p[2] > p[0].saturating_add(40) && p[2] > p[1].saturating_add(15) {
                        blue_accent += 1;
                    }
                    if p[0] > p[1].saturating_add(40) && p[0] > p[2].saturating_add(40) {
                        red_dot += 1;
                    }
                }
            }
            (ink, blue_accent, red_dot)
        };

    t.click_id("mobile.tab.explorer");
    t.click_id("mobile.explorer.tab.collections");

    let star_col_core = format!(
        "mobile.explorer.star.collection.{}",
        affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "col-core")
    );
    let star_col_core = star_col_core.as_str();
    let (row_bounds, star_bounds, star_selected, star_name) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, _| {
                let tree = v.published_a11y_tree();
                let node = &tree.nodes[star_col_core];
                let row_bounds =
                    window.frame_snapshot().elements["mobile.explorer.collection.col-core"].bounds;
                (
                    row_bounds,
                    node.bounds,
                    node.state.selected,
                    node.name.clone(),
                )
            })
        })
        .unwrap();
    let img_before = render_frame();
    let (prefix_ink, _, _) = count_pixels(
        &img_before,
        row_bounds.x + 13.0,
        row_bounds.y + 9.0,
        26.0,
        26.0,
        ((row_bounds.x + 6.0) as u32, (row_bounds.y + 20.0) as u32),
    );
    let (star_ink_before, star_blue_before, _) = count_pixels(
        &img_before,
        star_bounds.x + 6.0,
        star_bounds.y + 6.0,
        star_bounds.width - 12.0,
        star_bounds.height - 12.0,
        ((row_bounds.x + 6.0) as u32, (row_bounds.y + 20.0) as u32),
    );
    assert!(star_bounds.width >= 36.0 && star_bounds.height >= 36.0);
    assert!(!star_selected);
    assert_eq!(star_name, Key::ShellWorkbenchAddToFavourites.t(Locale::En));
    assert!(
        prefix_ink >= 35,
        "expected 24px ViewLayersIcon pixels on collection row; ink={prefix_ink}"
    );
    assert!(
        star_ink_before >= 25 && star_blue_before < 5,
        "expected unstarred neutral FavoriteIcon pixels; ink={star_ink_before}, blue={star_blue_before}"
    );

    t.click_id(star_col_core);
    let (current_target, star_selected_after, star_name_after) = t.read(|v, _| {
        let target = v
            .state
            .active_workspace()
            .history
            .current()
            .map(|e| e.target.clone());
        let node = &v.published_a11y_tree().nodes[star_col_core];
        (target, node.state.selected, node.name.clone())
    });
    let img_after = render_frame();
    let (_, star_blue_after, _) = count_pixels(
        &img_after,
        star_bounds.x + 6.0,
        star_bounds.y + 6.0,
        star_bounds.width - 12.0,
        star_bounds.height - 12.0,
        ((row_bounds.x + 6.0) as u32, (row_bounds.y + 20.0) as u32),
    );
    assert_eq!(
        current_target,
        Some(NavTarget::Collection(String::new())),
        "clicking collection favorite button must stop propagation and stay on Collections list"
    );
    assert!(star_selected_after);
    assert_eq!(
        star_name_after,
        Key::ShellWorkbenchRemoveFromFavourites.t(Locale::En)
    );
    assert!(
        star_blue_after >= 40,
        "expected accented FavoritedIcon pixels; blue={star_blue_after}"
    );

    let star_col_sync = format!(
        "mobile.explorer.star.collection.{}",
        affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "col-sync")
    );
    let a11y_ok = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.perform_a11y_action(&star_col_sync, MobileA11yAction::Activate, cx)
            })
        })
        .unwrap();
    assert!(a11y_ok);
    t.headless_win.request_frame();

    t.click_id("mobile.explorer.tab.tags");
    let star_tag_rust = format!(
        "mobile.explorer.star.tag.{}",
        affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "rust")
    );
    let star_tag_rust = star_tag_rust.as_str();
    let (tag_row_bounds, tag_star_bounds) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, window, _| {
                (
                    window.frame_snapshot().elements["mobile.explorer.tag.rust"].bounds,
                    v.published_a11y_tree().nodes[star_tag_rust].bounds,
                )
            })
        })
        .unwrap();
    let tag_img_before = render_frame();
    let (_, _, tag_red_dot) = count_pixels(
        &tag_img_before,
        tag_row_bounds.x + 13.0,
        tag_row_bounds.y + 9.0,
        26.0,
        26.0,
        (
            (tag_row_bounds.x + 6.0) as u32,
            (tag_row_bounds.y + 20.0) as u32,
        ),
    );
    assert!(
        tag_red_dot >= 40,
        "expected 12px colored tag dot pixels on tag row; red={tag_red_dot}"
    );

    t.click_id(star_tag_rust);
    assert_eq!(
        t.read(|v, _| {
            (
                v.state
                    .active_workspace()
                    .history
                    .current()
                    .map(|e| e.target.clone()),
                v.published_a11y_tree().nodes[star_tag_rust].state.selected,
            )
        }),
        (Some(NavTarget::Tag(String::new())), true)
    );
    let tag_img_after = render_frame();
    let (_, tag_star_blue_after, _) = count_pixels(
        &tag_img_after,
        tag_star_bounds.x + 6.0,
        tag_star_bounds.y + 6.0,
        tag_star_bounds.width - 12.0,
        tag_star_bounds.height - 12.0,
        (
            (tag_row_bounds.x + 6.0) as u32,
            (tag_row_bounds.y + 20.0) as u32,
        ),
    );
    assert!(
        tag_star_blue_after >= 40,
        "expected accented FavoritedIcon pixels on tag row; blue={tag_star_blue_after}"
    );

    t.click_id("mobile.tab.home");
    let (has_fav_col, has_fav_tag) = t.read(|v, _| {
        let nodes = &v.published_a11y_tree().nodes;
        (
            nodes.contains_key("mobile.home.fav.collection:col-core"),
            nodes.contains_key("mobile.home.fav.tag:rust"),
        )
    });
    assert!(has_fav_col && has_fav_tag);

    t.click_id("mobile.tab.explorer");
    t.click_id("mobile.explorer.tab.tags");
    t.click_id(star_tag_rust);
    assert!(!t.read(|v, _| v.published_a11y_tree().nodes[star_tag_rust].state.selected));
    let tag_img_unstarred = render_frame();
    let (_, tag_star_blue_unstarred, _) = count_pixels(
        &tag_img_unstarred,
        tag_star_bounds.x + 6.0,
        tag_star_bounds.y + 6.0,
        tag_star_bounds.width - 12.0,
        tag_star_bounds.height - 12.0,
        (
            (tag_row_bounds.x + 6.0) as u32,
            (tag_row_bounds.y + 20.0) as u32,
        ),
    );
    assert!(
        tag_star_blue_unstarred < 5,
        "expected unstarred tag FavoriteIcon pixels after toggle off; blue={tag_star_blue_unstarred}"
    );
}

#[test]
fn explorer_scoped_star_activation_ignores_stale_node_from_other_workspace() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
    let ws_b = &mut state.workspace_store[1];
    assert_eq!(ws_b.scope.workspace_id, "ws-personal");
    ws_b.tags.push(("rust".into(), "Rust".into()));
    ws_b.tag_colors
        .insert("rust".into(), "var(--affine-palette-line-red)".into());

    let t = TestApp::launch_with_state(390, 844, state);
    t.click_id("mobile.tab.explorer");
    t.click_id("mobile.explorer.tab.tags");

    let star_a = format!(
        "mobile.explorer.star.tag.{}",
        affine_mobile::encode_scoped_doc_target("ws-mobile-rust", "rust")
    );
    let star_b = format!(
        "mobile.explorer.star.tag.{}",
        affine_mobile::encode_scoped_doc_target("ws-personal", "rust")
    );
    assert_ne!(star_a, star_b);
    assert!(
        t.read(|v, _| v.published_a11y_tree().nodes.contains_key(&star_a)),
        "expected workspace A scoped star node `{star_a}`"
    );

    t.click_id("mobile.tab.home");
    t.click_id("mobile.home.workspace_btn");
    t.click_id("mobile.sheet.ws.ws-personal");
    t.click_id("mobile.tab.explorer");
    t.click_id("mobile.explorer.tab.tags");
    assert!(
        t.read(|v, _| {
            let nodes = &v.published_a11y_tree().nodes;
            nodes.contains_key(&star_b) && !nodes.contains_key(&star_a)
        }),
        "expected workspace B scoped star node `{star_b}` without workspace A's node"
    );

    let (stale_view_ok, stale_dispatch_ok) = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                let view_ok = v.perform_a11y_action(&star_a, MobileA11yAction::Activate, cx);
                let dispatch_ok = affine_mobile::perform_a11y_action(
                    &mut v.state,
                    &star_a,
                    MobileA11yAction::Activate,
                    0.0,
                );
                (view_ok, dispatch_ok)
            })
        })
        .unwrap();
    assert!(!stale_view_ok);
    assert!(!stale_dispatch_ok);
    t.headless_win.request_frame();
    assert!(
        !t.read(|v, _| v.published_a11y_tree().nodes[&star_b].state.selected),
        "stale workspace A activation must not toggle workspace B"
    );

    let active_b_ok = t
        .app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.perform_a11y_action(&star_b, MobileA11yAction::Activate, cx)
            })
        })
        .unwrap();
    assert!(active_b_ok);
    t.headless_win.request_frame();
    assert!(
        t.read(|v, _| v.published_a11y_tree().nodes[&star_b].state.selected),
        "workspace B activation must star workspace B's tag"
    );

    t.click_id("mobile.tab.home");
    t.click_id("mobile.home.workspace_btn");
    t.click_id("mobile.sheet.ws.ws-mobile-rust");
    t.click_id("mobile.tab.explorer");
    t.click_id("mobile.explorer.tab.tags");
    assert!(
        !t.read(|v, _| v.published_a11y_tree().nodes[&star_a].state.selected),
        "workspace A tag must remain unstarred after stale activation while B was active"
    );
}

#[test]
fn home_tree_rows_end_with_folder_arrows_and_divider_lines() {
    let t = TestApp::launch(390, 844, Locale::En);
    // Collapse `Recent` so that the folders of `Organize` show above the tab bar.
    t.click_id("mobile.home.section.recent");
    let bounds = |id: &str| element_bounds(&t, id).unwrap_or_else(|| panic!("{id} missing"));
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;

    // A section title comes first and its toggle follows it.
    let section = bounds("mobile.home.section.favorites");
    let toggle = bounds("mobile.home.section.favorites.toggle");
    assert!(toggle.0 > section.0 + 24.0 + 20.0, "{toggle:?}");
    assert!(
        toggle.0 + toggle.2 < section.0 + section.2 / 2.0,
        "{toggle:?}"
    );
    assert!(!t.has_element("mobile.home.section.favorites.divider"));

    // A folder row ends with its arrow.
    for (row, depth) in [
        ("mobile.home.folder.f-eng", 0.0),
        ("mobile.home.folder.f-mobile", 1.0),
    ] {
        let r = bounds(row);
        let arrow = bounds(&format!("{row}.toggle"));
        assert!(near(arrow.0 + arrow.2, r.0 + r.2 - 16.0), "{row} {arrow:?}");
        assert!(near(arrow.2, 16.0), "{row} {arrow:?}");
        let line = bounds(&format!("{row}.divider"));
        assert!(near(line.0, r.0 + 8.0 + 20.0 * depth), "{row} {line:?}");
        assert!(near(line.0 + line.2, r.0 + r.2 - 8.0), "{row} {line:?}");
        // The `0.5px` line rounds to the pixel grid of this `1x` window.
        assert!(
            (line.1 + line.3 - (r.1 + r.3)).abs() <= 0.5,
            "{row} {line:?}"
        );
        assert!(line.3 <= 0.5, "{row} {line:?}");
    }
    assert!(t.has_element("mobile.home.fav.doc-arch.divider"));
    // Document rows now expand their linked documents and show a trailing disclosure arrow.
    assert!(t.has_element("mobile.home.fav.doc-arch.toggle"));

    // The accessibility tree keeps the order and the bounds of the rows.
    let order = [
        "mobile.home.section.favorites",
        "mobile.home.fav.doc-arch",
        "mobile.home.fav.doc-sync",
        "mobile.home.section.organize",
        "mobile.home.folder.f-eng",
        "mobile.home.folder.f-mobile",
    ];
    let (positions, folder) = t.read(|v, _| {
        let tree = v.published_a11y_tree();
        let parent = tree
            .nodes
            .values()
            .find(|node| node.children.iter().any(|id| id == order[0]))
            .expect("parent of the navigation tree");
        let positions: Vec<_> = order
            .iter()
            .map(|id| parent.children.iter().position(|child| child == id))
            .collect();
        (positions, tree.nodes["mobile.home.folder.f-eng"].bounds)
    });
    assert!(positions.iter().all(Option::is_some), "{positions:?}");
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{positions:?}"
    );
    let row = bounds("mobile.home.folder.f-eng");
    assert_eq!((folder.x, folder.y, folder.width, folder.height), row);

    // A folder still opens and closes from its row.
    t.click_id("mobile.home.folder.f-eng");
    assert!(!t.has_element("mobile.home.folder.f-mobile"));
    assert!(t.has_element("mobile.home.folder.f-eng.toggle"));
    t.click_id("mobile.home.folder.f-eng");
    assert!(t.has_element("mobile.home.folder.f-mobile"));
}

#[test]
fn page_header_and_status_bar_share_the_page_color_without_a_line() {
    let t = TestApp::launch(390, 844, Locale::En);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.set_insets_override(Some(WindowInsets {
                    safe_area: Edges {
                        top: px(47.0),
                        bottom: px(34.0),
                        ..Edges::default()
                    },
                    ..WindowInsets::default()
                }));
                v.state
                    .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                cx.notify();
            })
        })
        .unwrap();
    for _ in 0..3 {
        t.headless_win.request_frame();
        t.platform.run_until_parked();
    }
    let (_, y, _, h) = element_bounds(&t, "mobile.page.header").unwrap();
    let tab = element_bounds(&t, "mobile.tab.home").unwrap();
    let image = t
        .app
        .update(|cx| {
            t.window_handle
                .update(cx, |_, window, _| window.render_to_image().unwrap())
        })
        .unwrap();
    let at = |y: f32| image.get_pixel(200, y as u32).0;
    let header = at(y + h / 2.0);
    // The status bar, the last row of the header, and the page below it have one color.
    for probe in [10.0, y + h - 1.0, y + h, y + h + 1.0] {
        assert_eq!(at(probe), header, "y = {probe}");
    }
    // On document and journals routes (`#442` / JS `mobile-detail-page.tsx:409-412`),
    // the tab bar and bottom home-indicator area match the page background (`bg_primary`).
    assert_eq!(at(843.0), header);
    assert_eq!(at(843.0), at(tab.1 + tab.3 + 2.0));

    // Home keeps the canvas background (`bg_canvas`) distinct from the page header.
    t.click_id("mobile.tab.home");
    let home_tab = element_bounds(&t, "mobile.tab.home").unwrap();
    let home_img = t
        .app
        .update(|cx| {
            t.window_handle
                .update(cx, |_, window, _| window.render_to_image().unwrap())
        })
        .unwrap();
    let home_at = |py: f32| home_img.get_pixel(200, py as u32).0;
    assert_ne!(home_at(843.0), header);
    assert_eq!(home_at(843.0), home_at(home_tab.1 + home_tab.3 + 2.0));
}

#[test]
fn tabbar_route_backgrounds_match_js_mobile() {
    for (mode, expected_canvas, expected_primary) in [
        (
            ThemeMode::Light,
            [245u8, 245, 245, 255],
            [255u8, 255, 255, 255],
        ),
        (ThemeMode::Dark, [0u8, 0, 0, 255], [20u8, 20, 20, 255]),
    ] {
        let t = TestApp::launch_with_state(
            390,
            844,
            seed_showcase_state(Locale::En, mode, "2026-11-25"),
        );
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, _, cx| {
                    v.set_insets_override(Some(WindowInsets {
                        safe_area: Edges {
                            top: px(47.0),
                            bottom: px(34.0),
                            ..Edges::default()
                        },
                        ..WindowInsets::default()
                    }));
                    cx.notify();
                })
            })
            .unwrap();
        let render = || {
            for _ in 0..3 {
                t.headless_win.request_frame();
                t.platform.run_until_parked();
            }
            t.app
                .update(|cx| {
                    t.window_handle
                        .update(cx, |_, window, _| window.render_to_image().unwrap())
                })
                .unwrap()
        };

        // Home: tabbar + bottom safe area use `bg_canvas`.
        let home_img = render();
        let tab = element_bounds(&t, "mobile.tab.home").unwrap();
        assert_eq!(
            home_img.get_pixel(200, (tab.1 + tab.3 + 2.0) as u32).0,
            expected_canvas
        );
        assert_eq!(home_img.get_pixel(200, 843).0, expected_canvas);

        // Search: tabbar hidden, bottom area uses `bg_canvas`.
        t.click_id("mobile.home.quick_search");
        assert!(!t.has_element("mobile.tabbar"));
        let search_img = render();
        assert_eq!(search_img.get_pixel(200, 843).0, expected_canvas);
        t.click_id("mobile.search.cancel_btn");
        assert!(t.has_element("mobile.tabbar"));

        // Journals: tabbar, status-bar safe area, and bottom safe area use `bg_primary`.
        t.click_id("mobile.tab.journals");
        let j_img = render();
        let j_tab = element_bounds(&t, "mobile.tab.journals").unwrap();
        assert_eq!(
            j_img.get_pixel(200, (j_tab.1 + j_tab.3 + 2.0) as u32).0,
            expected_primary
        );
        assert_eq!(j_img.get_pixel(200, 843).0, expected_primary);
        assert_eq!(j_img.get_pixel(200, 10).0, expected_primary);

        // Page detail in both Page and Edgeless modes: status bar, tabbar, and bottom safe area use `bg_primary`.
        for view_mode in [
            affine_mobile::state::DocMode::Page,
            affine_mobile::state::DocMode::Edgeless,
        ] {
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |v, _, cx| {
                        v.state
                            .open_doc("doc-journal", Origin::Direct(DirectKind::Home));
                        v.state.set_page_view_mode("doc-journal", view_mode, 10.0);
                        cx.notify();
                    })
                })
                .unwrap();
            let p_img = render();
            let p_tab = element_bounds(&t, "mobile.tab.home").unwrap();
            assert_eq!(
                p_img.get_pixel(200, (p_tab.1 + p_tab.3 + 2.0) as u32).0,
                expected_primary,
                "{mode:?} {view_mode:?}"
            );
            assert_eq!(
                p_img.get_pixel(200, 843).0,
                expected_primary,
                "{mode:?} {view_mode:?}"
            );
            assert_eq!(
                p_img.get_pixel(200, 10).0,
                expected_primary,
                "{mode:?} {view_mode:?}"
            );
        }
    }
}

#[test]
fn doc_actions_menu_separators_chevrons_and_export_read_gate_match_js_mobile() {
    let count_ink =
        |img: &ui::RgbaImage, bx: f32, by: f32, bw: f32, bh: f32, bg_sample: (u32, u32)| {
            let bg = img.get_pixel(bg_sample.0, bg_sample.1).0;
            let x0 = bx.round().max(0.0) as u32;
            let y0 = by.round().max(0.0) as u32;
            let x1 = (bx + bw).round().min(img.width() as f32) as u32;
            let y1 = (by + bh).round().min(img.height() as f32) as u32;
            let mut ink = 0usize;
            for py in y0..y1 {
                for px in x0..x1 {
                    let p = img.get_pixel(px, py).0;
                    if [0, 1, 2].into_iter().any(|c| p[c].abs_diff(bg[c]) >= 20) {
                        ink += 1;
                    }
                }
            }
            ink
        };

    // Journal DocActions: dividers after JournalActivity & Favorite, right chevrons on
    // `JournalActivity` and `ViewInfo`, and `Export` gated by `Doc_Read` (`Reader` allowed,
    // `Unknown` hidden).
    let t = TestApp::launch(390, 844, Locale::En);
    t.app
        .update(|cx| {
            t.window_handle.update(cx, |v, _, cx| {
                v.enable_native_export(true);
                v.state
                    .open_doc("doc-journal", Origin::Direct(DirectKind::Home));
                cx.notify();
            })
        })
        .unwrap();
    t.click_id("mobile.page.more_btn");
    assert!(t.has_element("mobile.sheet.doc_action.export"));

    let img = t
        .app
        .update(|cx| {
            t.window_handle
                .update(cx, |_, window, _| window.render_to_image().unwrap())
        })
        .unwrap();
    let (ja_x, ja_y, ja_w, ja_h) =
        element_bounds(&t, "mobile.sheet.doc_action.journal_activity").unwrap();
    let (dm_x, dm_y, dm_w, dm_h) =
        element_bounds(&t, "mobile.sheet.doc_action.default_mode").unwrap();
    let (_, fav_y, _, fav_h) = element_bounds(&t, "mobile.sheet.doc_action.favorite").unwrap();
    let (vi_x, vi_y, vi_w, vi_h) = element_bounds(&t, "mobile.sheet.doc_action.view_info").unwrap();
    let (toc_x, toc_y, toc_w, toc_h) = element_bounds(&t, "mobile.sheet.doc_action.toc").unwrap();

    // Journal doc carries both 8px dividers: after JournalActivity and after Favorite.
    assert!(
        dm_y - (ja_y + ja_h) >= 7.0,
        "divider expected after JournalActivity"
    );
    assert!(
        vi_y - (fav_y + fav_h) >= 7.0,
        "divider expected after Favorite"
    );

    // JournalActivity and ViewInfo have trailing right chevrons; DefaultMode and Toc do not.
    let row_bg = (vi_x as u32 + 6, vi_y as u32 + 6);
    let ja_chevron_ink = count_ink(
        &img,
        ja_x + ja_w - 32.0,
        ja_y + 8.0,
        22.0,
        ja_h - 16.0,
        row_bg,
    );
    let vi_chevron_ink = count_ink(
        &img,
        vi_x + vi_w - 32.0,
        vi_y + 8.0,
        22.0,
        vi_h - 16.0,
        row_bg,
    );
    let dm_tail_ink = count_ink(
        &img,
        dm_x + dm_w - 32.0,
        dm_y + 8.0,
        22.0,
        dm_h - 16.0,
        row_bg,
    );
    let toc_tail_ink = count_ink(
        &img,
        toc_x + toc_w - 32.0,
        toc_y + 8.0,
        22.0,
        toc_h - 16.0,
        row_bg,
    );
    assert!(
        ja_chevron_ink >= 10,
        "JournalActivity right chevron ink={ja_chevron_ink}"
    );
    assert!(
        vi_chevron_ink >= 10,
        "ViewInfo right chevron ink={vi_chevron_ink}"
    );
    assert_eq!(
        dm_tail_ink, 0,
        "DefaultMode should have no trailing chevron"
    );
    assert_eq!(toc_tail_ink, 0, "Toc should have no trailing chevron");

    // `Doc_Copy = Doc_Read`: Reader keeps Export visible, Unknown hides it.
    for (role, visible) in [
        (affine_mobile::state::DocRole::Reader, true),
        (affine_mobile::state::DocRole::Unknown, false),
    ] {
        t.app
            .update(|cx| {
                t.window_handle.update(cx, |v, _, cx| {
                    v.state
                        .active_workspace_mut()
                        .set_doc_role("doc-journal", role);
                    cx.notify();
                })
            })
            .unwrap();
        for _ in 0..3 {
            t.headless_win.request_frame();
            t.platform.run_until_parked();
        }
        assert_eq!(
            t.has_element("mobile.sheet.doc_action.export"),
            visible,
            "{role:?}"
        );
    }

    // JournalConflicts (`MenuSub` trigger row) also shows a trailing right chevron.
    let twin = launch_on_journal_with_twin();
    twin.click_id("mobile.page.more_btn");
    let twin_img = twin
        .app
        .update(|cx| {
            twin.window_handle
                .update(cx, |_, window, _| window.render_to_image().unwrap())
        })
        .unwrap();
    let (jc_x, jc_y, jc_w, jc_h) =
        element_bounds(&twin, "mobile.sheet.doc_action.journal_conflicts").unwrap();
    let jc_chevron_ink = count_ink(
        &twin_img,
        jc_x + jc_w - 32.0,
        jc_y + 8.0,
        22.0,
        jc_h - 16.0,
        (jc_x as u32 + 6, jc_y as u32 + 6),
    );
    assert!(
        jc_chevron_ink >= 10,
        "JournalConflicts right chevron ink={jc_chevron_ink}"
    );
}

#[test]
fn collapsed_home_toggles_mirror_in_right_to_left_layouts() {
    let ids = [
        "mobile.home.section.recent.toggle",
        "mobile.home.folder.f-eng.toggle",
    ];
    // The ink of each collapsed toggle as a grid of its icon box.
    let masks = |locale: Locale| {
        let t = TestApp::launch(390, 844, locale);
        t.click_id("mobile.home.section.recent");
        t.click_id("mobile.home.folder.f-eng");
        for _ in 0..3 {
            t.headless_win.request_frame();
            t.platform.run_until_parked();
        }
        let image = t
            .app
            .update(|cx| {
                t.window_handle
                    .update(cx, |_, window, _| window.render_to_image().unwrap())
            })
            .unwrap();
        ids.map(|id| {
            let (x, y, w, h) = element_bounds(&t, id).unwrap_or_else(|| panic!("{id}"));
            let (x, y) = (x.round() as u32, y.round() as u32);
            let bg = image.get_pixel(x, y).0;
            (0..h as u32)
                .map(|dy| {
                    (0..w as u32)
                        .map(|dx| {
                            let px = image.get_pixel(x + dx, y + dy).0;
                            px[..3].iter().zip(bg).any(|(a, b)| a.abs_diff(b) > 36)
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        })
    };
    let overlap = |a: &[Vec<bool>], b: &[Vec<bool>], mirror: bool| {
        let (mut shared, mut union) = (0usize, 0usize);
        for (row_a, row_b) in a.iter().zip(b) {
            let w = row_b.len();
            for (x, ink_a) in row_a.iter().enumerate() {
                let ink_b = row_b[if mirror { w - 1 - x } else { x }];
                shared += usize::from(*ink_a && ink_b);
                union += usize::from(*ink_a || ink_b);
            }
        }
        shared as f32 / union.max(1) as f32
    };
    let (ltr, rtl) = (masks(Locale::En), masks(Locale::Ar));
    for (id, (ltr, rtl)) in ids.iter().zip(ltr.iter().zip(&rtl)) {
        let mirrored = overlap(rtl, ltr, true);
        let same = overlap(rtl, ltr, false);
        assert!(mirrored > 0.6 && mirrored > same, "{id} {mirrored} {same}");
    }
}

#[test]
fn touch_strokes_reach_the_embedded_editor_and_not_through_its_menus_or_the_shell_sheet() {
    use blocksuite_playground_doc::schema::ParagraphType;
    use playground::overlays::OverlayEvent;
    use ui::TouchPhase;

    // The slash menu and the sheet of the shell lie over the page.
    for (cover, scrolls) in [("", true), ("menu", false), ("sheet", false)] {
        let t = TestApp::launch(390, 844, Locale::En);
        t.click_id("mobile.home.doc.doc-arch");
        add_headings(
            &t,
            (1..=32).map(|i| (format!("h-{i}"), ParagraphType::H2, format!("Section {i}"))),
        );
        t.headless_win.request_frame();
        if cover == "sheet" {
            t.click_id("mobile.page.more_btn");
        }
        let id = match cover {
            "menu" => "overlay.slash_menu",
            "sheet" => "mobile.sheet.panel",
            _ => "page.block.h-3",
        };
        if cover == "menu" {
            t.app
                .update(|cx| {
                    t.window_handle.update(cx, |v, window, cx| {
                        let editor = v.page_editor().expect("editor").clone();
                        editor.update(cx, |pv, cx| {
                            let event = OverlayEvent::OpenSlashMenu {
                                block_id: "h-3".into(),
                                utf16_offset: 2,
                            };
                            pv.dispatch_overlay(event, window, cx);
                        });
                    })
                })
                .unwrap();
        }
        t.platform.advance_clock(Duration::from_millis(500));
        t.platform.run_until_parked();
        assert!(t.has_element(id), "{id}");
        let bounds = t
            .app
            .update(|cx| {
                t.window_handle.update(cx, |_, window, _| {
                    window.frame_snapshot().elements[id].bounds
                })
            })
            .unwrap();
        let (x, y) = (bounds.x + 60.0, bounds.y + bounds.height * 0.8);
        let scroll = || t.read(|v, cx| v.page_editor().unwrap().read(cx).scroll_offset());
        let before = scroll();
        for (phase, dy) in [
            (TouchPhase::Started, 0.0),
            (TouchPhase::Moved, -40.0),
            (TouchPhase::Moved, -120.0),
            (TouchPhase::Moved, -200.0),
            (TouchPhase::Ended, -200.0),
        ] {
            t.platform.advance_clock(Duration::from_millis(16));
            t.headless_win
                .dispatch_input(PlatformInput::Touch(ui::TouchEvent {
                    id: ui::TouchId(1),
                    phase,
                    position: point(px(x), px(y + dy)),
                    ..Default::default()
                }));
            t.headless_win.request_frame();
        }
        assert_eq!(
            scroll() > before,
            scrolls,
            "{cover}: {before} -> {}",
            scroll()
        );
    }
}

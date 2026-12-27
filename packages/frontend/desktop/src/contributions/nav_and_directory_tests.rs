#![cfg(not(target_family = "wasm"))]
//! Tests for `WindowContributions::doc_directory` and `WindowContributions::add_sidebar_nav_item`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use affine_client::{AccountAccess, remote::RemoteWorkspace};
use affine_store::{AccountScope, CanonicalOrigin, directory::DocMode};
use ui::{Context, IntoElement, Render, Styled, Window, point, px};
use ui_tokens::{ThemeMode, icons};

use super::*;
use crate::{
    DesktopAppState, DocViewMode, Locale, cloud::DesktopCloudAccount,
    editor_host::tests::open_test_shell, split_view::DesktopRoute,
};

const NAV_PANEL_RGB: [u8; 3] = [0x11, 0xee, 0x44];

struct NavPanel;

impl Render for NavPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div().size_full().bg(ui::rgb(0x11ee44))
    }
}

fn nav_label_in(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhHans => "工作台扩展",
        _ => "Workspace Panel",
    }
}

#[test]
fn doc_directory_lists_and_queries_scoped_workspace_docs_read_only() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
    let dir_slot: Rc<RefCell<Option<ShellDocDirectory>>> = Rc::default();
    let dir_cb = dir_slot.clone();
    let observed_during_render: Rc<RefCell<Vec<DocDirectoryEntry>>> = Rc::default();
    let observed_cb = observed_during_render.clone();

    let (local_scope, created_id, trashed_id) = app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let mut slots = WindowContributions { shell };
                let dir = slots.doc_directory();
                *dir_cb.borrow_mut() = Some(dir.clone());
                slots.add_sidebar_nav_item(SidebarNavItem {
                    id: "contrib.dir_probe",
                    label: "Directory Probe",
                    label_in: None,
                    icon: icons::INFORMATION,
                    visible: None,
                    build: Rc::new(move |scope, cx| {
                        *observed_cb.borrow_mut() = dir.list_docs(scope, cx);
                        cx.new(|_| NavPanel).into()
                    }),
                });
                let created_id =
                    shell
                        .state
                        .store
                        .create_doc("Canvas Roadmap", DocMode::Edgeless, None, 10);
                let trashed_id =
                    shell
                        .state
                        .store
                        .create_doc("Archived Notes", DocMode::Page, None, 11);
                assert!(shell.state.store.trash_doc(&trashed_id, 12));
                let scope = shell.doc_scope("");
                shell
                    .state
                    .navigate_active_pane(DesktopRoute::Contributed("contrib.dir_probe".into()));
                cx.notify();
                (scope, created_id, trashed_id)
            })
            .unwrap()
    });

    window.request_frame();
    platform.run_until_parked();
    window.request_frame();

    let dir = dir_slot.borrow().clone().expect("doc_directory handle");
    let listed = app.update(|cx| dir.list_docs(&local_scope, cx));
    assert!(!listed.is_empty());
    assert!(listed.iter().any(|entry| {
        entry.doc_id == created_id
            && entry.title == "Canvas Roadmap"
            && entry.primary_mode == DocViewMode::Edgeless
    }));
    assert!(listed.iter().all(|entry| entry.doc_id != trashed_id));
    // Calling `list_docs` inside `SidebarNavItem::build` during shell render returns the same list.
    assert_eq!(*observed_during_render.borrow(), listed);

    // Ranked substring query via `WorkspaceDocDirectory` matches title and respects limit.
    let queried = app.update(|cx| dir.query_docs(&local_scope, "Roadmap", 5, cx));
    assert_eq!(queried.len(), 1);
    assert_eq!(queried[0].doc_id, created_id);
    assert_eq!(queried[0].primary_mode, DocViewMode::Edgeless);
    assert!(
        app.update(|cx| dir.query_docs(&local_scope, "Roadmap", 0, cx))
            .is_empty()
    );

    // Foreign workspace or account scope returns empty without leaking active workspace docs.
    let other_ws = DocScope {
        workspace_id: "other-ws".into(),
        ..local_scope.clone()
    };
    assert!(app.update(|cx| dir.list_docs(&other_ws, cx)).is_empty());
    let foreign_account = DocScope {
        account: Some(AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "bob".into(),
        }),
        ..local_scope
    };
    assert!(
        app.update(|cx| dir.list_docs(&foreign_account, cx))
            .is_empty()
    );
}

#[test]
fn sidebar_nav_item_renders_above_settings_opens_full_pane_and_clears_cache_on_switch_or_sign_out()
{
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
    let visible_flag = Rc::new(Cell::new(true));
    let visible_cb = visible_flag.clone();
    let builds = Rc::new(Cell::new(0usize));
    let builds_cb = builds.clone();

    let render = || {
        app.update(|cx| {
            handle.update(cx, |_, _, cx| cx.notify()).unwrap();
        });
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();
    };

    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                let mut slots = WindowContributions { shell };
                // Unprefixed ID is rejected; duplicate ID replaces the previous registration.
                slots.add_sidebar_nav_item(SidebarNavItem {
                    id: "unprefixed.nav",
                    label: "Ignored",
                    label_in: None,
                    icon: icons::INFORMATION,
                    visible: None,
                    build: Rc::new(|_, cx| cx.new(|_| NavPanel).into()),
                });
                let item = SidebarNavItem {
                    id: "contrib.workspace_view",
                    label: "Workspace Panel",
                    label_in: Some(nav_label_in),
                    icon: icons::INFORMATION,
                    visible: Some(Rc::new(move |_, _| visible_cb.get())),
                    build: Rc::new(move |_, cx| {
                        builds_cb.set(builds_cb.get() + 1);
                        cx.new(|_| NavPanel).into()
                    }),
                };
                slots.add_sidebar_nav_item(item.clone());
                slots.add_sidebar_nav_item(item);
            })
            .unwrap()
    });
    render();

    // Verify placement between Journals and Settings, and absence of unprefixed entry.
    let elements = app.update(|cx| {
        handle
            .update(cx, |_, window, _| window.frame_snapshot().elements.clone())
            .unwrap()
    });
    assert!(!elements.contains_key("unprefixed.nav"));
    let nav_el = &elements["contrib.workspace_view"];
    let journals_y = elements["desktop.sidebar.journals"].bounds.y;
    let settings_y = elements["desktop.sidebar.settings"].bounds.y;
    assert!(journals_y < nav_el.bounds.y && nav_el.bounds.y < settings_y);
    assert_eq!(nav_el.text.as_deref(), Some("Workspace Panel"));

    // Click the contributed sidebar nav row to open its full-pane view.
    let click_at = point(
        px(nav_el.bounds.x + nav_el.bounds.width * 0.5),
        px(nav_el.bounds.y + nav_el.bounds.height * 0.5),
    );
    window.simulate_click(click_at);
    render();

    let (active_route, painted) = app.update(|cx| {
        handle
            .update(cx, |shell, window, _| {
                let pane = window.frame_snapshot().elements["desktop.pane.0"].bounds;
                let frame = window.render_to_image().expect("render contributed pane");
                let painted = frame.enumerate_pixels().any(|(x, y, pixel)| {
                    (x as f32) >= pane.x
                        && (x as f32) < pane.x + pane.width
                        && (y as f32) >= pane.y
                        && (y as f32) < pane.y + pane.height
                        && pixel.0[..3] == NAV_PANEL_RGB
                });
                (shell.state.split.active().active_route().clone(), painted)
            })
            .unwrap()
    });
    assert_eq!(
        active_route,
        DesktopRoute::Contributed("contrib.workspace_view".into())
    );
    assert!(painted);
    assert_eq!(builds.get(), 1);

    // Locale switch updates the nav row label without rebuilding the cached pane view.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.state.display_language = "zh-Hans".into();
                cx.notify();
            })
            .unwrap()
    });
    render();
    let zh_label = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                window.frame_snapshot().elements["contrib.workspace_view"]
                    .text
                    .clone()
            })
            .unwrap()
    });
    assert_eq!(zh_label.as_deref(), Some("工作台扩展"));
    assert_eq!(builds.get(), 1);

    // Back / Forward pane navigation preserves the contributed route and reuses cached view.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(shell.state.split.active_mut().go_back());
                cx.notify();
            })
            .unwrap()
    });
    render();
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(shell.state.split.active_mut().go_forward());
                cx.notify();
            })
            .unwrap()
    });
    render();
    assert_eq!(builds.get(), 1);

    // Switching local workspace drops the previous workspace's cached nav view.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let second_ws = shell.state.store.append_local_workspace("Second".into());
                shell.state.store.switch_workspace(second_ws);
                shell.sync_contributions(cx);
                assert!(shell.contributions.nav_items[0].1.is_empty());
                shell.state.store.switch_workspace(0);
                cx.notify();
            })
            .unwrap()
    });
    render();
    assert_eq!(builds.get(), 2);

    // Cloud account sign-out drops cached nav views built under that account epoch.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let account = AccountScope {
                    origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                    user_id: "alice".into(),
                };
                let remote_scope = DocScope {
                    account: Some(account.clone()),
                    workspace_id: "remote-ws".into(),
                    doc_id: String::new(),
                };
                shell
                    .cloud
                    .access
                    .insert(account.clone(), AccountAccess::Active);
                shell.cloud.accounts.insert(
                    account.clone(),
                    DesktopCloudAccount {
                        profile: None,
                        workspaces: vec![RemoteWorkspace {
                            id: "remote-ws".into(),
                            name: "Remote".into(),
                            read_only: false,
                        }],
                    },
                );
                shell.cloud.session_epochs.insert(account.clone(), 5);
                let active_pane_id = shell.state.split.active().id;
                let cached = shell
                    .contributions
                    .nav_view(
                        active_pane_id,
                        "contrib.workspace_view",
                        remote_scope,
                        Some(5),
                        cx,
                    )
                    .expect("remote nav view");
                assert!(cached.entity_id() != ui::EntityId::from(0u64));
                shell
                    .cloud
                    .access
                    .insert(account.clone(), AccountAccess::SignedOut);
                shell.cloud.session_epochs.remove(&account);
                shell.sync_contributions(cx);
                assert!(
                    shell.contributions.nav_items[0]
                        .1
                        .iter()
                        .all(|view| view.scope.account.is_none())
                );
            })
            .unwrap()
    });

    // Split view mounts an independent `EntityId` per pane and drops the closed pane's cache.
    let (pane_0_id, pane_1_id) = app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let scope = shell.state.current_scope();
                shell.state.split.open_in_split(
                    scope,
                    DesktopRoute::Contributed("contrib.workspace_view".into()),
                    DocViewMode::Page,
                );
                let ids = (shell.state.split.panes[0].id, shell.state.split.panes[1].id);
                cx.notify();
                ids
            })
            .unwrap()
    });
    render();
    assert_ne!(pane_0_id, pane_1_id);
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let views = &shell.contributions.nav_items[0].1;
                let id_0 = views
                    .iter()
                    .find(|v| v.pane_id == pane_0_id)
                    .expect("pane 0 nav view")
                    .view
                    .entity_id();
                let id_1 = views
                    .iter()
                    .find(|v| v.pane_id == pane_1_id)
                    .expect("pane 1 nav view")
                    .view
                    .entity_id();
                assert_ne!(id_0, id_1);
                assert!(shell.state.split.close_pane(1));
                shell.sync_contributions(cx);
                assert!(
                    shell.contributions.nav_items[0]
                        .1
                        .iter()
                        .all(|v| v.pane_id != pane_1_id)
                );
                cx.notify();
            })
            .unwrap()
    });
    render();

    // Hiding the item via `visible` removes it from the sidebar and converges the route to `AllDocs`.
    visible_flag.set(false);
    render();
    let (hidden_has_row, converged_route) = app.update(|cx| {
        handle
            .update(cx, |shell, window, _| {
                (
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("contrib.workspace_view"),
                    shell.state.split.active().active_route().clone(),
                )
            })
            .unwrap()
    });
    assert!(!hidden_has_row);
    assert_eq!(converged_route, DesktopRoute::AllDocs);
}

struct CornerBadge;

impl Render for CornerBadge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div().w(px(36.0)).h(px(36.0)).bg(ui::rgb(0x2266ff))
    }
}

#[test]
fn corner_widget_mounts_bottom_right_and_shell_navigation_respects_visibility_and_modals() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
    let render = || {
        app.update(|cx| {
            handle.update(cx, |_, _, cx| cx.notify()).unwrap();
        });
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();
    };

    // With no corner widget registered, no corner widget element mounts.
    render();
    let has_default_corner = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .keys()
                    .any(|id| id.starts_with("desktop.corner_widget."))
            })
            .unwrap()
    });
    assert!(!has_default_corner);

    let corner_visible = Rc::new(Cell::new(true));
    let corner_visible_cb = corner_visible.clone();
    let tab_visible = Rc::new(Cell::new(true));
    let tab_visible_cb = tab_visible.clone();
    let nav_visible = Rc::new(Cell::new(true));
    let nav_visible_cb = nav_visible.clone();
    let corner_builds = Rc::new(Cell::new(0usize));
    let corner_builds_cb = corner_builds.clone();

    let (nav, other_doc) = app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let first_doc = shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .unwrap()
                    .to_owned();
                let other_doc = shell
                    .state
                    .store
                    .docs
                    .values()
                    .find(|d| d.meta.id != first_doc && !d.meta.trashed)
                    .map(|d| d.meta.id.clone())
                    .unwrap();
                let mut slots = WindowContributions { shell };
                // Unprefixed corner widget is ignored.
                slots.add_corner_widget(CornerWidget {
                    id: "unprefixed.corner",
                    visible: None,
                    build: Rc::new(|_, cx| cx.new(|_| CornerBadge).into()),
                });
                slots.add_corner_widget(CornerWidget {
                    id: "contrib.corner",
                    visible: Some(Rc::new(move |state, _| {
                        corner_visible_cb.get()
                            && state.active_sidebar_tab != Some("contrib.side_tab")
                            && state.active_nav_item != Some("contrib.full_nav")
                            && state.trailing_nav_item != Some("contrib.full_nav")
                    })),
                    build: Rc::new(move |_, cx| {
                        corner_builds_cb.set(corner_builds_cb.get() + 1);
                        cx.new(|_| CornerBadge).into()
                    }),
                });
                slots.add_sidebar_tab(SidebarTab {
                    id: "contrib.side_tab",
                    label: "Side Tab",
                    label_in: None,
                    icon: icons::INFORMATION,
                    placement: SidebarTabPlacement::AfterBuiltIn,
                    visible: Some(Rc::new(move |_, _| tab_visible_cb.get())),
                    build: Rc::new(|_, cx| cx.new(|_| NavPanel).into()),
                });
                slots.add_sidebar_nav_item(SidebarNavItem {
                    id: "contrib.full_nav",
                    label: "Full Nav",
                    label_in: None,
                    icon: icons::INFORMATION,
                    visible: Some(Rc::new(move |_, _| nav_visible_cb.get())),
                    build: Rc::new(|_, cx| cx.new(|_| NavPanel).into()),
                });
                let nav = slots.navigation();
                cx.notify();
                (nav, other_doc)
            })
            .unwrap()
    });
    render();

    // Corner widget mounts in bottom-right of `desktop.workbench`.
    let (wb, badge, has_unprefixed) = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let els = &window.frame_snapshot().elements;
                (
                    els["desktop.workbench"].bounds,
                    els["desktop.corner_widget.contrib.corner"].bounds,
                    els.contains_key("desktop.corner_widget.unprefixed.corner"),
                )
            })
            .unwrap()
    });
    assert!(!has_unprefixed);
    assert_eq!(corner_builds.get(), 1);
    assert!(badge.x > wb.x + wb.width * 0.5);
    assert!(badge.y > wb.y + wb.height * 0.5);

    // Hiding via `visible` unmounts the corner widget.
    corner_visible.set(false);
    render();
    let hidden = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.corner_widget.contrib.corner")
            })
            .unwrap()
    });
    assert!(hidden);

    // `ShellNavigation::open_sidebar_tab` opens a visible contributed tab on a document route,
    // and `CornerState::active_sidebar_tab` hides the corner widget while that tab is shown.
    corner_visible.set(true);
    render();
    assert!(!app.update(|cx| nav.open_sidebar_tab("contrib.missing", cx)));
    assert!(app.update(|cx| nav.open_sidebar_tab("contrib.side_tab", cx)));
    render();
    let (inspector_tab, corner_hidden_for_tab) = app.update(|cx| {
        handle
            .update(cx, |s, window, _| {
                (
                    s.state.inspector_tab,
                    !window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.corner_widget.contrib.corner"),
                )
            })
            .unwrap()
    });
    assert_eq!(
        inspector_tab,
        Some(DocInspectorTab::Contributed("contrib.side_tab"))
    );
    assert!(corner_hidden_for_tab);

    // `ShellNavigation::open_nav_item` navigates active pane, closes right sidebar when requested,
    // and `CornerState::active_nav_item` keeps the corner widget hidden.
    assert!(!app.update(|cx| nav.open_nav_item("contrib.missing", true, cx)));
    assert!(app.update(|cx| nav.open_nav_item("contrib.full_nav", true, cx)));
    render();
    let (route_after_nav, inspector_after_nav, corner_hidden_for_nav) = app.update(|cx| {
        handle
            .update(cx, |s, window, _| {
                (
                    s.state.split.active().active_route().clone(),
                    s.state.inspector_tab,
                    !window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.corner_widget.contrib.corner"),
                )
            })
            .unwrap()
    });
    assert_eq!(
        route_after_nav,
        DesktopRoute::Contributed("contrib.full_nav".into())
    );
    assert_eq!(inspector_after_nav, None);
    assert!(corner_hidden_for_nav);

    // On a non-doc route, `open_sidebar_tab` safely no-ops.
    assert!(!app.update(|cx| nav.open_sidebar_tab("contrib.side_tab", cx)));

    // `ShellNavigation::open_doc` opens an existing doc, rejects unknown IDs, and restores the
    // corner widget on the document route.
    assert!(!app.update(|cx| nav.open_doc("nonexistent-doc", cx)));
    assert!(app.update(|cx| nav.open_doc(&other_doc, cx)));
    render();
    let (doc_route, corner_restored) = app.update(|cx| {
        handle
            .update(cx, |s, window, _| {
                (
                    s.state.split.active().active_route().clone(),
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.corner_widget.contrib.corner"),
                )
            })
            .unwrap()
    });
    assert_eq!(doc_route, DesktopRoute::Doc(other_doc.clone()));
    assert!(corner_restored);

    // When a trailing split pane shows `contrib.full_nav` while pane 0 is active on a doc,
    // `CornerState::trailing_nav_item` hides the corner widget.
    app.update(|cx| {
        handle
            .update(cx, |s, _, cx| {
                let scope = s.state.current_scope();
                s.state.split.open_in_split(
                    scope,
                    DesktopRoute::Contributed("contrib.full_nav".into()),
                    DocViewMode::Page,
                );
                s.state.split.focus_pane(0);
                cx.notify();
            })
            .unwrap()
    });
    render();
    let hidden_for_trailing = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.corner_widget.contrib.corner")
            })
            .unwrap()
    });
    assert!(hidden_for_trailing);
    app.update(|cx| {
        handle
            .update(cx, |s, _, cx| {
                assert!(s.state.split.close_pane(1));
                cx.notify();
            })
            .unwrap()
    });
    render();

    // On a trashed document page, the corner widget lifts above `desktop.trash.footer` so it
    // never occludes `desktop.trash.footer.delete`.
    app.update(|cx| {
        handle
            .update(cx, |s, _, cx| {
                assert!(s.state.store.trash_doc(&other_doc, 1));
                cx.notify();
            })
            .unwrap()
    });
    render();
    let (corner_bounds, footer_bounds) = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let els = &window.frame_snapshot().elements;
                (
                    els["desktop.corner_widget.contrib.corner"].bounds,
                    els["desktop.trash.footer"].bounds,
                )
            })
            .unwrap()
    });
    assert!(
        corner_bounds.y + corner_bounds.height <= footer_bounds.y,
        "corner widget {:?} overlapped trash footer {:?}",
        corner_bounds,
        footer_bounds
    );

    // Hidden tab / nav item return `false` with no side effects.
    tab_visible.set(false);
    nav_visible.set(false);
    assert!(!app.update(|cx| nav.open_sidebar_tab("contrib.side_tab", cx)));
    assert!(!app.update(|cx| nav.open_nav_item("contrib.full_nav", true, cx)));
    tab_visible.set(true);
    nav_visible.set(true);

    // When a shell modal is open, every `ShellNavigation` method safely no-ops.
    app.update(|cx| {
        handle
            .update(cx, |s, _, cx| {
                s.state.quick_search.open = true;
                cx.notify();
            })
            .unwrap()
    });
    assert!(!app.update(|cx| nav.open_sidebar_tab("contrib.side_tab", cx)));
    assert!(!app.update(|cx| nav.open_nav_item("contrib.full_nav", true, cx)));
    assert!(!app.update(|cx| nav.open_doc(&other_doc, cx)));
}

#[test]
fn shell_navigation_center_peek_opens_docs_switches_targets_and_guards_overlays() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let page_doc = state.store.create_doc("Page Note", DocMode::Page, None, 10);
    let board_doc = state.store.create_doc("Board", DocMode::Edgeless, None, 11);
    let trashed_doc = state.store.create_doc("Trashed", DocMode::Page, None, 12);
    assert!(state.store.trash_doc(&trashed_doc, 13));
    state.navigate_active_pane(DesktopRoute::AllDocs);

    let (_, app, handle, hw) = open_test_shell(state, 1280, 800);
    let is_all = |s: &DesktopShellView| {
        matches!(s.state.split.active().active_route(), DesktopRoute::AllDocs)
    };
    let nav = app.update(|cx| {
        let nav = handle
            .update(cx, |shell, _, _| {
                shell.state.inspector_tab = Some(DocInspectorTab::Outline);
                let mut slots = WindowContributions { shell };
                slots.add_sidebar_nav_item(SidebarNavItem {
                    id: "contrib.peek_nav",
                    label: "Peek Nav",
                    label_in: None,
                    icon: icons::INFORMATION,
                    visible: None,
                    build: Rc::new(|_, cx| cx.new(|_| NavPanel).into()),
                });
                slots.navigation()
            })
            .unwrap();
        assert!(!nav.open_nav_item_in("contrib.peek_nav", ShellOpenMode::CenterPeek, true, cx));
        assert!(!nav.open_doc_in("missing-doc", ShellOpenMode::CenterPeek, cx));
        handle
            .update(cx, |s, _, _| {
                assert!(!s.state.peek_view.is_open() && is_all(s));
                assert_eq!(s.state.inspector_tab, Some(DocInspectorTab::Outline));
            })
            .unwrap();
        nav
    });
    let peek = |id: &str, cx: &mut App| nav.open_doc_in(id, ShellOpenMode::CenterPeek, cx);

    for (case, doc_id, expect_edgeless) in [
        ("page", page_doc.as_str(), false),
        ("edgeless", board_doc.as_str(), true),
        ("trashed", trashed_doc.as_str(), false),
    ] {
        app.update(|cx| assert!(peek(doc_id, cx), "{case}"));
        hw.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |s, _, cx| {
                    assert!(s.state.peek_view.is_open() && is_all(s), "{case}");
                    assert_eq!(s.state.peek_view.doc_id.as_deref(), Some(doc_id), "{case}");
                    assert_eq!(s.state.peek_view.mode, None, "{case}");
                    if expect_edgeless {
                        let peek_ent = s.editor_host().peek_entity().expect("peek editor");
                        let mode = peek_ent.read(cx).mode();
                        assert_eq!(mode, playground::PlaygroundMode::Edgeless, "{case}");
                    }
                })
                .unwrap();
            assert!(!peek(&page_doc, cx), "{case}: blocked while peek open");
            handle
                .update(cx, |s, _, _| {
                    assert_eq!(s.state.peek_view.doc_id.as_deref(), Some(doc_id), "{case}");
                    s.state.peek_view.close();
                })
                .unwrap();
        });
    }
    app.update(|cx| {
        handle
            .update(cx, |s, _, cx| {
                let _r = s.rendering_contributions();
                assert!(!peek(&page_doc, cx) && !s.state.peek_view.is_open());
                s.state.quick_search.open = true;
            })
            .unwrap();
        assert!(!peek(&page_doc, cx));
        let open = handle
            .read_with(cx, |s, _| s.state.peek_view.is_open())
            .unwrap();
        assert!(!open);
    });
}

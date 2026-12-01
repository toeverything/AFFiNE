use super::*;

#[test]
fn native_desktop_plain_navigation_preserves_tab_id_and_back_history() {
    use crate::DesktopRoute;

    let app = TestShell::new();
    let (initial_tab_id, initial_doc, other_doc) = app.shell(|view, _, _| {
        assert!(!view.state.web_chrome);
        let pane = &view.state.split.panes[0];
        assert_eq!(pane.tabs.len(), 1);
        let initial_doc = pane
            .active_route()
            .doc_id()
            .expect("initial doc")
            .to_owned();
        let other_doc = view
            .state
            .store
            .favorite_docs()
            .into_iter()
            .find(|doc| doc.id != initial_doc)
            .expect("other favorite doc")
            .id
            .clone();
        (pane.active_tab().id, initial_doc, other_doc)
    });

    // 1. Plain click on sidebar document row navigates in place and keeps tab_id + Back history.
    app.save_evidence("before-sidebar.png");
    app.click(&format!("desktop.sidebar.fav.{other_doc}"));
    app.save_evidence("after-sidebar-plain-click.png");
    app.shell(|view, _, _| {
        let pane = &view.state.split.panes[0];
        assert_eq!(pane.tabs.len(), 1);
        assert_eq!(pane.active_tab().id, initial_tab_id);
        assert_eq!(pane.active_route(), &DesktopRoute::Doc(other_doc.clone()));
        assert!(pane.can_go_back());
    });
    app.click("desktop.topbar.nav_back");
    app.shell(|view, _, _| {
        let pane = &view.state.split.panes[0];
        assert_eq!(pane.tabs.len(), 1);
        assert_eq!(pane.active_tab().id, initial_tab_id);
        assert_eq!(pane.active_route(), &DesktopRoute::Doc(initial_doc.clone()));
    });

    // 2. Direct open_doc_in_active_pane (used by lists/references) navigates in place.
    app.click("desktop.sidebar.all_docs");
    app.shell(|view, _, cx| {
        view.state.open_doc_in_active_pane(&other_doc);
        cx.notify();
    });
    app.frame();
    app.shell(|view, _, _| {
        let pane = &view.state.split.panes[0];
        assert_eq!(pane.tabs.len(), 1);
        assert_eq!(pane.active_tab().id, initial_tab_id);
        assert_eq!(pane.active_route(), &DesktopRoute::Doc(other_doc.clone()));
        assert!(pane.can_go_back());
    });
    app.click("desktop.topbar.nav_back");
    app.shell(|view, _, _| {
        let pane = &view.state.split.panes[0];
        assert_eq!(pane.tabs.len(), 1);
        assert_eq!(pane.active_tab().id, initial_tab_id);
        assert_eq!(pane.active_route(), &DesktopRoute::AllDocs);
    });

    // 3. New document creation navigates active tab in place with Back history.
    app.click("desktop.sidebar.new_page");
    let created_doc = app.shell(|view, _, _| {
        let pane = &view.state.split.panes[0];
        assert_eq!(pane.tabs.len(), 1);
        assert_eq!(pane.active_tab().id, initial_tab_id);
        assert!(pane.can_go_back());
        pane.active_route()
            .doc_id()
            .expect("created document")
            .to_owned()
    });
    assert_ne!(created_doc, other_doc);
    app.click("desktop.topbar.nav_back");
    app.shell(|view, _, _| {
        let pane = &view.state.split.panes[0];
        assert_eq!(pane.tabs.len(), 1);
        assert_eq!(pane.active_tab().id, initial_tab_id);
        assert_eq!(pane.active_route(), &DesktopRoute::AllDocs);
    });

    // 4. Right split pane (active_pane == 1) also navigates in place in both chrome modes.
    for web_chrome in [false, true] {
        let split_tab_id = app.shell(|view, _, cx| {
            view.state.web_chrome = web_chrome;
            view.state.open_doc_in_split(&initial_doc);
            let pane = view.state.split.active();
            let id = pane.active_tab().id;
            view.state.open_doc_in_active_pane(&other_doc);
            cx.notify();
            id
        });
        app.frame();
        app.shell(|view, _, _| {
            let split = &view.state.split;
            assert_eq!(split.active_pane, 1);
            let right = split.active();
            assert_eq!(right.tabs.len(), 1);
            assert_eq!(right.active_tab().id, split_tab_id);
            assert_eq!(right.active_route(), &DesktopRoute::Doc(other_doc.clone()));
            assert!(right.can_go_back());
            assert!(view.state.split.close_pane(1));
        });
    }

    // 5. Cross-mode in-place navigation restores DocViewMode on Back / Forward and keeps tab_id.
    app.shell(|view, _, cx| {
        use crate::DocViewMode;
        use affine_store::directory::DocMode;

        view.state.web_chrome = false;
        view.state.open_doc_in_active_pane(&initial_doc);
        assert_eq!(view.state.split.active().active_mode(), DocViewMode::Page);
        assert!(
            view.state
                .store
                .set_doc_default_mode(&other_doc, DocMode::Edgeless)
        );
        view.state.open_doc_in_active_pane(&other_doc);
        let pane = view.state.split.active();
        assert_eq!(pane.active_route(), &DesktopRoute::Doc(other_doc.clone()));
        assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
        assert_eq!(pane.active_tab().id, initial_tab_id);
        cx.notify();
    });
    app.frame();
    app.click("desktop.topbar.nav_back");
    app.shell(|view, _, _| {
        use crate::DocViewMode;
        let pane = view.state.split.active();
        assert_eq!(pane.active_tab().id, initial_tab_id);
        assert_eq!(pane.active_route(), &DesktopRoute::Doc(initial_doc.clone()));
        assert_eq!(pane.active_mode(), DocViewMode::Page);
    });
    app.click("desktop.topbar.nav_forward");
    app.shell(|view, _, _| {
        use crate::DocViewMode;
        let pane = view.state.split.active();
        assert_eq!(pane.active_tab().id, initial_tab_id);
        assert_eq!(pane.active_route(), &DesktopRoute::Doc(other_doc.clone()));
        assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
        assert!(view.state.go_back());
        assert_eq!(
            view.state.split.active().active_route(),
            &DesktopRoute::Doc(initial_doc.clone())
        );
        assert_eq!(view.state.split.active().active_mode(), DocViewMode::Page);
        assert!(view.state.go_forward());
        assert_eq!(
            view.state.split.active().active_route(),
            &DesktopRoute::Doc(other_doc.clone())
        );
        assert_eq!(
            view.state.split.active().active_mode(),
            DocViewMode::Edgeless
        );
    });
}

#[test]
fn sidebar_tree_rows_handle_modifiers_and_middle_click_pairing() {
    use crate::DesktopRoute;

    #[derive(Clone, Copy)]
    enum TargetKind {
        Doc,
        Collection,
        Tag,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Outcome {
        InPlace,
        Peek,
        NewTab,
        Split,
    }

    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    let platform = Modifiers {
        platform: true,
        ..Modifiers::default()
    };
    let control = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };

    let cases = [
        (
            1280,
            TargetKind::Doc,
            MouseButton::Left,
            Modifiers::default(),
            Outcome::InPlace,
        ),
        (
            1280,
            TargetKind::Doc,
            MouseButton::Left,
            shift,
            Outcome::Peek,
        ),
        (
            1280,
            TargetKind::Doc,
            MouseButton::Left,
            platform,
            Outcome::NewTab,
        ),
        (
            1280,
            TargetKind::Doc,
            MouseButton::Left,
            control,
            Outcome::NewTab,
        ),
        (
            1280,
            TargetKind::Doc,
            MouseButton::Middle,
            Modifiers::default(),
            Outcome::NewTab,
        ),
        (
            1280,
            TargetKind::Doc,
            MouseButton::Left,
            alt,
            Outcome::Split,
        ),
        (640, TargetKind::Doc, MouseButton::Left, alt, Outcome::Split),
        (
            639,
            TargetKind::Doc,
            MouseButton::Left,
            alt,
            Outcome::InPlace,
        ),
        (
            1280,
            TargetKind::Collection,
            MouseButton::Left,
            Modifiers::default(),
            Outcome::InPlace,
        ),
        (
            1280,
            TargetKind::Collection,
            MouseButton::Left,
            platform,
            Outcome::NewTab,
        ),
        (
            1280,
            TargetKind::Collection,
            MouseButton::Middle,
            Modifiers::default(),
            Outcome::NewTab,
        ),
        (
            1280,
            TargetKind::Collection,
            MouseButton::Left,
            alt,
            Outcome::Split,
        ),
        (
            639,
            TargetKind::Collection,
            MouseButton::Left,
            alt,
            Outcome::InPlace,
        ),
        (
            1280,
            TargetKind::Tag,
            MouseButton::Left,
            Modifiers::default(),
            Outcome::InPlace,
        ),
        (
            1280,
            TargetKind::Tag,
            MouseButton::Left,
            platform,
            Outcome::NewTab,
        ),
        (
            1280,
            TargetKind::Tag,
            MouseButton::Left,
            control,
            Outcome::NewTab,
        ),
        (
            1280,
            TargetKind::Tag,
            MouseButton::Middle,
            Modifiers::default(),
            Outcome::NewTab,
        ),
        (
            1280,
            TargetKind::Tag,
            MouseButton::Left,
            alt,
            Outcome::Split,
        ),
        (
            639,
            TargetKind::Tag,
            MouseButton::Left,
            alt,
            Outcome::InPlace,
        ),
    ];

    for (width, kind, button, modifiers, outcome) in cases {
        let app = TestShell::at_width(width, false);
        app.shell(|view, _, cx| {
            if matches!(kind, TargetKind::Tag) {
                view.state.sidebar.expanded_sections = [crate::SidebarSection::Tags].into();
            }
            view.state.sidebar.open = true;
            cx.notify();
        });
        app.frame();
        let (row_id, expected_route, initial_route, initial_tab_id, doc_id, expected_doc_mode) =
            app.shell(|view, _, _| {
                let pane = &view.state.split.panes[0];
                let initial_route = pane.active_route().clone();
                let initial_doc = initial_route.doc_id().unwrap_or("").to_owned();
                let initial_tab_id = pane.active_tab().id;
                let doc = view
                    .state
                    .store
                    .favorite_docs()
                    .into_iter()
                    .find(|doc| doc.id != initial_doc)
                    .expect("other favorite doc")
                    .id
                    .clone();
                let expected_doc_mode = view.state.openable_doc_mode(&doc);
                let col = view.state.store.collections[0].id.clone();
                let tag = view.state.store.views().tags[0].definition.id.clone();
                match kind {
                    TargetKind::Doc => (
                        format!("desktop.sidebar.fav.{doc}"),
                        DesktopRoute::Doc(doc.clone()),
                        initial_route,
                        initial_tab_id,
                        doc,
                        expected_doc_mode,
                    ),
                    TargetKind::Collection => (
                        format!("desktop.sidebar.col.{col}"),
                        DesktopRoute::Collection(col),
                        initial_route,
                        initial_tab_id,
                        doc,
                        None,
                    ),
                    TargetKind::Tag => (
                        format!("desktop.sidebar.tag.{tag}"),
                        DesktopRoute::Tag(tag),
                        initial_route,
                        initial_tab_id,
                        doc,
                        None,
                    ),
                }
            });

        let focus_handle = (outcome == Outcome::NewTab).then(|| {
            app.shell(|view, window, cx| {
                use ui::Focusable;
                let handle = view.focus_handle(cx);
                window.focus(&handle, cx);
                handle
            })
        });
        app.press(&row_id, button, modifiers);
        if width == 1280
            && matches!(kind, TargetKind::Doc)
            && button == MouseButton::Left
            && modifiers == platform
        {
            app.save_evidence("after-sidebar-cmd-click.png");
        }
        if width == 1280
            && matches!(kind, TargetKind::Doc)
            && button == MouseButton::Left
            && modifiers == alt
        {
            app.save_evidence("after-sidebar-alt-click.png");
        }

        let case = format!("{width} {button:?} {modifiers:?}");
        app.shell(|view, window, cx| {
            let split = &view.state.split;
            let pane0 = &split.panes[0];
            match outcome {
                Outcome::InPlace => {
                    assert_eq!(pane0.tabs.len(), 1, "{case}");
                    assert_eq!(pane0.active_tab().id, initial_tab_id, "{case}");
                    assert_eq!(split.panes.len(), 1, "{case}");
                    assert_eq!(pane0.active_route(), &expected_route, "{case}");
                    assert!(!view.state.peek_view.is_open(), "{case}");
                    assert!(pane0.can_go_back(), "{case}");
                }
                Outcome::Peek => {
                    assert_eq!(pane0.tabs.len(), 1, "{case}");
                    assert_eq!(pane0.active_tab().id, initial_tab_id, "{case}");
                    assert_eq!(split.panes.len(), 1, "{case}");
                    assert_eq!(pane0.active_route(), &initial_route, "{case}");
                    assert_eq!(
                        view.state.peek_view.doc_id.as_deref(),
                        Some(doc_id.as_str())
                    );
                }
                Outcome::NewTab => {
                    assert_eq!(pane0.tabs.len(), 2, "{case}");
                    assert_eq!(pane0.active_tab().id, initial_tab_id, "{case}");
                    assert_eq!(split.panes.len(), 1, "{case}");
                    assert_eq!(split.active_pane, 0, "{case}");
                    assert_eq!(pane0.active_route(), &initial_route, "{case}");
                    assert_eq!(pane0.tabs[1].route, expected_route, "{case}");
                    assert_ne!(pane0.tabs[1].id, initial_tab_id, "{case}");
                    if let Some(mode) = expected_doc_mode {
                        assert_eq!(pane0.tabs[1].mode, mode, "{case}");
                    }
                    assert!(!view.state.peek_view.is_open(), "{case}");
                    assert_eq!(window.focused(cx).as_ref(), focus_handle.as_ref(), "{case}");
                }
                Outcome::Split => {
                    assert_eq!(pane0.tabs.len(), 1, "{case}");
                    assert_eq!(split.panes.len(), 2, "{case}");
                    assert_eq!(split.active_pane, 1, "{case}");
                    assert_eq!(split.panes[1].active_route(), &expected_route, "{case}");
                    assert!(!view.state.peek_view.is_open(), "{case}");
                }
            }
        });
        if outcome == Outcome::NewTab {
            let ws_id = app.shell(|view, _, _| view.state.store.active_workspace().id.clone());
            let saved_tabs = app
                .storage
                .tabs(&ws_id)
                .expect("background tab persisted immediately");
            let mut restored = DesktopAppState::open_local(
                &app.storage.updates.0.borrow(),
                ThemeMode::Light,
                "2026-12-02",
                321,
            )
            .expect("persisted workspace")
            .0;
            restored.restore_saved_tabs(|id| (id == ws_id).then(|| saved_tabs.clone()));
            let restored0 = &restored.split.panes[0];
            assert_eq!(restored0.tabs.len(), 2, "{case}");
            assert_eq!(restored0.active_tab().route, initial_route, "{case}");
            assert_eq!(restored0.tabs[1].route, expected_route, "{case}");
        }
    }

    // Background tabs preserve active_pane != 0 and window focus while updating panes[0].
    let app = TestShell::new();
    let (fav_row, fav_route, right_route, pane0_tab_id, focus_handle) =
        app.shell(|view, window, cx| {
            let initial_route = view.state.split.panes[0].active_route().clone();
            let initial_doc = initial_route.doc_id().unwrap_or("").to_owned();
            let other_doc = view
                .state
                .store
                .favorite_docs()
                .into_iter()
                .find(|doc| doc.id != initial_doc)
                .expect("other favorite doc")
                .id
                .clone();
            view.state.open_doc_in_split(&other_doc);
            let pane0_tab_id = view.state.split.panes[0].active_tab().id;
            let right_route = view.state.split.panes[1].active_route().clone();
            let focus_handle = {
                use ui::Focusable;
                let handle = view.focus_handle(cx);
                window.focus(&handle, cx);
                handle
            };
            cx.notify();
            (
                format!("desktop.sidebar.fav.{other_doc}"),
                DesktopRoute::Doc(other_doc),
                right_route,
                pane0_tab_id,
                focus_handle,
            )
        });
    app.frame();
    app.press(&fav_row, MouseButton::Middle, Modifiers::default());
    app.shell(|view, window, cx| {
        let split = &view.state.split;
        assert_eq!(split.panes.len(), 2);
        assert_eq!(split.active_pane, 1);
        assert_eq!(split.panes[1].active_route(), &right_route);
        assert_eq!(split.panes[0].tabs.len(), 2);
        assert_eq!(split.panes[0].active_tab().id, pane0_tab_id);
        assert_eq!(split.panes[0].tabs[1].route, fav_route);
        assert_eq!(window.focused(cx).as_ref(), Some(&focus_handle));
    });

    // Middle-button press on a row followed by pointer exit and release cancels auxclick.
    let app = TestShell::new();
    let (fav_row, col_row, initial_route, initial_tab_id) = app.shell(|view, _, _| {
        let pane = &view.state.split.panes[0];
        let initial_route = pane.active_route().clone();
        let initial_doc = initial_route.doc_id().unwrap_or("").to_owned();
        let doc = view
            .state
            .store
            .favorite_docs()
            .into_iter()
            .find(|doc| doc.id != initial_doc)
            .expect("other favorite doc")
            .id
            .clone();
        let col = view.state.store.collections[0].id.clone();
        (
            format!("desktop.sidebar.fav.{doc}"),
            format!("desktop.sidebar.col.{col}"),
            initial_route,
            pane.active_tab().id,
        )
    });
    let outside = point(px(900.0), px(400.0));
    for row in [fav_row, col_row] {
        let pos = app.center(&row);
        app.move_pointer(pos);
        app.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                position: pos,
                button: MouseButton::Middle,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        app.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: outside,
                pressed_button: Some(MouseButton::Middle),
                modifiers: Modifiers::default(),
            }));
        app.frame();
        app.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                position: outside,
                button: MouseButton::Middle,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        app.frame();
        app.shell(|view, _, _| {
            let split = &view.state.split;
            assert_eq!(split.panes.len(), 1);
            assert_eq!(split.panes[0].tabs.len(), 1);
            assert_eq!(split.panes[0].active_tab().id, initial_tab_id);
            assert_eq!(split.panes[0].active_route(), &initial_route);
        });
    }
}

use super::*;

#[test]
fn web_sidebar_starts_at_the_top_and_has_one_collapse_control() {
    let app = TestShell::at_width(1280, true);
    app.shell(|_, window, _| {
        let frame = window.frame_snapshot();
        assert_eq!(frame.elements["desktop.sidebar"].bounds.y, 0.0);
        assert!(
            frame.elements["desktop.sidebar.workspace_switcher"]
                .bounds
                .y
                < 52.0
        );
        assert!(!frame.elements.contains_key("desktop.sidebar.collapse"));
        assert!(!frame.elements.contains_key("desktop.topbar.sidebar_toggle"));
    });
    app.click("desktop.sidebar.switch");
    app.shell(|shell, _, _| assert!(!shell.state.sidebar.open));
    app.click("desktop.topbar.sidebar_toggle");
    app.shell(|shell, _, _| assert!(shell.state.sidebar.open));
}

#[test]
fn sidebar_menus_anchor_below_their_triggers_and_dismiss_in_each_layout() {
    for (width, web_chrome) in [(1280, false), (1280, true), (390, true)] {
        let app = TestShell::at_width(width, web_chrome);
        app.shell(|view, _, cx| {
            view.state.editor_settings.ask_new_doc_mode = true;
            cx.notify();
        });
        app.frame();
        for (trigger, panel) in [
            (
                "desktop.sidebar.workspace_switcher",
                "desktop.sidebar.workspace_menu",
            ),
            (
                "desktop.sidebar.new_doc_options",
                "desktop.sidebar.new_doc_menu",
            ),
        ] {
            if !app.shell(|view, _, _| view.state.sidebar.open) {
                app.click("desktop.topbar.sidebar_toggle");
            }
            let bounds = |id: &str| {
                app.shell(|_, window, _| window.frame_snapshot().elements.get(id).map(|e| e.bounds))
            };
            app.click(trigger);
            assert_eq!(
                bounds(panel).unwrap().y,
                bounds(trigger).unwrap().bottom() + 4.0,
                "{width}px, web={web_chrome}, {panel}"
            );
            app.click(trigger);
            assert!(
                bounds(panel).is_none(),
                "pressing the trigger again closes its menu"
            );
            app.click(trigger);
            assert!(bounds(panel).is_some());
            app.window
                .simulate_click(point(px(width as f32 - 8.0), px(24.0)));
            app.frame();
            assert!(bounds(panel).is_none(), "clicking outside closes the menu");
        }
    }
}

#[test]
fn collapsed_sidebar_floats_without_moving_the_pane_and_closes_after_navigation() {
    // Web chrome collapses with the sidebar switch and expands with the pane header switch. The
    // native app tab strip keeps one switch for both.
    for (web, top, collapse, toggle) in [
        (
            true,
            52.0,
            "desktop.sidebar.switch",
            "desktop.topbar.sidebar_toggle",
        ),
        (
            false,
            92.0,
            "desktop.sidebar.collapse",
            "desktop.sidebar.collapse",
        ),
    ] {
        let app = TestShell::at_width(1280, web);
        let bounds = |id: &str| {
            app.shell(|_, window, _| window.frame_snapshot().elements.get(id).map(|el| el.bounds))
        };
        let floating = "desktop.sidebar.floating";
        app.click(collapse);
        let pane = bounds("desktop.pane.0");
        app.hover(toggle);
        assert!(bounds(floating).is_none(), "the collapse suppresses hover");
        app.move_pointer(point(px(100.0), px(20.0)));
        app.hover(toggle);
        let panel = bounds(floating).expect("floating sidebar");
        assert_eq!(
            (panel.x, panel.y, panel.width, panel.height),
            (4.0, top, 248.0, 792.0 - top)
        );
        assert_eq!(bounds("desktop.pane.0"), pane);
        assert!(bounds("desktop.sidebar.switch").is_none());

        app.move_pointer(point(px(268.0), px(200.0)));
        assert!(
            bounds(floating).is_some(),
            "the 20px margin keeps the panel open"
        );
        app.move_pointer(point(px(269.0), px(200.0)));
        assert!(bounds(floating).is_none());
        app.move_pointer(point(px(6.0), px(140.0)));
        assert!(bounds(floating).is_some(), "the left edge opens the panel");
        let doc = app.shell(|view, _, _| view.state().store.favorite_docs()[0].id.clone());
        app.click(&format!("desktop.sidebar.fav.{doc}"));
        assert!(bounds(floating).is_none());
        app.shell(|view, _, _| {
            assert_eq!(
                view.state.split.active().active_route().doc_id(),
                Some(doc.as_str())
            );
        });

        app.hover(toggle);
        assert!(bounds(floating).is_some());
        app.click("desktop.sidebar.all_docs");
        assert!(bounds(floating).is_none());
        app.shell(|view, _, _| {
            assert_eq!(
                view.state.split.active().active_route(),
                &crate::split_view::DesktopRoute::AllDocs
            );
        });

        app.hover(toggle);
        app.click(toggle);
        assert!(bounds(floating).is_none());
        app.shell(|view, _, _| assert!(view.state.sidebar.open));
    }
}

#[test]
fn floating_sidebar_keeps_popups_open_and_yields_to_modals_and_narrow_windows() {
    let app = TestShell::at_width(1280, true);
    let has =
        |id: &str| app.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id));
    let floating = "desktop.sidebar.floating";
    let toggle = "desktop.topbar.sidebar_toggle";
    let switcher = "desktop.sidebar.workspace_switcher";
    app.click("desktop.sidebar.switch");
    app.move_pointer(point(px(100.0), px(20.0)));
    app.hover(toggle);
    app.click(switcher);
    app.move_pointer(point(px(500.0), px(200.0)));
    assert!(has(floating) && has("desktop.sidebar.workspace_menu"));
    app.click(switcher);
    app.move_pointer(point(px(500.0), px(200.0)));
    assert!(!has(floating));

    for (trigger, modal) in [
        ("desktop.sidebar.quick_search", "desktop.qs.modal"),
        ("desktop.sidebar.settings", "desktop.settings.modal"),
    ] {
        app.hover(toggle);
        app.click(trigger);
        assert!(has(modal) && !has(floating));
        app.key("escape");
    }

    app.hover(toggle);
    assert!(has(floating));
    let mut window = app.window.clone();
    window.resize(size(px(767.0), px(800.0)));
    app.frame();
    assert!(!has(floating));
    app.hover(toggle);
    app.move_pointer(point(px(6.0), px(140.0)));
    assert!(!has(floating));
}

#[test]
fn sidebar_top_order_and_user_info_match_v027_layout() {
    use affine_client::{
        AccountAccess,
        remote::{
            AccountProfile, Notification, NotificationDocMode, NotificationKind, NotificationLevel,
            NotificationTarget, NotificationsPort, Page, PageQuery, RemoteFuture,
        },
    };
    use affine_store::AccountScope;

    struct StubNotifications(Vec<Notification>);
    impl NotificationsPort for StubNotifications {
        fn list_notifications<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Notification>> {
            let items = self.0.clone();
            Box::pin(async move {
                let total_count = items.len() as u32;
                Ok(Page {
                    items,
                    start_cursor: None,
                    end_cursor: None,
                    has_next_page: false,
                    total_count,
                })
            })
        }
        fn read_notification<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }
        fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }
    }

    let app = TestShell::at_width(1280, true);
    // Signed-out layout: WorkspaceSwitcher + UserInfo on top row, Search below,
    // then All docs -> Journals -> Settings (no Notifications).
    app.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        let ws = elements["desktop.sidebar.workspace_switcher"].bounds;
        let user = elements["sidebar-user-info"].bounds;
        let search = elements["desktop.sidebar.quick_search"].bounds;
        let all_docs = elements["desktop.sidebar.all_docs"].bounds;
        let journals = elements["desktop.sidebar.journals"].bounds;
        let settings = elements["desktop.sidebar.settings"].bounds;
        let scroll = elements["desktop.sidebar.scroll"].bounds;
        assert!(user.x >= ws.right() - 0.5);
        assert!((user.y - ws.y).abs() <= 4.0);
        assert!(search.y >= ws.bottom());
        assert!(all_docs.y >= search.bottom());
        assert!(journals.y > all_docs.y);
        assert!(settings.y > journals.y);
        assert!(settings.bottom() <= scroll.y);
        assert!(!elements.contains_key("desktop.notifications.trigger"));
    });

    // Signed-in layout with notifications port: Notifications sits between Journals and Settings,
    // and clicking it opens the popover anchored right of the sidebar aligned with the trigger.
    let scope = AccountScope {
        origin: "https://app.affine.pro".parse().expect("origin"),
        user_id: "lin".to_owned(),
    };
    app.shell(|view, _, cx| {
        view.cloud.active_scope = Some(scope.clone());
        view.cloud
            .access
            .insert(scope.clone(), AccountAccess::Active);
        view.cloud
            .accounts
            .entry(scope.clone())
            .or_default()
            .profile = Some(AccountProfile {
            id: "lin".to_owned(),
            email: Some("lin@example.com".to_owned()),
            name: Some("Lin Chen".to_owned()),
            avatar_url: None,
        });
        view.attach_collab_ports(
            crate::cloud::DesktopCollabPorts {
                notifications: Some(Box::new(StubNotifications(vec![Notification {
                    id: "n-1".to_owned(),
                    kind: NotificationKind::Mention,
                    level: NotificationLevel::Default,
                    read: false,
                    created_at_ms: 1_765_000_000_000,
                    updated_at_ms: 1_765_000_000_000,
                    target: NotificationTarget {
                        workspace_id: Some("ws-1".to_owned()),
                        workspace_name: Some("Product Design".to_owned()),
                        doc_id: Some("doc-1".to_owned()),
                        doc_title: Some("Release Spec".to_owned()),
                        doc_mode: Some(NotificationDocMode::Page),
                        ..Default::default()
                    },
                }]))),
                ..Default::default()
            },
            cx,
        );
        cx.notify();
    });
    app.frame();
    app.platform.run_until_parked();
    app.frame();
    app.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        let all_docs = elements["desktop.sidebar.all_docs"].bounds;
        let journals = elements["desktop.sidebar.journals"].bounds;
        let notif = elements["desktop.notifications.trigger"].bounds;
        let settings = elements["desktop.sidebar.settings"].bounds;
        let scroll = elements["desktop.sidebar.scroll"].bounds;
        assert!(all_docs.y < journals.y);
        assert!(journals.y < notif.y);
        assert!(notif.y < settings.y);
        assert!(settings.bottom() <= scroll.y);
    });

    app.click("desktop.notifications.trigger");
    app.platform.run_until_parked();
    app.frame();
    app.shell(|_, window, _| {
        let snap = window.frame_snapshot();
        let sidebar = snap.elements["desktop.sidebar"].bounds;
        let trigger = snap.elements["desktop.notifications.trigger"].bounds;
        let popover = snap.elements["desktop.notifications"].bounds;
        assert!(
            popover.x >= sidebar.right() + 7.5,
            "popover {popover:?} must anchor right of sidebar {sidebar:?}"
        );
        assert!(
            (popover.y - trigger.y).abs() <= 2.0,
            "popover {popover:?} must align vertically with trigger {trigger:?}"
        );
        assert!(
            snap.elements
                .contains_key("desktop.notifications.entry.n-1")
        );
        let violations = ui::audit_frame_snapshot(snap);
        assert!(violations.is_empty(), "{violations:?}");
    });

    app.key("escape");
    app.shell(|_, window, _| {
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.notifications")
        );
    });

    // Clicking signed-in UserInfo avatar opens the account menu and Escape closes it.
    app.click("sidebar-user-info");
    app.shell(|_, window, _| {
        let snap = window.frame_snapshot();
        assert!(snap.elements.contains_key("sidebar-user-menu"));
        let violations = ui::audit_frame_snapshot(snap);
        assert!(violations.is_empty(), "{violations:?}");
    });
    app.key("escape");
    app.shell(|_, window, _| {
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("sidebar-user-menu")
        );
    });
}

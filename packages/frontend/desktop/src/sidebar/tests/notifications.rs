use super::*;

#[test]
fn notifications_popover_busy_read_inline_retry_and_empty_header() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use affine_client::{
        AccountAccess,
        remote::{
            AccountProfile, Notification, NotificationDocMode, NotificationKind, NotificationLevel,
            NotificationTarget, NotificationsPort, Page, PageQuery, RemoteFuture,
        },
    };
    use affine_store::AccountScope;

    struct CountingNotifications {
        items: Vec<Notification>,
        list_calls: Arc<AtomicUsize>,
        read_calls: Arc<AtomicUsize>,
    }
    impl NotificationsPort for CountingNotifications {
        fn list_notifications<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a PageQuery,
        ) -> RemoteFuture<'a, Page<Notification>> {
            self.list_calls.fetch_add(1, Ordering::SeqCst);
            let items = self.items.clone();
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
            id: &'a str,
        ) -> RemoteFuture<'a, bool> {
            self.read_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(entry) = self.items.iter_mut().find(|n| n.id == id) {
                entry.read = true;
            }
            Box::pin(async { Ok(true) })
        }
        fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
            Box::pin(async { Ok(true) })
        }
    }

    let list_calls = Arc::new(AtomicUsize::new(0));
    let read_calls = Arc::new(AtomicUsize::new(0));
    let app = TestShell::at_width(1280, true);
    let scope = AccountScope {
        origin: "https://app.affine.pro".parse().expect("origin"),
        user_id: "lin".to_owned(),
    };
    let initial_route = app.shell(|view, _, cx| {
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
                notifications: Some(Box::new(CountingNotifications {
                    items: vec![Notification {
                        id: "n-busy".to_owned(),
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
                    }],
                    list_calls: Arc::clone(&list_calls),
                    read_calls: Arc::clone(&read_calls),
                })),
                ..Default::default()
            },
            cx,
        );
        cx.notify();
        view.state().split.active().active_route().clone()
    });
    app.frame();
    app.platform.run_until_parked();
    app.frame();

    app.click("desktop.notifications.trigger");
    app.platform.run_until_parked();
    app.frame();

    // The bulk action belongs to the menu. A busy inbox ignores a hovered row action.
    app.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        assert!(elements.contains_key("desktop.notifications.actions"));
        assert!(!elements.contains_key("desktop.notifications.read_all"));
    });
    let read_button_point = app.shell(|view, window, cx| {
        view.cloud.notifications.busy = true;
        cx.notify();
        let entry = window.frame_snapshot().elements["desktop.notifications.entry.n-busy"].bounds;
        point(px(entry.right() - 20.0), px(entry.bottom() - 18.0))
    });
    app.move_pointer(read_button_point);
    app.window.simulate_click(read_button_point);
    app.platform.run_until_parked();
    app.frame();

    // Popover stays open, route does not change, and no read request fires while busy.
    app.shell(|view, window, _| {
        assert!(view.cloud.notifications.visible);
        assert_eq!(view.state().split.active().active_route(), &initial_route);
        assert_eq!(read_calls.load(Ordering::SeqCst), 0);
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.notifications")
        );
    });

    // Once not busy, clicking the exact same button marks the entry read without navigating.
    app.shell(|view, _, cx| {
        view.cloud.notifications.busy = false;
        cx.notify();
    });
    app.frame();
    app.window.simulate_click(read_button_point);
    app.platform.run_until_parked();
    app.frame();
    app.shell(|view, _, _| {
        assert!(view.cloud.notifications.visible);
        assert_eq!(read_calls.load(Ordering::SeqCst), 1);
        assert_eq!(view.cloud.notifications.unread(), 0);
    });

    // A refresh failure beside a visible notification offers an inline retry.
    let list_before_retry = list_calls.load(Ordering::SeqCst);
    app.shell(|view, window, cx| {
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.notifications.entry.n-busy")
        );
        assert!(!view.cloud.notifications.has_more());
        view.cloud.notifications.entries[0].read = false;
        view.cloud.notifications.error = Some("Background refresh failed".to_owned());
        cx.notify();
    });
    app.frame();
    app.shell(|_, window, _| {
        let violations = ui::audit_frame_snapshot(window.frame_snapshot());
        assert!(violations.is_empty(), "{violations:?}");
    });
    app.click("desktop.notifications.retry");
    app.shell(|view, _, _| {
        assert!(view.cloud.notifications.visible);
        assert!(view.cloud.notifications.error.is_none());
        assert_eq!(list_calls.load(Ordering::SeqCst), list_before_retry + 1);
        assert!(!view.cloud.notifications.entries.is_empty());
    });

    // When the inbox is empty, the header omits `desktop.notifications.actions`.
    app.shell(|view, _, cx| {
        view.cloud.notifications.entries.clear();
        cx.notify();
    });
    app.frame();
    app.shell(|_, window, _| {
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.notifications.actions")
        );
    });
}

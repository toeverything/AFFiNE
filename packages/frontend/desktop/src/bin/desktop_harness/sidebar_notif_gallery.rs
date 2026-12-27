//! Offscreen `1280x800` Light & Dark evidence generator for sidebar & notifications parity.

use std::{path::PathBuf, time::Duration};

use affine_client::{
    host::PlatformKind,
    remote::{
        Notification, NotificationDocMode, NotificationKind, NotificationLevel, NotificationTarget,
        NotificationsPort, Page, PageQuery, RemoteFuture,
    },
    search::{BlockSearchHit, SnippetPart},
};
use affine_desktop::{
    DesktopAppState,
    cloud::{DesktopCloud, DesktopCollabPorts},
};
use affine_store::{AccountScope, directory::DocMode};
use anyhow::{Context as _, Result, bail};
use ui::{
    AnyWindowHandle, Keystroke, PlatformInputHandler, PlatformWindow as _, audit_frame_snapshot,
    point, px,
};
use ui_tokens::ThemeMode;

use super::{
    DesktopSession,
    collab_gallery_ports::{GalleryCloud, build_snapshot, demo_origin, demo_scope},
    start_session,
};

struct GalleryNotifications {
    items: Vec<Notification>,
}

impl NotificationsPort for GalleryNotifications {
    fn list_notifications<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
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
        if let Some(entry) = self.items.iter_mut().find(|n| n.id == id) {
            entry.read = true;
        }
        Box::pin(async { Ok(true) })
    }

    fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
        for entry in &mut self.items {
            entry.read = true;
        }
        Box::pin(async { Ok(true) })
    }
}

fn sample_notifications() -> Vec<Notification> {
    vec![
        Notification {
            id: "n-mention".into(),
            kind: NotificationKind::Mention,
            level: NotificationLevel::Default,
            read: false,
            created_at_ms: 1_765_000_200_000,
            updated_at_ms: 1_765_000_200_000,
            target: NotificationTarget {
                workspace_id: Some("ws-collab".into()),
                workspace_name: Some("Product Design".into()),
                doc_id: Some("doc-spec".into()),
                doc_title: Some("Release Spec".into()),
                doc_mode: Some(NotificationDocMode::Page),
                ..Default::default()
            },
        },
        Notification {
            id: "n-comment".into(),
            kind: NotificationKind::Comment,
            level: NotificationLevel::Default,
            read: false,
            created_at_ms: 1_764_996_600_000,
            updated_at_ms: 1_764_996_600_000,
            target: NotificationTarget {
                workspace_id: Some("ws-collab".into()),
                workspace_name: Some("Product Design".into()),
                doc_id: Some("doc-board".into()),
                doc_title: Some("Q4 Roadmap Canvas".into()),
                doc_mode: Some(NotificationDocMode::Edgeless),
                ..Default::default()
            },
        },
        Notification {
            id: "n-invite".into(),
            kind: NotificationKind::InvitationAccepted,
            level: NotificationLevel::Default,
            read: true,
            created_at_ms: 1_764_950_000_000,
            updated_at_ms: 1_764_950_000_000,
            target: NotificationTarget {
                workspace_id: Some("ws-collab".into()),
                workspace_name: Some("Product Design".into()),
                ..Default::default()
            },
        },
    ]
}

fn audit_and_save(session: &DesktopSession, label: &str, out: &PathBuf) -> Result<()> {
    let snap = session.frame()?;
    let violations = audit_frame_snapshot(&snap);
    if !violations.is_empty() {
        bail!(
            "frame-audit failed for {label} with {} violations: {violations:?}",
            violations.len()
        );
    }
    let glyphs = session.render_png(out)?;
    println!(
        "sidebar-notif-gallery: rendered {} (1280x800, {glyphs} glyphs, 0 violations)",
        out.display()
    );
    Ok(())
}

fn click_id(session: &DesktopSession, id: &str) -> Result<()> {
    let snap = session.frame()?;
    let bounds = snap
        .elements
        .get(id)
        .with_context(|| format!("missing element {id}"))?
        .bounds;
    session.headless_win.simulate_click(point(
        px(bounds.x + bounds.width * 0.5),
        px(bounds.y + bounds.height * 0.5),
    ));
    session.platform.run_until_parked();
    Ok(())
}

pub(super) fn run_sidebar_notif_gallery(out_dir: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&out_dir)?;
    let doc_bytes = build_snapshot(
        "doc-spec",
        "Release Spec",
        &[
            "Sidebar navigation aligns with 0.27.5 ordering and spacing.",
            "Notifications open in an anchored popover to the right of the sidebar.",
        ],
    );

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        // 1. Signed-in with populated notifications
        let cloud = GalleryCloud {
            signed_in: true,
            live_doc_bytes: doc_bytes.clone(),
        };
        let session = start_session(
            1280,
            800,
            1.0,
            DesktopAppState::seed_showcase(theme, "2026-12-08"),
        )?;
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.attach_cloud(
                    DesktopCloud::new(
                        PlatformKind::Desktop,
                        demo_origin(),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                    ),
                    cx,
                );
                view.attach_collab_ports(
                    DesktopCollabPorts {
                        notifications: Some(Box::new(GalleryNotifications {
                            items: sample_notifications(),
                        })),
                        ..Default::default()
                    },
                    cx,
                );
                cx.notify();
            })
        })?;
        session.platform.run_until_parked();
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.select_cloud_workspace(
                    demo_scope(),
                    "ws-collab".into(),
                    "Product Design".into(),
                    cx,
                );
                cx.notify();
            })
        })?;
        session.platform.run_until_parked();
        // First render triggers `sync_notification_inbox` so the unread badge is fetched.
        let _ = session.frame()?;
        session.platform.run_until_parked();

        audit_and_save(
            &session,
            &format!("sidebar-signed-in-{tag}"),
            &out_dir.join(format!("sidebar-signed-in-{tag}.png")),
        )?;

        // 2. Populated Notifications popover
        click_id(&session, "desktop.notifications.trigger")?;
        audit_and_save(
            &session,
            &format!("notifications-populated-{tag}"),
            &out_dir.join(format!("notifications-popover-populated-{tag}.png")),
        )?;

        // 2b. InboxMenu open inside Notifications popover
        click_id(&session, "desktop.notifications.actions")?;
        audit_and_save(
            &session,
            &format!("notifications-inbox-menu-{tag}"),
            &out_dir.join(format!("notifications-inbox-menu-{tag}.png")),
        )?;
        session.app.update(|cx| {
            AnyWindowHandle::from(session.window_handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
            })
        })?;
        session.platform.run_until_parked();
        let after_first_escape = session.frame()?;
        if after_first_escape
            .elements
            .contains_key("desktop.notifications.read_all")
            || !after_first_escape
                .elements
                .contains_key("desktop.notifications")
        {
            bail!(
                "first escape should close only InboxMenu while keeping notifications popover open"
            );
        }
        session.app.update(|cx| {
            AnyWindowHandle::from(session.window_handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
            })
        })?;
        session.platform.run_until_parked();
        let after_second_escape = session.frame()?;
        if after_second_escape
            .elements
            .contains_key("desktop.notifications")
        {
            bail!("second escape should close notifications popover");
        }

        // 3. Workspace Selector dropdown (signed in)
        click_id(&session, "desktop.sidebar.workspace_switcher")?;
        audit_and_save(
            &session,
            &format!("sidebar-workspace-menu-{tag}"),
            &out_dir.join(format!("sidebar-workspace-menu-{tag}.png")),
        )?;

        // 4. Signed-in with empty notifications popover
        let empty_session = start_session(
            1280,
            800,
            1.0,
            DesktopAppState::seed_showcase(theme, "2026-12-08"),
        )?;
        empty_session.app.update(|cx| {
            empty_session.window_handle.update(cx, |view, _, cx| {
                view.attach_cloud(
                    DesktopCloud::new(
                        PlatformKind::Desktop,
                        demo_origin(),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                    ),
                    cx,
                );
                view.attach_collab_ports(
                    DesktopCollabPorts {
                        notifications: Some(Box::new(GalleryNotifications { items: Vec::new() })),
                        ..Default::default()
                    },
                    cx,
                );
                cx.notify();
            })
        })?;
        empty_session.platform.run_until_parked();
        let _ = empty_session.frame()?;
        empty_session.platform.run_until_parked();
        click_id(&empty_session, "desktop.notifications.trigger")?;
        audit_and_save(
            &empty_session,
            &format!("notifications-empty-{tag}"),
            &out_dir.join(format!("notifications-popover-empty-{tag}.png")),
        )?;

        // 5. Signed-out sidebar (no Notifications, Settings below Journals, UnknownUser icon)
        let signed_out = start_session(
            1280,
            800,
            1.0,
            DesktopAppState::seed_showcase(theme, "2026-12-08"),
        )?;
        audit_and_save(
            &signed_out,
            &format!("sidebar-signed-out-{tag}"),
            &out_dir.join(format!("sidebar-signed-out-{tag}.png")),
        )?;

        // 6. Signed-out Workspace Selector dropdown
        click_id(&signed_out, "desktop.sidebar.workspace_switcher")?;
        audit_and_save(
            &signed_out,
            &format!("sidebar-signed-out-workspace-menu-{tag}"),
            &out_dir.join(format!("sidebar-signed-out-workspace-menu-{tag}.png")),
        )?;

        // 7. QuickSearch empty input with dynamic Collapse Sidebar + split keycaps
        let qs_empty = start_session(
            1280,
            800,
            1.0,
            DesktopAppState::seed_showcase(theme, "2026-12-08"),
        )?;
        qs_empty.app.update(|cx| {
            qs_empty.window_handle.update(cx, |view, window, cx| {
                view.open_search(window, cx);
            })
        })?;
        let _ = qs_empty.frame()?;
        qs_empty.app.update(|cx| {
            AnyWindowHandle::from(qs_empty.window_handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("up").expect("up"), cx);
            })
        })?;
        qs_empty.platform.run_until_parked();
        audit_and_save(
            &qs_empty,
            &format!("quick-search-empty-{tag}"),
            &out_dir.join(format!("quick-search-empty-{tag}.png")),
        )?;

        // 8. QuickSearch query with Creation group (NewXxxPage/NewXxxEdgeless) + Block hits (doc icon + updatedDate)
        let mut query_state = DesktopAppState::seed_showcase(theme, "2026-12-08");
        let edgeless_id = query_state.store.create_doc(
            "Canvas Architecture",
            DocMode::Edgeless,
            None,
            1_764_520_000_000,
        );
        let journal_id = query_state.store.create_doc(
            "2026-12-08",
            DocMode::Page,
            Some("2026-12-08".into()),
            1_764_530_000_000,
        );
        query_state.open_quick_search();
        query_state
            .quick_search
            .set_block_search_source(Some(std::rc::Rc::new(move |_ws, _q| {
                let edgeless_id = edgeless_id.clone();
                let journal_id = journal_id.clone();
                Box::pin(async move {
                    Ok(vec![
                        BlockSearchHit {
                            doc_id: edgeless_id,
                            block_id: "blk-edgeless".into(),
                            snippet: vec![
                                SnippetPart {
                                    text: "Whiteboard ".into(),
                                    matched: false,
                                },
                                SnippetPart {
                                    text: "quasar".into(),
                                    matched: true,
                                },
                                SnippetPart {
                                    text: " layout".into(),
                                    matched: false,
                                },
                            ],
                        },
                        BlockSearchHit {
                            doc_id: journal_id,
                            block_id: "blk-journal".into(),
                            snippet: vec![
                                SnippetPart {
                                    text: "Daily ".into(),
                                    matched: false,
                                },
                                SnippetPart {
                                    text: "quasar".into(),
                                    matched: true,
                                },
                                SnippetPart {
                                    text: " log".into(),
                                    matched: false,
                                },
                            ],
                        },
                    ])
                })
            })));
        let qs_query = start_session(1280, 800, 1.0, query_state)?;
        qs_query.app.update(|cx| {
            qs_query.window_handle.update(cx, |view, window, cx| {
                view.open_search(window, cx);
            })
        })?;
        let _ = qs_query.frame()?;
        let mut win = qs_query.headless_win.clone();
        let mut input: PlatformInputHandler = win.take_input_handler().context("search input")?;
        input.replace_text_in_range(None, "quasar");
        win.set_input_handler(input);
        qs_query.platform.run_until_parked();
        qs_query.platform.advance_clock(Duration::from_millis(120));
        qs_query.platform.run_until_parked();
        let _ = qs_query.frame()?;
        qs_query.platform.run_until_parked();
        audit_and_save(
            &qs_query,
            &format!("quick-search-query-{tag}"),
            &out_dir.join(format!("quick-search-query-{tag}.png")),
        )?;
    }

    Ok(())
}

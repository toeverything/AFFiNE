use super::*;

#[test]
fn sidebar_others_scrolls_import_below_trash_into_view_above_settings_divider() {
    use crate::SidebarSection;

    for (width, height) in [(1280, 800), (1280, 720), (390, 720)] {
        let app = TestShell::at_size(width, height, false);
        if !app.shell(|view, _, _| view.state.sidebar.open) {
            app.click("desktop.topbar.sidebar_toggle");
        }
        app.shell(|view, _, cx| {
            view.state.editor_settings.ask_new_doc_mode = true;
            cx.notify();
        });
        app.frame();
        app.click("desktop.sidebar.new_doc_options");
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.sidebar.menu_new_page"));
            assert!(elements.contains_key("desktop.sidebar.new_edgeless"));
            assert!(!elements.contains_key("desktop.sidebar.menu_import"));
        });
        app.click("desktop.sidebar.new_doc_options");

        // Scroll to bottom with Others expanded: Import sits directly below Trash, with >= 8px
        // bottom clearance inside the scrollable tree, while Settings lives in the top menu
        // right below Journals (signed out).
        app.shell(|view, _, cx| {
            view.state
                .sidebar
                .expanded_sections
                .insert(SidebarSection::Others);
            let max_scroll = view.sidebar_rows().max_scroll();
            view.state.sidebar.scroll_y = max_scroll;
            cx.notify();
        });
        app.frame();
        app.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let trash = elements["desktop.sidebar.trash"].bounds;
            let import = elements["desktop.sidebar.import"].bounds;
            let all_docs = elements["desktop.sidebar.all_docs"].bounds;
            let journals = elements["desktop.sidebar.journals"].bounds;
            let settings = elements["desktop.sidebar.settings"].bounds;
            let scroll = elements["desktop.sidebar.scroll"].bounds;
            for row in [trash, import] {
                assert!(
                    row.y >= scroll.y && row.bottom() <= scroll.bottom(),
                    "{row:?}"
                );
            }
            assert!(import.y > trash.y);
            assert_eq!(import.y, trash.y + trash.height + 2.0);
            assert!(import.y + import.height <= scroll.bottom() - 8.0 + 0.5);
            assert!(journals.y > all_docs.y);
            assert!(settings.y > journals.y);
            assert!(settings.bottom() <= scroll.y);
            assert!(!elements.contains_key("desktop.notifications.trigger"));
        });

        // Clicking Import in Others opens the Import dialog (and closes narrow drawer).
        app.click("desktop.sidebar.import");
        app.shell(|view, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.header.import")
            );
            assert_eq!(view.state.sidebar.open, width >= 700);
        });
    }
}

#[test]
fn sidebar_saves_evidence_when_requested() {
    use crate::{SidebarSection, sidebar_tree::TreeGroup};

    let Some(dir) = std::env::var_os("AFFINE_34E1_EVIDENCE_DIR") else {
        return;
    };
    let phase = std::env::var("AFFINE_34E1_EVIDENCE_PHASE").unwrap_or_else(|_| "after".into());
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create evidence dir");
    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let storage = Rc::new(TestStorage::default());
        let (state, sessions) =
            DesktopAppState::open_local(&storage.updates.0.borrow(), theme, "2026-12-02", 123)
                .expect("local workspace");
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = DesktopShellView::new(state, cx);
                        view.bind_local_workspaces(sessions, storage.clone(), 123, cx);
                        view
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.state
                        .sidebar
                        .expanded_sections
                        .remove(&SidebarSection::Others);
                    for tag in view.state.store.views().tags.iter() {
                        view.state
                            .sidebar
                            .expanded_groups
                            .insert(TreeGroup::Tag(tag.definition.id.clone()));
                    }
                    cx.notify();
                })
                .expect("desktop shell");
        });
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let max_scroll = view.sidebar_rows().max_scroll();
                    view.state.sidebar.scroll_y = max_scroll;
                    cx.notify();
                })
                .expect("desktop shell");
        });
        window.request_frame();
        platform.run_until_parked();
        let image = app.update(|cx| {
            handle
                .update(cx, |_, window, _| window.render_to_image().expect("render"))
                .expect("desktop shell")
        });
        image
            .save(dir.join(format!("{phase}-sidebar-bottom-{tag}.png")))
            .expect("save sidebar bottom evidence");

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.state
                        .sidebar
                        .expanded_sections
                        .insert(SidebarSection::Others);
                    view.state.sidebar.expanded_groups.clear();
                    view.state.sidebar.scroll_y = 0.0;
                    cx.notify();
                })
                .expect("desktop shell");
        });
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let max_scroll = view.sidebar_rows().max_scroll();
                    view.state.sidebar.scroll_y = max_scroll;
                    cx.notify();
                })
                .expect("desktop shell");
        });
        window.request_frame();
        platform.run_until_parked();
        let image = app.update(|cx| {
            handle
                .update(cx, |_, window, _| window.render_to_image().expect("render"))
                .expect("desktop shell")
        });
        image
            .save(dir.join(format!("{phase}-sidebar-others-{tag}.png")))
            .expect("save sidebar others evidence");
    }
}

#[test]
fn sidebar_new_doc_controls_flush_persistence_immediately() {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };

    // `SqliteSyncHost::save_local` runs `Handle::block_on` from a scoped worker thread; a
    // `current_thread` runtime does not drive spawned `sqlx` pool tasks or timers there and can
    // deadlock under concurrency.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = std::env::temp_dir().join(format!(
        "affine-sidebar-connected-flush-{}",
        blocksuite_playground_doc::try_random_client_id().unwrap()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // Helper: inspect the connected SQLite database directly from disk (no `disconnect_workspace`,
    // no `save_local_workspaces`, no timer advance). `render()` never calls
    // `save_connected_workspace()`, so any assertion here fails if `flush_persistence()` or
    // `sync_editors()` is removed.
    let disk_has_doc = |ws_id: &str, doc_id: &str| {
        let dir = dir.clone();
        let ws_id = ws_id.to_owned();
        let doc_id = doc_id.to_owned();
        rt.block_on(async move {
            let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", &ws_id)
                .await
                .unwrap();
            let session = sqlite
                .load_workspace_session(
                    "desktop",
                    99,
                    HostKind::Native,
                    "local",
                    "https://app.affine.pro",
                    2_000,
                )
                .await
                .unwrap();
            let found = session
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&doc_id)
                .unwrap()
                .is_some();
            sqlite.close().await;
            found
        })
    };
    let disk_doc_has_paragraph = |ws_id: &str, doc_id: &str, expected: &str| {
        let dir = dir.clone();
        let ws_id = ws_id.to_owned();
        let doc_id = doc_id.to_owned();
        let expected = expected.to_owned();
        rt.block_on(async move {
            let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", &ws_id)
                .await
                .unwrap();
            let page = sqlite.load_doc_session(&doc_id, 99).await.unwrap();
            let matched = page.is_some_and(|p| {
                let snap = p.read_page_snapshot().unwrap();
                snap.root.as_ref().is_some_and(|root| {
                    root.walk().any(|n| {
                        matches!(
                            &n.content,
                            BlockContent::Paragraph { text, .. } if text.plain == expected
                        )
                    })
                })
            });
            sqlite.close().await;
            matched
        })
    };

    // 1. Dropdown menu path (`ask_new_doc_mode = true`) + unsaved live editor edit synced before switch
    {
        let app = TestShell::at_size(1280, 800, false);
        let ws_id = app.shell(|view, _, _| view.state.store.active_workspace().id.clone());
        let (sqlite, session, host) = rt.block_on(async {
            let sqlite = Arc::new(
                SqliteWorkspaceStore::open(&dir, "workspace", "local", &ws_id)
                    .await
                    .unwrap(),
            );
            let session = Arc::new(Mutex::new(
                sqlite
                    .load_workspace_session(
                        "desktop",
                        41,
                        HostKind::Native,
                        "local",
                        "https://app.affine.pro",
                        1_000,
                    )
                    .await
                    .unwrap(),
            ));
            let host = SqliteSyncHost::new(
                sqlite.clone(),
                Arc::new(Mutex::new(MemoryHostBridge::new(
                    HostKind::Native,
                    "desktop",
                ))),
                "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket".into(),
                rt.handle().clone(),
            );
            (sqlite, session, host)
        });
        let initial_doc_id = app.shell(|view, _, cx| {
            view.connect_workspace(session.clone(), host, 1_000, |_| {}, cx)
                .unwrap();
            view.state.editor_settings.ask_new_doc_mode = true;
            let id = view
                .state
                .create_new_doc(affine_store::directory::DocMode::Page);
            view.flush_persistence();
            cx.notify();
            id
        });
        app.frame();

        // Mutate the live mounted PlaygroundView directly without calling `sync_editors`.
        app.shell(|view, _, cx| {
            let pane_id = view.state.split.active().id;
            let editor = view
                .editor_host
                .pane_entity(pane_id)
                .expect("mounted live editor for initial doc");
            editor.update(cx, |pg, cx| {
                pg.edit_document(cx, |state| {
                    let page = state.workspace.page_mut(&initial_doc_id).unwrap();
                    let note_id = page
                        .read_page_snapshot()
                        .unwrap()
                        .root
                        .as_ref()
                        .unwrap()
                        .walk()
                        .find(|n| matches!(n.content, BlockContent::Note { .. }))
                        .map(|n| n.id.clone())
                        .expect("note block");
                    page.add_block(
                        "unsaved-live-edit",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "unsaved before sidebar new page".into(),
                        },
                        Some(&note_id),
                        None,
                        1_500,
                    )
                    .unwrap();
                });
            });
        });

        app.click("desktop.sidebar.new_doc_options");
        app.click("desktop.sidebar.menu_new_page");
        let created_id = app.shell(|view, _, _| {
            view.state
                .split
                .active()
                .active_route()
                .doc_id()
                .expect("active created doc")
                .to_owned()
        });

        // Cold reopen from SQLite without extra flush: both the new doc AND the unsaved edit
        // on the previous doc must be on disk already.
        assert!(
            disk_has_doc(&ws_id, &created_id),
            "new doc {created_id} from sidebar dropdown must flush to ConnectedWorkspace SQLite immediately"
        );
        assert!(
            disk_doc_has_paragraph(&ws_id, &initial_doc_id, "unsaved before sidebar new page"),
            "live editor edit on {initial_doc_id} must be synced by sync_editors before switching"
        );

        // 2. Direct button path (`ask_new_doc_mode = false`)
        app.shell(|view, _, cx| {
            view.state.editor_settings.ask_new_doc_mode = false;
            cx.notify();
        });
        app.frame();
        app.click("desktop.sidebar.new_page");
        let direct_id = app.shell(|view, _, _| {
            view.state
                .split
                .active()
                .active_route()
                .doc_id()
                .expect("active direct created doc")
                .to_owned()
        });
        assert!(
            disk_has_doc(&ws_id, &direct_id),
            "new doc {direct_id} from sidebar direct button must flush to ConnectedWorkspace SQLite immediately"
        );

        // 3. Sibling tree_menu entry: add doc in Favorites section (`add_doc_or_folder`)
        app.hover("desktop.sidebar.sec.favorites");
        app.click("desktop.sidebar.sec.favorites.add");
        let fav_doc_id = app.shell(|view, _, _| {
            view.state
                .split
                .active()
                .active_route()
                .doc_id()
                .expect("active favorite doc")
                .to_owned()
        });
        assert!(
            disk_has_doc(&ws_id, &fav_doc_id),
            "new doc {fav_doc_id} from Favorites '+' must flush to ConnectedWorkspace SQLite immediately"
        );

        app.shell(|view, _, _| view.disconnect_workspace().unwrap());
        drop(app);
        rt.block_on(sqlite.close());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

//! SQLite WAL persistence and embedded editor bridge integration tests.

use affine_client::HostKind;
use affine_mobile::{
    Locale, MobileRoute, MobileShellView, MobileWorkspaceBridge, register_mobile_fonts,
    seed_showcase_state,
};
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
    prelude::*, px, size,
};
use ui_tokens::ThemeMode;

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn journal_tab_hydrates_cold_body_keeps_previous_edits_and_never_creates_on_stale_open() {
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{Arc, Mutex},
    };

    use affine_client::{
        EditorDocMode, MemoryHostBridge, NavTarget, Origin, SqliteSyncHost, SqliteWorkspaceStore,
    };
    use affine_mobile::{MobileA11yAction, MobileTab};
    use affine_store::workspace_db::PendingDocUpdate;
    use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};

    const DATE: &str = "2026-11-25";
    const BODY: &str = "Body restored from SQLite";
    const PREVIOUS_EDIT: &str = "Edit before opening Journal";
    const OPEN: &str = "mobile.journals.open_btn";
    const CREATE: &str = "mobile.journals.create_btn";
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, DATE);
    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-journal-cold-body-{}",
        std::process::id()
    ));
    let ws_id = state.active_workspace_id().to_string();
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", &ws_id)
        .await
        .unwrap();
    let mut session = store
        .load_workspace_session("u-journal", 9410, HostKind::Native, "local", "", 1_000)
        .await
        .unwrap();
    let (summary, updates) = session
        .create_document("Journal", EditorDocMode::Page, None, 1_010)
        .unwrap();
    let id = summary.id.as_str().to_owned();
    session.enqueue_pending_persist_updates(updates);
    session.set_doc_journal_date(&id, DATE, 1_020).unwrap();
    let commit = session
        .active_doc_mut()
        .unwrap()
        .insert_text("p-1", "prop:text", 0, BODY, 1_030)
        .unwrap()
        .unwrap();
    session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
        doc_id: id.clone(),
        update: commit.update,
    }]);
    let (previous, updates) = session
        .create_document("Previous page", EditorDocMode::Page, None, 1_035)
        .unwrap();
    let previous_id = previous.id.as_str().to_owned();
    session.enqueue_pending_persist_updates(updates);
    store
        .flush_session_mutations(&mut session, None, 1_040)
        .await
        .unwrap();
    drop(session);
    store.close().await;

    let store = Arc::new(
        SqliteWorkspaceStore::open(&base_dir, "workspace", "local", &ws_id)
            .await
            .unwrap(),
    );
    let cold = store
        .load_workspace_session("u-journal", 9411, HostKind::Native, "local", "", 2_000)
        .await
        .unwrap();
    assert!(cold.doc_revision(&id).is_none());
    let host = SqliteSyncHost::new(
        store.clone(),
        Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "local"))),
        "https://app.affine.pro".into(),
        tokio::runtime::Handle::current(),
    );
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let slot = Rc::new(Cell::new(None));
    let output = slot.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).unwrap();
        output.set(Some(
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    shell
                        .connect_workspace(
                            MobileWorkspaceBridge::new(cold),
                            host,
                            2_000,
                            |_| {},
                            cx,
                        )
                        .unwrap();
                    shell
                })
            })
            .unwrap(),
        ));
    });
    let window = slot.take().unwrap();
    let frame = || {
        platform.windows()[0].request_frame();
        platform.run_until_parked();
    };
    let assert_body = |snapshot: &PageSnapshot, expected: &str| {
        assert!(matches!(
            &snapshot.block("p-1").unwrap().content,
            BlockContent::Paragraph { text, .. } if text.plain == expected
        ));
    };
    frame();
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                assert!(view.perform_a11y_action(
                    "mobile.tab.journals",
                    MobileA11yAction::Activate,
                    cx
                ));
                assert_eq!(view.state.route, MobileRoute::Page(id.clone()));
                assert_eq!(view.state.active_tab, MobileTab::Journals);
                assert_eq!(
                    view.state
                        .active_workspace()
                        .history
                        .peek_back()
                        .unwrap()
                        .target,
                    NavTarget::Home
                );
                assert!(view.hydrate_connected_doc(&id, 2_010).unwrap());
                cx.notify();
            })
            .unwrap();
    });
    frame();
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                let snapshot = view
                    .page_editor()
                    .unwrap()
                    .read(cx)
                    .page_snapshot()
                    .unwrap();
                assert_body(&snapshot, BODY);
                assert!(view.perform_a11y_action(
                    "mobile.page.back_btn",
                    MobileA11yAction::Activate,
                    cx
                ));
                assert_eq!(view.state.route, MobileRoute::Home);
                view.state.open_doc(
                    &previous_id,
                    Origin::Direct(affine_client::DirectKind::Home),
                );
                assert!(view.hydrate_connected_doc(&previous_id, 2_012).unwrap());
                cx.notify();
            })
            .unwrap();
    });
    frame();
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                view.page_editor()
                    .unwrap()
                    .clone()
                    .update(cx, |editor, cx| {
                        editor.edit_document(cx, |document| {
                            document
                                .workspace
                                .page_mut(&previous_id)
                                .unwrap()
                                .insert_text("p-1", "prop:text", 0, PREVIOUS_EDIT, 2_013)
                                .unwrap();
                        });
                    });
            })
            .unwrap();
    });
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                assert!(
                    view.workspace_bridge()
                        .unwrap()
                        .session()
                        .pending_persist_count()
                        > 0
                );
                assert!(view.perform_a11y_action(
                    "mobile.tab.journals",
                    MobileA11yAction::Activate,
                    cx
                ));
                let bridge = view.workspace_bridge().unwrap();
                assert_eq!(bridge.session().active_doc_id(), Some(id.as_str()));
                assert_body(
                    &bridge.session().doc_snapshot(&previous_id).unwrap(),
                    PREVIOUS_EDIT,
                );
            })
            .unwrap();
    });
    frame();
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                let snapshot = view
                    .page_editor()
                    .unwrap()
                    .read(cx)
                    .page_snapshot()
                    .unwrap();
                assert_body(&snapshot, BODY);
                assert!(view.perform_a11y_action(
                    "mobile.page.back_btn",
                    MobileA11yAction::Activate,
                    cx
                ));
                assert_eq!(view.state.route, MobileRoute::Page(previous_id.clone()));
            })
            .unwrap();
    });
    frame();
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                let snapshot = view
                    .page_editor()
                    .unwrap()
                    .read(cx)
                    .page_snapshot()
                    .unwrap();
                assert_body(&snapshot, PREVIOUS_EDIT);
                view.state
                    .navigate_target(NavTarget::Journals, Origin::Journal);
                view.state.select_journal_date(DATE);
                cx.notify();
            })
            .unwrap();
    });
    frame();
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                assert!(view.published_a11y_tree().nodes.contains_key(OPEN));
                assert!(!view.published_a11y_tree().nodes.contains_key(CREATE));
                let writes = |view: &MobileShellView| {
                    let bridge = view.workspace_bridge().unwrap();
                    let session = bridge.session();
                    let root = session.directory().lock_directory().db().root().revision();
                    (root, session.pending_persist_count())
                };
                assert!(
                    view.workspace_bridge_mut()
                        .unwrap()
                        .session_mut()
                        .trash_document(&id, 2_020)
                        .unwrap()
                );
                let before = writes(view);
                assert!(view.perform_a11y_action(OPEN, MobileA11yAction::Activate, cx));
                assert_eq!(view.state.route, MobileRoute::Journals);
                assert!(view.state.doc_by_id(&id).unwrap().trashed);
                assert_eq!(view.state.active_workspace().docs().len(), 2);
                assert_eq!(writes(view), before);
                view.disconnect_workspace(2_030).unwrap();
            })
            .unwrap();
    });
    let stored_previous = store
        .load_doc_session(&previous_id, 9412)
        .await
        .unwrap()
        .unwrap();
    assert_body(
        &stored_previous.read_page_snapshot().unwrap(),
        PREVIOUS_EDIT,
    );
    store.close().await;
    std::fs::remove_dir_all(base_dir).unwrap();
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test]
async fn bridge_open_document_preserves_embedded_editor_edits_and_persists_to_sqlite() {
    use affine_client::{HostKind, SqliteWorkspaceStore};
    use affine_mobile::MobileWorkspaceBridge;
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
        prelude::*, px, size,
    };

    let base_dir =
        std::env::temp_dir().join(format!("affine-mobile-bridge-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    std::fs::create_dir_all(&base_dir).unwrap();

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-bridge-e2e")
        .await
        .unwrap();
    let session = store
        .load_workspace_session(
            "u-bridge",
            8080,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_000,
        )
        .await
        .unwrap();
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state, bridge.session());

    let (doc_a, pending_a) = bridge
        .create_and_open_document(&mut state, "Doc A", None, 1_100)
        .unwrap();
    store
        .persist_pending_updates(&pending_a, None, 1_100)
        .await
        .unwrap();
    let (doc_b, pending_b) = bridge
        .create_and_open_document(&mut state, "Doc B", None, 1_200)
        .unwrap();
    store
        .persist_pending_updates(&pending_b, None, 1_200)
        .await
        .unwrap();

    let doc_a_id = doc_a.id.as_str().to_string();
    let doc_b_id = doc_b.id.as_str().to_string();
    bridge
        .open_document(&mut state, &doc_a_id, 1_700_000_000_000)
        .unwrap();

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle_out = handle_cell.clone();

    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let win = cx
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
            .expect("open mobile window");
        *handle_out.borrow_mut() = Some(win);
    });

    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    headless_win.request_frame();
    platform.run_until_parked();

    // Edit doc-a inside the embedded PlaygroundView (including a nested child block).
    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("embedded PlaygroundView").clone();
                editor.update(cx, |pv, cx| {
                    pv.edit_document(cx, |ds| {
                        let page = ds.workspace.page_mut(&doc_a_id).unwrap();
                        let note_id = page
                            .read_page_snapshot()
                            .unwrap()
                            .root
                            .as_ref()
                            .unwrap()
                            .children
                            .iter()
                            .find(|n| n.is_page_visible_note())
                            .unwrap()
                            .id
                            .clone();
                        page.add_block(
                            "p-edited",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "EDITED_IN_EMBEDDED_EDITOR".into(),
                            },
                            Some(&note_id),
                            None,
                            2_000,
                        )
                        .unwrap();
                        page.add_block(
                            "p-nested",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "NESTED_CHILD_BLOCK".into(),
                            },
                            Some("p-edited"),
                            None,
                            2_100,
                        )
                        .unwrap();
                    });
                });
            })
            .unwrap();
    });
    platform.run_until_parked();

    // Production bridge switch: doc-a -> doc-b -> doc-a must merge and preserve live edits.
    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                bridge
                    .open_document(&mut v.state, &doc_b_id, 1_700_000_000_000)
                    .unwrap();
                cx.notify();
            })
            .unwrap();
    });
    headless_win.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                bridge
                    .open_document(&mut v.state, &doc_a_id, 1_700_000_000_000)
                    .unwrap();
                cx.notify();
            })
            .unwrap();
    });
    headless_win.request_frame();
    platform.run_until_parked();

    // Verify PlaygroundView still has EDITED_IN_EMBEDDED_EDITOR + nested child after round-trip.
    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("embedded PlaygroundView");
                let snap = editor.read(cx).page_snapshot().expect("snapshot");
                let edited = snap
                    .block("p-edited")
                    .expect("edited paragraph must survive bridge.open_document round-trip");
                assert!(matches!(
                    &edited.content,
                    BlockContent::Paragraph { text, .. } if text.plain == "EDITED_IN_EMBEDDED_EDITOR"
                ));
                assert_eq!(edited.children.len(), 1);
                assert_eq!(edited.children[0].id, "p-nested");

                bridge.sync_from_state(&v.state, 3_000).unwrap();
            })
            .unwrap()
    });

    // Flush the session into SQLite, close, reopen fresh store, and verify 100% readback.
    let written = store
        .flush_session_mutations(bridge.session_mut(), None, 3_200)
        .await
        .unwrap();
    assert!(written > 0, "bridge edits must reach SQLite");
    // A flush with no new edits must write 0 duplicate rows.
    let dup = store
        .flush_session_mutations(bridge.session_mut(), None, 3_300)
        .await
        .unwrap();
    assert_eq!(dup, 0, "idempotent flush must not write duplicate rows");
    store.checkpoint().await.unwrap();
    store.close().await;

    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-bridge-e2e")
        .await
        .unwrap();
    let reloaded_page = reopened
        .load_doc_session(&doc_a_id, 9090)
        .await
        .unwrap()
        .expect("reloaded doc-a from SQLite");
    let reloaded_snap = reloaded_page.read_page_snapshot().unwrap();
    let reloaded_edited = reloaded_snap
        .block("p-edited")
        .expect("persisted edited paragraph must reload from SQLite");
    assert!(matches!(
        &reloaded_edited.content,
        BlockContent::Paragraph { text, .. } if text.plain == "EDITED_IN_EMBEDDED_EDITOR"
    ));
    assert_eq!(reloaded_edited.children.len(), 1);
    assert_eq!(reloaded_edited.children[0].id, "p-nested");

    // Delete-only mutation test (modifies Yjs DeleteSet without advancing StateVector):
    // delete leading 'E' -> "DITED_IN_EMBEDDED_EDITOR", verify SQLite reopen and idempotent
    // replay writing 0 duplicate rows.
    let mut session2 = reopened
        .load_workspace_session(
            "u-bridge",
            9292,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            4_000,
        )
        .await
        .unwrap();
    reopened
        .open_or_hydrate_document(&mut session2, &doc_a_id, 4_010)
        .await
        .unwrap();
    let mut bridge2 = MobileWorkspaceBridge::new(session2);
    let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state2, bridge2.session());
    bridge2
        .open_document(&mut state2, &doc_a_id, 4_050)
        .unwrap();

    let platform2 = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell2: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle_out2 = handle_cell2.clone();
    let app2 = Application::with_platform(platform2.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::new(state2, cx)),
            )
            .expect("open mobile window 2");
        *handle_out2.borrow_mut() = Some(win);
    });
    let window_handle2 = handle_cell2.borrow_mut().take().unwrap();
    let headless_win2 = platform2.windows().into_iter().next().unwrap();
    headless_win2.request_frame();
    platform2.run_until_parked();

    app2.update(|cx| {
        window_handle2
            .update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("embedded PlaygroundView").clone();
                editor.update(cx, |pv, cx| {
                    pv.edit_document(cx, |ds| {
                        let page = ds.workspace.page_mut(&doc_a_id).unwrap();
                        page.remove_text("p-edited", "prop:text", 0, 1, 4_100)
                            .unwrap();
                    });
                });
            })
            .unwrap();
    });
    platform2.run_until_parked();

    app2.update(|cx| {
        window_handle2
            .update(cx, |v, _, _| {
                assert!(
                    bridge2.sync_from_state(&v.state, 4_200).unwrap() > 0,
                    "delete-only edit must merge despite unchanged StateVector"
                );
                assert_eq!(
                    bridge2.sync_from_state(&v.state, 4_250).unwrap(),
                    0,
                    "replaying identical delete state must merge nothing"
                );
            })
            .unwrap()
    });
    let del_written = reopened
        .flush_session_mutations(bridge2.session_mut(), None, 4_300)
        .await
        .unwrap();
    assert!(del_written > 0);
    assert_eq!(
        reopened
            .flush_session_mutations(bridge2.session_mut(), None, 4_400)
            .await
            .unwrap(),
        0,
        "replaying identical delete state must write 0 duplicate rows"
    );

    reopened.checkpoint().await.unwrap();
    reopened.close().await;

    let reopened_after_del =
        SqliteWorkspaceStore::open(&base_dir, "workspace", "local", "ws-bridge-e2e")
            .await
            .unwrap();
    let after_del_page = reopened_after_del
        .load_doc_session(&doc_a_id, 9393)
        .await
        .unwrap()
        .expect("reloaded doc-a after delete");
    let after_del_snap = after_del_page.read_page_snapshot().unwrap();
    assert!(matches!(
        &after_del_snap.block("p-edited").unwrap().content,
        BlockContent::Paragraph { text, .. } if text.plain == "DITED_IN_EMBEDDED_EDITOR"
    ));

    reopened_after_del.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn journal_a11y_navigation_and_creation_over_a_trashed_date_survive_sqlite_reopen() {
    use std::{cell::Cell, rc::Rc};

    use affine_client::{EditorDocMode, SqliteWorkspaceStore};
    use affine_mobile::MobileA11yAction;

    const TODAY: &str = "2026-11-25";
    const NEXT_DAY: &str = "2026-11-26";
    const JOURNAL_TAB: &str = "mobile.tab.journals";
    const CREATE: &str = "mobile.journals.create_btn";

    let showcase = || seed_showcase_state(Locale::En, ThemeMode::Light, TODAY);
    let workspace = showcase().active_workspace_id().to_string();
    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-journal-navigation-{}",
        std::process::id()
    ));
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", &workspace)
        .await
        .unwrap();
    let mut session = store
        .load_workspace_session(
            "u-journal",
            9401,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_000,
        )
        .await
        .unwrap();
    let (old_doc, old_updates) = session
        .create_document("Old journal", EditorDocMode::Page, None, 1_000)
        .unwrap();
    let old_id = old_doc.id.as_str().to_string();
    session.enqueue_pending_persist_updates(old_updates);
    session
        .set_doc_journal_date(&old_id, NEXT_DAY, 1_001)
        .unwrap();
    assert!(session.trash_document(&old_id, 1_002).unwrap());
    store
        .flush_session_mutations(&mut session, None, 1_003)
        .await
        .unwrap();
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let window_handle = Rc::new(Cell::new(None));
    let output = window_handle.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).unwrap();
        output.set(Some(
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        MobileShellView::with_workspace_bridge(
                            showcase(),
                            MobileWorkspaceBridge::new(session),
                            cx,
                        )
                    })
                },
            )
            .unwrap(),
        ));
    });
    let window_handle = window_handle.take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    let activate = |id| {
        headless_win.request_frame();
        let handled = app.update(|cx| {
            window_handle
                .update(cx, |view, _, cx| {
                    view.perform_a11y_action(id, MobileA11yAction::Activate, cx)
                })
                .unwrap()
        });
        platform.run_until_parked();
        handled
    };
    let state = || {
        app.update(|cx| {
            window_handle
                .update(cx, |view, _, _| {
                    let bridge = view.workspace_bridge().unwrap();
                    let session = bridge.session();
                    let root = session.directory().lock_directory().db().root().revision();
                    (
                        view.state.route.clone(),
                        view.state.selected_journal_date.clone(),
                        root,
                        session.pending_persist_count(),
                    )
                })
                .unwrap()
        })
    };

    let (_, _, root, pending) = state();
    assert!(!activate(CREATE));
    assert!(!activate("mobile.journals.card"));
    assert!(!activate("mobile.journals.open_btn"));
    assert!(activate(JOURNAL_TAB));
    assert_eq!(
        state(),
        (MobileRoute::Journals, TODAY.into(), root, pending)
    );
    assert!(activate("mobile.journals.day.2026-11-26"));
    assert_eq!(
        state(),
        (MobileRoute::Journals, NEXT_DAY.into(), root, pending)
    );
    app.update(|cx| {
        window_handle
            .update(cx, |view, _, cx| {
                view.state.cloud.local_write_fenced_ws_id =
                    Some(view.state.active_workspace_id().into());
                cx.notify();
            })
            .unwrap();
    });
    assert!(!activate(CREATE));
    assert_eq!(
        state(),
        (MobileRoute::Journals, NEXT_DAY.into(), root, pending)
    );
    app.update(|cx| {
        window_handle
            .update(cx, |view, _, cx| {
                view.state.cloud.local_write_fenced_ws_id = None;
                cx.notify();
            })
            .unwrap();
    });
    assert!(activate(CREATE));
    let (MobileRoute::Page(doc_id), _, new_root, new_pending) = state() else {
        panic!("create must open the journal");
    };
    assert_ne!(doc_id, old_id);
    assert!(new_root > root);
    assert!(new_pending > pending);
    assert!(!activate(CREATE));
    let empty_day = "mobile.page.journal_strip.day.2026-11-27";
    app.update(|cx| {
        window_handle
            .update(cx, |view, _, cx| {
                view.state.cloud.local_write_fenced_ws_id = Some(workspace.clone());
                cx.notify();
            })
            .unwrap();
    });
    headless_win.request_frame();
    platform.run_until_parked();
    app.update(|cx| {
        window_handle
            .update(cx, |view, _, _| {
                assert!(!view.published_a11y_tree().nodes[empty_day].state.disabled);
            })
            .unwrap();
    });
    assert!(activate(empty_day));
    assert!(!activate(CREATE));
    assert_eq!(
        state(),
        (
            MobileRoute::Journals,
            "2026-11-27".into(),
            new_root,
            new_pending
        ),
    );
    assert!(activate("mobile.journals.day.2026-11-26"));
    assert_eq!(
        state(),
        (
            MobileRoute::Page(doc_id.clone()),
            NEXT_DAY.into(),
            new_root,
            new_pending
        ),
    );

    let mut bridge = app.update(|cx| {
        window_handle
            .update(cx, |view, _, _| {
                view.take_workspace_bridge(1_100).unwrap().unwrap()
            })
            .unwrap()
    });
    assert!(
        store
            .flush_session_mutations(bridge.session_mut(), None, 1_200)
            .await
            .unwrap()
            > 0
    );
    drop(bridge);
    store.close().await;

    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", &workspace)
        .await
        .unwrap();
    let session = reopened
        .load_workspace_session(
            "u-journal",
            9402,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_300,
        )
        .await
        .unwrap();
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = showcase();
    bridge.sync_into_state(&mut state, 1_400);
    assert_eq!(state.active_workspace().docs().len(), 2);
    let old = state.doc_by_id(&old_id).unwrap();
    assert!(old.trashed);
    assert_eq!(old.title, "Old journal");
    assert_eq!(old.journal_date.as_deref(), Some(NEXT_DAY));
    assert!(state.open_journal_date(NEXT_DAY, 0.0));
    assert_eq!(state.route, MobileRoute::Page(doc_id.clone()));
    assert!(
        bridge
            .restore_document(&mut state, &workspace, &old_id, 1_500)
            .unwrap()
    );
    let conflicts = state.journal_conflicts(&doc_id);
    assert_eq!(conflicts.len(), 2);
    assert!(conflicts.iter().any(|doc| doc.id == old_id));
    assert!(conflicts.iter().any(|doc| doc.id == doc_id));
    drop(bridge);
    reopened.close().await;
    std::fs::remove_dir_all(&base_dir).unwrap();
}

#[tokio::test]
async fn mobile_shell_home_new_document_button_persists_to_sqlite_and_reopens() {
    use affine_client::sqlite_session::SqliteWorkspaceStore;
    use blocksuite_playground_doc::read::BlockContent;

    let base_dir =
        std::env::temp_dir().join(format!("affine_mobile_home_new_doc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    let ws_id = "ws-home-new";

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .expect("open sqlite store");
    let session = store
        .load_workspace_session(
            "u-home",
            9401,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            5_000,
        )
        .await
        .expect("load session");
    let bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state, bridge.session());

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle_out = handle_cell.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::with_workspace_bridge(state, bridge, cx)),
            )
            .expect("open mobile window");
        *handle_out.borrow_mut() = Some(win);
    });
    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    headless_win.request_frame();
    platform.run_until_parked();

    // Real UI click on the "New Page" tab (`mobile.tab.new_page`).
    let btn_center = app.update(|cx| {
        window_handle
            .update(cx, |v, _, _| {
                let node = v
                    .published_a11y_tree()
                    .nodes
                    .get("mobile.tab.new_page")
                    .expect("mobile.tab.new_page must exist in Home a11y tree");
                let b = node.bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
            .unwrap()
    });
    headless_win.simulate_click(btn_center);
    headless_win.request_frame();
    platform.run_until_parked();

    let new_doc_id = app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                let MobileRoute::Page(doc_id) = v.state.route.clone() else {
                    panic!("clicking Home New document must open Page route");
                };
                let editor = v
                    .page_editor()
                    .expect("embedded PlaygroundView must mount for new doc")
                    .clone();
                editor.update(cx, |pv, cx| {
                    assert_eq!(pv.active_page_id(), Some(doc_id.as_str()));
                    pv.edit_document(cx, |ds| {
                        let page = ds.workspace.page_mut(&doc_id).unwrap();
                        page.insert_text("root", "prop:title", 0, "Home Created Note", 5_050)
                            .unwrap();
                        page.insert_text(
                            "p-1",
                            "prop:text",
                            0,
                            "CREATED_FROM_HOME_NEW_DOC_BTN",
                            5_060,
                        )
                        .unwrap();
                    });
                });
                doc_id
            })
            .unwrap()
    });
    platform.run_until_parked();

    let mut bridge = app.update(|cx| {
        window_handle
            .update(cx, |v, _, _| {
                v.take_workspace_bridge(5_100)
                    .expect("workspace_bridge mounted")
                    .expect("merge shell edits")
            })
            .unwrap()
    });
    let written = store
        .flush_session_mutations(bridge.session_mut(), None, 5_150)
        .await
        .unwrap();
    assert!(
        written > 0,
        "flushing Home-created doc must write SQLite rows"
    );
    for doc_id in [ws_id, new_doc_id.as_str()] {
        assert!(
            store
                .storage()
                .get_doc_clock(doc_id)
                .await
                .unwrap()
                .is_some(),
            "flushing Home-created doc must persist `{doc_id}`"
        );
    }
    store.checkpoint().await.unwrap();
    store.close().await;

    // Cold-reopen SQLite into a brand-new MobileShellView on Home route.
    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .unwrap();
    let mut session2 = reopened
        .load_workspace_session(
            "u-home-reopen",
            9402,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            5_500,
        )
        .await
        .unwrap();
    reopened
        .open_or_hydrate_document(&mut session2, &new_doc_id, 5_510)
        .await
        .unwrap();
    let bridge2 = MobileWorkspaceBridge::new(session2);
    let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state2, bridge2.session());

    let platform2 = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell2: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle_out2 = handle_cell2.clone();
    let app2 = Application::with_platform(platform2.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::with_workspace_bridge(state2, bridge2, cx)),
            )
            .expect("open mobile window 2");
        *handle_out2.borrow_mut() = Some(win);
    });
    let window_handle2 = handle_cell2.borrow_mut().take().unwrap();
    let headless_win2 = platform2.windows().into_iter().next().unwrap();
    headless_win2.request_frame();
    platform2.run_until_parked();

    app2.update(|cx| {
        window_handle2
            .update(cx, |v, _, cx| {
                let rec = v
                    .state
                    .active_workspace()
                    .docs()
                    .iter()
                    .find(|d| d.id == new_doc_id)
                    .expect("reopened Home doc list must contain doc created via New document");
                assert_eq!(rec.title, "Home Created Note");
                assert!(
                    rec.body_preview.contains("CREATED_FROM_HOME_NEW_DOC_BTN"),
                    "reopened Home preview must reflect typed body, got `{}`",
                    rec.body_preview
                );
                assert!(v.open_doc_action(&new_doc_id, 1_700_000_000_000));
                cx.notify();
            })
            .unwrap();
    });
    headless_win2.request_frame();
    platform2.run_until_parked();

    app2.update(|cx| {
        window_handle2
            .update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("reopened embedded PlaygroundView");
                let pv = editor.read(cx);
                let snap = pv.page_snapshot().expect("reopened page snapshot");
                let root = snap.root.as_ref().expect("root block");
                assert!(matches!(
                    &root.content,
                    BlockContent::Page { title } if title.plain == "Home Created Note"
                ));
                assert!(matches!(
                    &snap.block("p-1").expect("p-1 block").content,
                    BlockContent::Paragraph { text, .. } if text.plain == "CREATED_FROM_HOME_NEW_DOC_BTN"
                ));
            })
            .unwrap();
    });

    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test]
async fn linked_pages_sync_once_to_an_empty_peer_and_keep_receipts_and_trash_after_reopen() {
    use affine_client::{MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession};
    use affine_mobile::MobileDocRecord;
    use affine_store::{
        CommitReceipt, PeerSyncEvent, PeerSyncState,
        directory::{DocId, DocMode, WorkspaceDirectory},
        workspace_db::{TableDocId, WorkspaceDb},
    };
    mod memory_peer {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../client/tests/support/document_peer.rs"
        ));
    }
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    // Two linked documents that the shell creates one after the other, the first one trashed
    // before the second one exists.
    const FIRST: &str = "doc-linked-first";
    const SECOND: &str = "doc-linked-second";
    let base_dir =
        std::env::temp_dir().join(format!("affine_mobile_linked_seed_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    let ws_id = "ws-linked-seed";

    async fn open(
        base_dir: &std::path::Path,
        ws_id: &str,
        now_ms: i64,
    ) -> (SqliteWorkspaceStore, WorkspaceSession) {
        let store = SqliteWorkspaceStore::open(base_dir, "workspace", "cloud", ws_id)
            .await
            .expect("open sqlite store");
        let session = store
            .load_workspace_session(
                "u-linked",
                9402,
                HostKind::Native,
                "cloud",
                "https://app.affine.pro",
                now_ms,
            )
            .await
            .expect("load session");
        (store, session)
    }
    fn seed(doc_id: &str, title: &str, body: &str) -> Vec<u8> {
        let mut page = PageDocSession::new(doc_id, 31).expect("page");
        page.add_block(
            "seed-root",
            BlockSpec::Page {
                title: title.into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        page.add_block(
            "seed-note",
            BlockSpec::Note { xywh: None },
            Some("seed-root"),
            None,
            2,
        )
        .expect("note");
        page.add_block(
            "seed-p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: body.into(),
            },
            Some("seed-note"),
            None,
            3,
        )
        .expect("paragraph");
        page.encode_update_v1().expect("update")
    }

    let mut now = 6_000;
    for (doc, title, mode, trash_before) in [
        (FIRST, "Board", DocMode::Edgeless, None),
        (SECOND, "Notes", DocMode::Page, Some(FIRST)),
    ] {
        let (store, mut session) = open(&base_dir, ws_id, now).await;
        let peer = memory_peer::MemoryDocumentPeer::default();
        let root = session
            .directory()
            .lock_directory()
            .db()
            .root()
            .encode_update_v1()
            .unwrap();
        if doc == FIRST {
            peer.set_state(PeerSyncState::Ready);
            session.bind_document_peer(Box::new(peer.clone())).unwrap();
        } else {
            assert!(session.pending_push_doc_ids().is_empty());
            let dir = session.directory().lock_directory();
            let row = dir.db().root().get_page(FIRST).unwrap().unwrap();
            assert_eq!(row.updated_date_ms, Some(6_030));
        }
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-04");
        affine_mobile::show_session_workspace(&mut state, bridge.session());
        bridge.sync_into_state(&mut state, now + 10);
        if let Some(trashed) = trash_before {
            assert!(
                bridge
                    .session_mut()
                    .trash_document(trashed, now + 15)
                    .expect("trash")
            );
        }
        let ws = state.active_workspace_mut();
        ws.docs_mut().push(MobileDocRecord {
            id: doc.into(),
            title: title.into(),
            body_preview: String::new(),
            tags: Vec::new(),
            updated_date_ms: Some(now + 20),
            updated_at_ms: now + 20,
            is_favorite: false,
            trashed: false,
            journal_date: None,
            primary_mode: mode,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        });
        ws.set_doc_crdt_update(doc, seed(doc, title, &format!("{title} body")));
        bridge
            .flush_session_mutations(&state, &store, now + 30)
            .await
            .expect("flush");
        if doc == FIRST {
            let mut replica =
                WorkspaceDb::from_root_update_v1(ws_id, "u-linked", 31, &root, &[]).unwrap();
            assert!(replica.root().list_pages().unwrap().is_empty());
            let mut page = PageDocSession::new(doc, 32).unwrap();
            let pushes = peer.take_pushes();
            assert_eq!(pushes.len(), 3);
            let keys: Vec<_> = pushes
                .iter()
                .map(|p| {
                    p.address
                        .workspace_storage_key(&p.address.scope, ws_id)
                        .unwrap()
                })
                .collect();
            assert_eq!(keys, [ws_id, "db$docProperties", doc]);
            replica
                .apply_remote_root_update(&pushes[0].update_v1)
                .unwrap();
            let table = TableDocId::parse(&keys[1], "u-linked").unwrap();
            replica.load_table_doc(table, &pushes[1].update_v1).unwrap();
            page.apply_remote_update_v1(&pushes[2].update_v1).unwrap();
            let row = replica.root().get_page(doc).unwrap().unwrap();
            assert_eq!(row.updated_date_ms, Some(now + 30));
            let entry = WorkspaceDirectory::new(replica)
                .get_doc(&DocId::new(doc).unwrap())
                .unwrap()
                .unwrap();
            assert_eq!((entry.title.as_str(), entry.mode), (title, mode));
            assert!(page.read_page_snapshot().unwrap().block("seed-p").is_some());

            let mut host = MemoryHostBridge::new(HostKind::Native, "cloud");
            let session = bridge.session_mut();
            let mut remaining = session.pending_push_doc_ids();
            assert_eq!(remaining.len(), pushes.len());
            for (index, push) in pushes.into_iter().enumerate() {
                let time = now + 40 + index as i64;
                peer.set_event(PeerSyncEvent::Committed {
                    receipt: CommitReceipt {
                        address: push.address,
                        seq: push.seq,
                    },
                    timestamp_ms: time,
                });
                session
                    .on_tick(&mut host, "https://app.affine.pro", time)
                    .unwrap();
                store
                    .flush_session_mutations(session, None, time)
                    .await
                    .unwrap();
                remaining.retain(|key| key != &keys[index]);
                assert_eq!(session.pending_push_doc_ids(), remaining);
                assert!(peer.take_pushes().is_empty());
            }
        }
        drop(bridge);
        store.close().await;
        now += 100;
    }

    let (store, mut session) = open(&base_dir, ws_id, now).await;
    for (doc, title, mode, trashed) in [
        (FIRST, "Board", DocMode::Edgeless, true),
        (SECOND, "Notes", DocMode::Page, false),
    ] {
        let listed = session
            .directory()
            .lock_directory()
            .get_doc(&DocId::new(doc).expect("doc id"))
            .expect("read directory")
            .expect("linked doc listed in the workspace root");
        assert_eq!(
            (listed.title.as_str(), listed.mode, listed.trashed),
            (title, mode, trashed)
        );
        store
            .open_or_hydrate_document(&mut session, doc, now + 10)
            .await
            .expect("hydrate");
        let snapshot = session.doc_snapshot(doc).expect("snapshot");
        assert_eq!(snapshot.title(), title);
        assert!(snapshot.block("seed-p").is_some(), "{doc} keeps its body");
    }
    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

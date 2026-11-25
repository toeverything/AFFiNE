//! `Doc Info` of a connected SQLite workspace reads the database row of a page that only the
//! store holds, and a cell edit of that row survives a cold reopen of the store.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use affine_client::{
    EditorDocMode, HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore,
    WorkspaceSession, doc_backlinks::MAX_DATABASE_BACKLINK_CANDIDATES,
};
use affine_mobile::{
    Locale, MobileA11yAction, MobileSheet, MobileShellView, MobileWorkspaceBridge,
    seed_showcase_database_backlink, seed_showcase_state,
};
use blocksuite_playground_doc::read::{BlockContent, DatabaseCellValue};
use ui::{Application, WindowHandle, WindowOptions, prelude::*};
use ui_tokens::ThemeMode;

/// The primary showcase workspace, so the shell scope and the session space agree.
const WS_ID: &str = "ws-mobile-rust";

async fn load(store: &SqliteWorkspaceStore, client_id: u64, now_ms: i64) -> WorkspaceSession {
    store
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            client_id,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            now_ms,
        )
        .await
        .expect("load session")
}

/// The `Done` cell of the linked row in the stored state of `doc_id`.
async fn stored_done(store: &SqliteWorkspaceStore, doc_id: &str) -> Option<bool> {
    let snapshot = store
        .load_doc_session(doc_id, 77)
        .await
        .expect("load page")
        .expect("stored page")
        .read_page_snapshot()
        .expect("snapshot");
    let BlockContent::Database(data) = &snapshot.block("db-roadmap")?.content else {
        return None;
    };
    data.cell("row-linked", "col-done")
        .and_then(DatabaseCellValue::as_bool)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_database_row_that_only_the_store_holds_shows_and_its_cell_edit_persists() {
    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-doc-info-store-rows-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);

    // A page and a roadmap page whose database row links to it, written to SQLite only.
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("open sqlite store");
    let mut session = load(&store, 9831, 1_000).await;
    let mut ids = Vec::new();
    for title in ["Spec", "Roadmap"] {
        let (doc, updates) = session
            .create_document(title, EditorDocMode::Page, None, 1_010)
            .expect("create page");
        session.enqueue_pending_persist_updates(updates);
        ids.push(doc.id.as_str().to_string());
    }
    let (target, source) = (ids[0].clone(), ids[1].clone());
    let mut seeded = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    seed_showcase_database_backlink(&mut seeded, &source, &target).expect("database");
    let bytes = seeded.active_workspace().doc_crdt_updates()[&source].clone();
    session
        .merge_local_doc_update(&source, &bytes, 1_020)
        .expect("merge database page");
    store
        .flush_session_mutations(&mut session, None, 1_030)
        .await
        .expect("flush");
    store.close().await;
    drop(session);

    // A cold mount projects both pages without their state.
    let store = Arc::new(
        SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
            .await
            .expect("reopen sqlite store"),
    );
    assert_eq!(stored_done(&store, &source).await, Some(true));
    let bridge = MobileWorkspaceBridge::new(load(&store, 9832, 2_000).await);
    let host = SqliteSyncHost::new(
        store.clone(),
        Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "local"))),
        "https://app.affine.pro".into(),
        tokio::runtime::Handle::current(),
    );
    let platform = ui::HeadlessPlatform::new(390, 844, 1.0);
    let slot = Rc::new(RefCell::new(None::<WindowHandle<MobileShellView>>));
    let out = slot.clone();
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        affine_mobile::register_mobile_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    shell
                        .connect_workspace(bridge, host, 2_000, |_| {}, cx)
                        .expect("connect");
                    shell
                })
            })
            .unwrap();
        *out.borrow_mut() = Some(window);
    });
    let window = slot.borrow_mut().take().unwrap();
    let update =
        |f: &mut dyn FnMut(&mut MobileShellView, &mut Context<MobileShellView>) -> bool| {
            let out = app
                .update(|cx| window.update(cx, |view, _, cx| f(view, cx)))
                .unwrap();
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            out
        };
    let cached = |view: &MobileShellView| {
        view.state
            .active_workspace()
            .doc_crdt_updates()
            .contains_key(&source)
    };
    assert!(!update(&mut |view, _| cached(view)));

    // `Doc Info` of the page reads the row from the store off the UI thread.
    update(&mut |view, cx| {
        view.state.open_document(&target, 2_100.0);
        view.state.open_sheet(MobileSheet::DocInfo, 2_100.0);
        view.state.settle_animations(2_600.0);
        cx.notify();
        true
    });
    let row_shown = |view: &MobileShellView| {
        view.published_a11y_tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.database.0")
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !update(&mut |view, _| row_shown(view)) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for `mobile.sheet.doc_info.database.0`"
        );
        tokio::task::yield_now().await;
    }

    // Its checkbox cell writes the page after the page loads from the store.
    let activate = |id: &str| {
        let id = id.to_owned();
        update(&mut move |view, cx| view.perform_a11y_action(&id, MobileA11yAction::Activate, cx))
    };
    assert!(activate("mobile.sheet.doc_info.database.0"));
    assert!(activate("mobile.sheet.doc_info.database.0.cell.col-done"));
    while !update(&mut |view, _| cached(view)) {
        assert!(Instant::now() < deadline, "timed out waiting for the page");
        tokio::task::yield_now().await;
    }
    assert!(update(&mut |view, _| {
        view.flush_connected_workspace(2_700).is_ok()
    }));
    wait_for_disconnect(&update, 2_800, deadline).await;
    store.close().await;

    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("reopen sqlite store");
    assert_eq!(stored_done(&reopened, &source).await, Some(false));
    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

async fn wait_for_disconnect(
    update: &dyn Fn(
        &mut dyn FnMut(&mut MobileShellView, &mut Context<MobileShellView>) -> bool,
    ) -> bool,
    now_ms: i64,
    deadline: Instant,
) {
    loop {
        let detached = update(&mut |view, _| match view.disconnect_workspace(now_ms) {
            Ok(()) => true,
            Err(error) => {
                assert_eq!(
                    error.to_string(),
                    "store error: workspace sync is in progress"
                );
                false
            }
        });
        if detached {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for workspace sync to finish before detach"
        );
        tokio::task::yield_now().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_only_database_backlink_scan_matches_hot_cache_when_display_order_reverses_id_order()
{
    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-doc-info-store-order-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("open sqlite store");
    let mut session = load(&store, 9841, 1_000).await;
    let (target_doc, target_updates) = session
        .create_document("Target", EditorDocMode::Page, None, 1_010)
        .expect("create target");
    session.enqueue_pending_persist_updates(target_updates);
    let target = target_doc.id.as_str().to_string();

    let total_sources = MAX_DATABASE_BACKLINK_CANDIDATES + 5;
    let mut source_ids = Vec::with_capacity(total_sources);
    for i in 0..total_sources {
        let (doc, updates) = session
            .create_document(
                &format!("Source {i:03}"),
                EditorDocMode::Page,
                None,
                1_020 + i as i64,
            )
            .expect("create source");
        session.enqueue_pending_persist_updates(updates);
        source_ids.push(doc.id.as_str().to_string());
    }
    source_ids.sort();

    let mut seeded = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let mut stored_bytes = Vec::with_capacity(total_sources);
    for (idx, source) in source_ids.iter().enumerate() {
        seed_showcase_database_backlink(&mut seeded, source, &target).expect("database");
        let bytes = seeded.active_workspace().doc_crdt_updates()[source].clone();
        session
            .merge_local_doc_update(source, &bytes, 2_000 + idx as i64)
            .expect("merge database page");
        stored_bytes.push((source.clone(), bytes));
    }
    store
        .flush_session_mutations(&mut session, None, 3_000)
        .await
        .expect("flush");
    store.close().await;
    drop(session);

    let store = Arc::new(
        SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
            .await
            .expect("reopen sqlite store"),
    );
    let bridge = MobileWorkspaceBridge::new(load(&store, 9842, 4_000).await);
    let host = SqliteSyncHost::new(
        store.clone(),
        Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "local"))),
        "https://app.affine.pro".into(),
        tokio::runtime::Handle::current(),
    );
    let platform = ui::HeadlessPlatform::new(390, 844, 1.0);
    let slot = Rc::new(RefCell::new(None::<WindowHandle<MobileShellView>>));
    let out = slot.clone();
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        affine_mobile::register_mobile_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    shell
                        .connect_workspace(bridge, host, 4_000, |_| {}, cx)
                        .expect("connect");
                    shell
                })
            })
            .unwrap();
        *out.borrow_mut() = Some(window);
    });
    let window = slot.borrow_mut().take().unwrap();
    let update =
        |f: &mut dyn FnMut(&mut MobileShellView, &mut Context<MobileShellView>) -> bool| {
            let out = app
                .update(|cx| window.update(cx, |view, _, cx| f(view, cx)))
                .unwrap();
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            out
        };

    // Reverse the workspace display order relative to ascending document ID order, then open
    // `Doc Info` with an empty CRDT cache so `scan_store_database_rows` runs off-thread.
    update(&mut |view, cx| {
        view.state
            .active_workspace_mut()
            .docs_mut()
            .sort_by(|a, b| b.id.cmp(&a.id));
        view.state.open_document(&target, 4_100.0);
        view.state.open_sheet(MobileSheet::DocInfo, 4_100.0);
        view.state.settle_animations(4_600.0);
        cx.notify();
        true
    });
    let row_shown = |view: &MobileShellView| {
        view.published_a11y_tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.database.0.doc")
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !update(&mut |view, _| row_shown(view)) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for `mobile.sheet.doc_info.database.0.doc`"
        );
        tokio::task::yield_now().await;
    }

    let mut cold_first_doc = None;
    update(&mut |view, _| {
        cold_first_doc = view
            .published_a11y_tree()
            .nodes
            .get("mobile.sheet.doc_info.database.0.doc")
            .map(|node| node.name.clone());
        true
    });

    // Populate the hot CRDT cache for all sources and reopen `Doc Info` to compare.
    let mut hot_first_doc = None;
    update(&mut |view, cx| {
        let ws = view.state.active_workspace_mut();
        for (source, bytes) in &stored_bytes {
            ws.set_doc_crdt_update(source, bytes.clone());
        }
        view.state.open_sheet(MobileSheet::DocInfo, 4_700.0);
        view.state.settle_animations(5_200.0);
        cx.notify();
        true
    });
    update(&mut |view, _| {
        hot_first_doc = view
            .published_a11y_tree()
            .nodes
            .get("mobile.sheet.doc_info.database.0.doc")
            .map(|node| node.name.clone());
        true
    });
    assert!(cold_first_doc.is_some());
    assert_eq!(cold_first_doc, hot_first_doc);

    wait_for_disconnect(&update, 5_300, deadline).await;
    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

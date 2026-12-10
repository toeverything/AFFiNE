//! `Doc Info` of a connected SQLite workspace reads the database row of a page that only the
//! store holds, and a cell edit of that row survives a cold reopen of the store.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    EditorDocMode, HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore,
    WorkspaceSession,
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
    while !update(&mut |view, _| row_shown(view)) {
        tokio::task::yield_now().await;
    }

    // Its checkbox cell writes the page, which loads from the store first.
    let activate = |id: &str| {
        let id = id.to_owned();
        update(&mut move |view, cx| view.perform_a11y_action(&id, MobileA11yAction::Activate, cx))
    };
    assert!(activate("mobile.sheet.doc_info.database.0"));
    assert!(activate("mobile.sheet.doc_info.database.0.cell.col-done"));
    assert!(update(&mut |view, _| cached(view)));
    assert!(update(&mut |view, _| {
        view.flush_connected_workspace(2_700).is_ok()
    }));
    assert!(update(&mut |view, _| view
        .disconnect_workspace(2_800)
        .is_ok()));
    store.close().await;

    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("reopen sqlite store");
    assert_eq!(stored_done(&reopened, &source).await, Some(false));
    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

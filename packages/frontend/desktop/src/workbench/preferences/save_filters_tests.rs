#![cfg(not(target_family = "wasm"))]

use ui_tokens::ThemeMode;

use crate::DesktopAppState;

/// A connected SQLite workspace whose save fails after `close` and works again after a
/// connection to a store that `open` returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_filters_retry_after_a_failed_sqlite_write_and_reopen_with_one_collection() {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
    use affine_store::workspace_db::{CollectionFilter, WorkspaceDbTableName};
    use ui::{AppContext as _, Application, HeadlessPlatform};

    use crate::DesktopShellView;

    const SPACE: &str = "ws-affine-desktop";
    let dir = std::env::temp_dir().join(format!("desktop-save-filters-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let open = || async {
        Arc::new(
            SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
                .await
                .unwrap(),
        )
    };
    let host = |store: &Arc<SqliteWorkspaceStore>| {
        SqliteSyncHost::new(
            store.clone(),
            Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "desktop",
            ))),
            "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket".into(),
            tokio::runtime::Handle::current(),
        )
    };
    let store = open().await;
    let session = Arc::new(Mutex::new(
        store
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
    let app = Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
    let shell = app.update(|cx| cx.new(|cx| DesktopShellView::new(state, cx)));
    let connect = |host: SqliteSyncHost| {
        app.update(|cx| {
            shell.update(cx, |view, cx| {
                // The failed store keeps the old connection from saving on a switch.
                view.connection = None;
                view.state.switch_workspace(0);
                view.connect_workspace(session.clone(), host, 1_000, |_| {}, cx)
                    .unwrap();
            })
        })
    };
    let save = |pending: Option<&str>, name: &str| {
        let filters = vec![CollectionFilter {
            kind: "system".into(),
            key: "docPrimaryMode".into(),
            method: "is".into(),
            value: Some("edgeless".into()),
        }];
        app.update(|cx| {
            shell.update(cx, |view, _| {
                view.save_filters_collection(pending, name, filters)
            })
        })
    };
    connect(host(&store));

    // A failed write keeps the collection pending, and a closed prompt deletes it.
    store.close().await;
    let Err(Some(dropped)) = save(None, "Dropped") else {
        panic!("the closed store must fail the write");
    };
    app.update(|cx| shell.update(cx, |view, _| view.discard_filters_collection(&dropped)));
    let store = open().await;
    connect(host(&store));

    // A retry after a failed write stores the same collection.
    store.close().await;
    let Err(Some(kept)) = save(None, "Boards") else {
        panic!("the closed store must fail the write");
    };
    let store = open().await;
    connect(host(&store));
    assert_eq!(save(Some(&kept), "Boards"), Ok(kept.clone()));
    app.update(|cx| shell.update(cx, |view, _| view.disconnect_workspace().unwrap()));
    store.close().await;

    let reopened = open().await;
    let session = reopened
        .load_workspace_session(
            "desktop",
            43,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            2_000,
        )
        .await
        .unwrap();
    {
        let directory = session.directory().lock_directory();
        let db = directory.db();
        let saved: Vec<_> = db
            .root()
            .navigation_collections()
            .unwrap()
            .unwrap_or_default()
            .into_iter()
            .filter(|collection| [&dropped, &kept].contains(&&collection.id))
            .collect();
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert_eq!(
            (saved[0].id.as_str(), saved[0].name.as_str()),
            (kept.as_str(), "Boards")
        );
        assert_eq!(saved[0].filters[0].value.as_deref(), Some("edgeless"));
        let pinned: Vec<String> = db
            .db_table(WorkspaceDbTableName::PinnedCollections)
            .unwrap()
            .list_rows::<serde_json::Value>()
            .unwrap()
            .into_iter()
            .filter_map(|row| row["collectionId"].as_str().map(str::to_owned))
            .filter(|id| id == &dropped || id == &kept)
            .collect();
        assert_eq!(pinned, std::slice::from_ref(&kept));
    }
    reopened.close().await;
    std::fs::remove_dir_all(dir).unwrap();
}

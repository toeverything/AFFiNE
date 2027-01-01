//! SQLite WAL rename, 500-doc incremental sync, trash purge, favorite, and folder lifecycle tests.

use affine_client::{HostKind, WorkspaceSession};
use affine_mobile::{
    Locale, MobileRoute, MobileShellView, MobileWorkspaceBridge, register_mobile_fonts,
    seed_showcase_state,
};
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
    prelude::*, px, size,
};
use ui_tokens::ThemeMode;

#[tokio::test]
async fn mobile_shell_rename_existing_doc_persists_across_page_switch_and_sqlite_reopen() {
    use affine_client::sqlite_session::SqliteWorkspaceStore;
    use blocksuite_playground_doc::read::BlockContent;

    let base_dir = std::env::temp_dir().join(format!(
        "affine_mobile_rename_reopen_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    let ws_id = "ws-rename";

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .expect("open sqlite store");
    let session = store
        .load_workspace_session(
            "u-rename",
            9501,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            6_000,
        )
        .await
        .expect("load session");
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    let (doc_a, pending_a) = bridge
        .create_and_open_document(&mut state, "Doc A", Some("rename-doc-a"), 6_010)
        .unwrap();
    let (doc_b, pending_b) = bridge
        .create_and_open_document(&mut state, "Doc B", Some("rename-doc-b"), 6_020)
        .unwrap();
    let doc_a_id = doc_a.id.as_str().to_string();
    let doc_b_id = doc_b.id.as_str().to_string();
    store
        .persist_pending_updates(&pending_a, None, 6_030)
        .await
        .unwrap();
    store
        .persist_pending_updates(&pending_b, None, 6_040)
        .await
        .unwrap();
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
                |_, cx| cx.new(|cx| MobileShellView::with_workspace_bridge(state, bridge, cx)),
            )
            .expect("open mobile window");
        *handle_out.borrow_mut() = Some(win);
    });
    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    headless_win.request_frame();
    platform.run_until_parked();

    // (1) Edit Doc A's title inside the embedded PlaygroundView -> "EDITED-Doc A".
    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                let editor = v.page_editor().expect("embedded PlaygroundView").clone();
                editor.update(cx, |pv, cx| {
                    pv.edit_document(cx, |ds| {
                        let page = ds.workspace.page_mut(&doc_a_id).unwrap();
                        page.insert_text("root", "prop:title", 0, "EDITED-", 6_100)
                            .unwrap();
                    });
                });
            })
            .unwrap();
    });
    platform.run_until_parked();

    // (2) Switch page to Doc B (runs sync_into_state) and assert Doc A keeps "EDITED-Doc A".
    app.update(|cx| {
        window_handle
            .update(cx, |v, _, cx| {
                assert!(v.open_doc_action(&doc_b_id, 1_700_000_000_000));
                let doc_a_rec = v
                    .state
                    .active_workspace()
                    .docs()
                    .iter()
                    .find(|d| d.id == doc_a_id)
                    .expect("doc_a in workspace");
                assert_eq!(
                    doc_a_rec.title, "EDITED-Doc A",
                    "switching pages must NOT revert Doc A title back to old root meta"
                );
                cx.notify();
            })
            .unwrap();
    });
    headless_win.request_frame();
    platform.run_until_parked();

    // (3) Shell-level rename of Doc B -> "SHELL-RENAMED-Doc B", then flush and persist to SQLite.
    let mut bridge = app.update(|cx| {
        window_handle
            .update(cx, |v, _, _| {
                assert!(v.rename_doc_action(&doc_b_id, "SHELL-RENAMED-Doc B", 6_200));
                assert_eq!(
                    v.state.doc_by_id(&doc_b_id).unwrap().title,
                    "SHELL-RENAMED-Doc B"
                );
                v.take_workspace_bridge(6_300)
                    .expect("workspace_bridge mounted")
                    .expect("merge shell edits")
            })
            .unwrap()
    });
    let written = store
        .flush_session_mutations(bridge.session_mut(), None, 6_350)
        .await
        .unwrap();
    assert!(written > 0, "flushing renamed docs must write SQLite rows");
    store.checkpoint().await.unwrap();
    store.close().await;

    // (4) Cold-reopen SQLite and verify both list titles AND embedded PlaygroundView page titles.
    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .unwrap();
    let mut session2 = reopened
        .load_workspace_session(
            "u-rename-reopen",
            9502,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            6_500,
        )
        .await
        .unwrap();
    reopened
        .open_or_hydrate_document(&mut session2, &doc_a_id, 6_510)
        .await
        .unwrap();
    reopened
        .open_or_hydrate_document(&mut session2, &doc_b_id, 6_520)
        .await
        .unwrap();
    let mut bridge2 = MobileWorkspaceBridge::new(session2);
    let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    bridge2
        .open_document(&mut state2, &doc_a_id, 6_550)
        .unwrap();

    assert_eq!(
        state2
            .active_workspace()
            .docs()
            .iter()
            .find(|d| d.id == doc_a_id)
            .expect("doc_a after reopen")
            .title,
        "EDITED-Doc A"
    );
    assert_eq!(
        state2
            .active_workspace()
            .docs()
            .iter()
            .find(|d| d.id == doc_b_id)
            .expect("doc_b after reopen")
            .title,
        "SHELL-RENAMED-Doc B"
    );

    let reloaded_a = reopened
        .load_doc_session(&doc_a_id, 9503)
        .await
        .unwrap()
        .expect("reloaded doc_a");
    let snap_a = reloaded_a.read_page_snapshot().unwrap();
    assert!(matches!(
        &snap_a.root.as_ref().unwrap().content,
        BlockContent::Page { title } if title.plain == "EDITED-Doc A"
    ));

    let reloaded_b = reopened
        .load_doc_session(&doc_b_id, 9504)
        .await
        .unwrap()
        .expect("reloaded doc_b");
    let snap_b = reloaded_b.read_page_snapshot().unwrap();
    assert!(matches!(
        &snap_b.root.as_ref().unwrap().content,
        BlockContent::Page { title } if title.plain == "SHELL-RENAMED-Doc B"
    ));

    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[test]
fn mobile_shell_500_doc_incremental_sync_and_showcase_eviction() {
    let mut session = WorkspaceSession::new(
        "ws-500-perf",
        "u-perf",
        9601,
        HostKind::Native,
        "local",
        "https://app.affine.pro",
        7_000,
    )
    .expect("create workspace session");
    let total_docs = 520usize;
    let mut target_doc_id = String::new();
    for i in 0..total_docs {
        let (summary, _pending) = session
            .create_document(
                &format!("Perf Doc {i:04}"),
                affine_client::EditorDocMode::Page,
                Some(&format!("perf-intent-{i}")),
                7_000 + (i as i64),
            )
            .expect("create doc");
        if i == 250 {
            target_doc_id = summary.id.as_str().to_string();
        }
    }

    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    let showcase_ids: Vec<String> = state
        .active_workspace()
        .docs()
        .iter()
        .map(|d| d.id.clone())
        .collect();
    assert!(
        !showcase_ids.is_empty(),
        "seed_showcase_state starts with demo docs"
    );

    let mut bridge = MobileWorkspaceBridge::new(session);
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    bridge.sync_into_state(&mut state, 1_700_000_000_000);

    // (1) Non-session demo docs must be evicted cleanly on real session sync.
    assert_eq!(state.active_workspace().docs().len(), total_docs);
    for demo_id in &showcase_ids {
        assert!(
            state.doc_by_id(demo_id).is_none(),
            "stale showcase demo doc `{demo_id}` must not remain after syncing real session"
        );
    }

    // (2) Unchanged repeat sync_into_state / sync_from_state must skip
    // all 520 docs in O(1) and complete in low single-digit milliseconds even in Debug builds.
    let t_sync = std::time::Instant::now();
    bridge.sync_into_state(&mut state, 1_700_000_000_000);
    let sync_repeat_ms = t_sync.elapsed().as_secs_f64() * 1000.0;

    let t_from = std::time::Instant::now();
    let merged = bridge.sync_from_state(&state, 8_000).unwrap();
    let from_repeat_ms = t_from.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(merged, 0);

    // (3) open_document must project only the target document on demand without re-parsing all 520.
    let t_open = std::time::Instant::now();
    bridge
        .open_document(&mut state, &target_doc_id, 1_700_000_000_000)
        .unwrap();
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(state.route, MobileRoute::Page(target_doc_id.clone()));
    assert!(
        state
            .active_workspace()
            .doc_crdt_updates()
            .contains_key(&target_doc_id)
    );
    assert!(
        state.active_workspace().doc_crdt_updates().len() <= 2,
        "open_document must not eagerly dump all 520 docs into doc_crdt_updates, got {}",
        state.active_workspace().doc_crdt_updates().len()
    );
    eprintln!(
        "520-doc incremental timings (ms): sync_into_state_repeat={sync_repeat_ms:.3}, sync_from_state={from_repeat_ms:.3}, open_document={open_ms:.3}"
    );
    assert!(
        sync_repeat_ms < 50.0,
        "unchanged repeat sync_into_state took {sync_repeat_ms:.2}ms"
    );
    assert!(
        from_repeat_ms < 50.0,
        "unchanged sync_from_state took {from_repeat_ms:.2}ms"
    );
    assert!(
        open_ms < 50.0,
        "on-demand open_document took {open_ms:.2}ms"
    );
}

#[tokio::test]
async fn mobile_shell_soft_trash_then_permanent_delete_purges_root_doc_across_reopen() {
    use affine_client::sqlite_session::SqliteWorkspaceStore;

    let base_dir = std::env::temp_dir().join(format!(
        "affine_mobile_trash_perm_delete_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    let ws_id = "ws-trash-perm";

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .expect("open sqlite store");
    let session = store
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9701,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_000,
        )
        .await
        .expect("load session");
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    state.workspace_store[0].scope.workspace_id = ws_id.to_string();
    let mut bridge = MobileWorkspaceBridge::new(session);
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    bridge.sync_into_state(&mut state, 1_700_000_000_000);

    let (created, pending) = bridge
        .create_and_open_document(&mut state, "Ephemeral Spec", Some("mobile-del-1"), 2_000)
        .expect("create doc");
    bridge
        .session_mut()
        .enqueue_pending_persist_updates(pending);
    let doc_id = created.id.as_str().to_string();

    // First call on an active doc soft-trashes it (reversible in Trash).
    assert!(
        bridge
            .trash_or_delete_document(&mut state, ws_id, &doc_id, 2_100)
            .expect("soft trash")
    );
    assert!(
        state.doc_by_id(&doc_id).is_some_and(|d| d.trashed),
        "first trash_or_delete_document call must soft-trash active doc"
    );

    // Second call on an already-trashed doc permanently removes it from root meta.pages + spaces.
    assert!(
        bridge
            .trash_or_delete_document(&mut state, ws_id, &doc_id, 2_200)
            .expect("permanent delete")
    );
    assert!(
        state.doc_by_id(&doc_id).is_none(),
        "second trash_or_delete_document call must permanently delete trashed doc"
    );

    bridge
        .flush_session_mutations(&state, &store, 2_300)
        .await
        .expect("flush session mutations");
    store.close().await;

    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .expect("reopen sqlite store");
    let reloaded = reopened
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9702,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            3_000,
        )
        .await
        .expect("reload session");
    let pages = reloaded
        .directory()
        .lock_directory()
        .db()
        .root()
        .list_pages()
        .expect("list pages");
    assert!(
        !pages.iter().any(|p| p.id == doc_id),
        "permanently deleted doc must not resurrect after SQLite reopen"
    );
    assert!(
        reloaded.is_permanently_deleted(&doc_id),
        "permanent delete must persist its SQLite tombstone"
    );
    assert!(
        reopened
            .storage()
            .get_doc_clock(&doc_id)
            .await
            .expect("read doc clock")
            .is_none(),
        "permanently deleted doc must leave no SQLite rows"
    );
    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn mobile_shell_favorite_and_folder_subtree_persist_across_sqlite_reopen() {
    use affine_client::{HostKind, SqliteWorkspaceStore};
    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-fav-folder-e2e-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    let ws_id = "ws-fav-folder";
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .expect("open sqlite store");
    let session = store
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9801,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_000,
        )
        .await
        .expect("load session");
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    bridge.sync_into_state(&mut state, 1_010);

    let doc_summary = bridge
        .create_and_open_document_in_folder(&mut state, "Favorite Note", None, None, 1_020)
        .expect("create doc");
    let doc_id = doc_summary.id.as_str().to_string();

    // Persist favorite = true via db$docProperties.
    let fav_after = bridge
        .toggle_favorite(&mut state, ws_id, &doc_id, 1_030)
        .expect("toggle favorite");
    assert!(fav_after);
    assert!(state.doc_by_id(&doc_id).unwrap().is_favorite);

    // Create parent folder, rename it, create child folder + doc inside it, then delete parent
    // and verify the entire descendant subtree is recursively removed.
    let parent_id = bridge
        .create_folder(&mut state, None, "Parent", 1_040)
        .expect("create parent folder");
    bridge
        .rename_folder(&mut state, &parent_id, "Parent Renamed", 1_050)
        .expect("rename parent folder");
    let child_id = bridge
        .create_folder(&mut state, Some(&parent_id), "Child", 1_060)
        .expect("create child folder");
    let kept_folder_id = bridge
        .create_folder(&mut state, None, "Kept Folder", 1_070)
        .expect("create kept folder");
    let removed = bridge
        .delete_folder_subtree(&mut state, &parent_id, 1_080)
        .expect("delete parent folder subtree");
    assert!(removed.contains(&parent_id));
    assert!(removed.contains(&child_id));
    assert!(!removed.contains(&kept_folder_id));

    bridge
        .flush_session_mutations(&state, &store, 1_100)
        .await
        .expect("flush session mutations");
    store.checkpoint().await.expect("checkpoint");
    store.close().await;

    // Cold reopen SQLite and verify favorite flag + folder subtree state survive intact.
    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .expect("reopen sqlite store");
    let reloaded_session = reopened
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9802,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            2_000,
        )
        .await
        .expect("reload session");
    let mut bridge2 = MobileWorkspaceBridge::new(reloaded_session);
    let mut state2 = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state2, bridge2.session());
    bridge2.sync_into_state(&mut state2, 2_010);

    assert!(
        state2.doc_by_id(&doc_id).expect("reloaded doc").is_favorite,
        "favorite flag must persist in the user favorites table across SQLite reopen"
    );
    let folder_ids: Vec<&str> = state2
        .active_workspace()
        .folder_rows
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    assert!(!folder_ids.contains(&parent_id.as_str()));
    assert!(!folder_ids.contains(&child_id.as_str()));
    assert!(folder_ids.contains(&kept_folder_id.as_str()));

    assert!(
        bridge2
            .toggle_favorite(&mut state2, ws_id, &doc_id, 2_100)
            .unwrap()
    );
    bridge2
        .flush_session_mutations(&state2, &reopened, 2_110)
        .await
        .unwrap();
    bridge2.sync_into_state(&mut state2, 2_120);
    assert!(!state2.doc_by_id(&doc_id).unwrap().is_favorite);
    reopened.close().await;
    let reopened = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", ws_id)
        .await
        .unwrap();
    let session = reopened
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9803,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            3_000,
        )
        .await
        .unwrap();
    let mut bridge = MobileWorkspaceBridge::new(session);
    bridge.sync_into_state(&mut state2, 3_000);
    assert!(!state2.doc_by_id(&doc_id).unwrap().is_favorite);
    reopened.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[test]
fn remote_doc_properties_project_without_a_root_change() {
    use affine_store::workspace_db::{WorkspaceDb, WorkspaceDbTableName};
    let session = WorkspaceSession::new(
        "ws-props",
        "user",
        400,
        HostKind::Native,
        "local",
        "https://app.affine.pro",
        100,
    )
    .unwrap();
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    let (doc, _) = bridge
        .create_and_open_document(&mut state, "Page", None, 200)
        .unwrap();
    let id = doc.id.as_str();
    let mut remote = WorkspaceDb::new("ws-props", "peer", 401);
    let table = WorkspaceDbTableName::DocProperties;
    let delta = remote
        .upsert_db_row(
            table,
            &serde_json::json!({"id": id, "favorite": true, "journal": "2026-11-28"}),
        )
        .unwrap();
    let removal = remote
        .patch_db_row_fields(table, id, &[("favorite", None), ("journal", None)])
        .unwrap()
        .unwrap();
    for (update, favorite, journal) in [(delta, true, Some("2026-11-28")), (removal, false, None)] {
        bridge
            .session()
            .directory()
            .lock_directory()
            .db_mut()
            .load_db_table(table, &update)
            .unwrap();
        bridge.sync_into_state(&mut state, 300);
        let row = state.doc_by_id(id).unwrap();
        assert_eq!(row.is_favorite, favorite);
        assert_eq!(row.journal_date.as_deref(), journal);
    }
}

#[test]
fn remote_favorite_table_updates_refresh_mobile_projection() {
    use affine_store::workspace_db::{
        FavoriteKind, FavoritePosition, FavoriteRef, UserdataTableName, WorkspaceDb,
    };

    let session = WorkspaceSession::new(
        "ws-favorites",
        "user",
        410,
        HostKind::Native,
        "local",
        "https://app.affine.pro",
        100,
    )
    .unwrap();
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
    affine_mobile::show_session_workspace(&mut state, bridge.session());
    let (doc, _) = bridge
        .create_and_open_document(&mut state, "Page", None, 200)
        .unwrap();
    let id = doc.id.as_str();
    bridge.sync_into_state(&mut state, 300);
    assert!(!state.doc_by_id(id).unwrap().is_favorite);

    let mut remote = WorkspaceDb::new("ws-favorites", "user", 411);
    let favorite = FavoriteRef::new(FavoriteKind::Doc, id);
    let added = remote
        .place_favorite(&favorite, FavoritePosition::First)
        .unwrap()
        .unwrap();
    let removed = remote.remove_favorite(&favorite).unwrap().unwrap();
    for (update, expected) in [(added, true), (removed, false)] {
        bridge
            .session()
            .directory()
            .lock_directory()
            .db_mut()
            .load_userdata_table(UserdataTableName::Favorite, &update)
            .unwrap();
        bridge.sync_into_state(&mut state, 300);
        assert_eq!(state.doc_by_id(id).unwrap().is_favorite, expected);
    }
}

#[tokio::test]
async fn explorer_collection_and_tag_favorites_persist_in_userdata_table_across_reopen() {
    use affine_client::{DirectKind, NavTarget, Origin, sqlite_session::SqliteWorkspaceStore};
    use affine_mobile::{MobileA11yAction, MobileTab};
    use affine_store::workspace_db::{
        FavoriteKind, FavoriteRef, NavigationEdit, WorkspaceCollection, WorkspaceTag,
    };

    const WS_ID: &str = "ws-mobile-rust";

    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-explorer-favorites-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("open sqlite store");
    let session = store
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9831,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            1_000,
        )
        .await
        .expect("load session");
    let mut bridge = MobileWorkspaceBridge::new(session);
    bridge
        .session_mut()
        .edit_workspace_navigation(
            &NavigationEdit::CreateCollection(WorkspaceCollection {
                id: "col-notes".into(),
                name: "Field Notes".into(),
                allow_list: Vec::new(),
                filters: Vec::new(),
            }),
            1_010,
        )
        .expect("create collection");
    bridge
        .session_mut()
        .edit_workspace_navigation(
            &NavigationEdit::CreateTag(WorkspaceTag {
                id: "tag-urgent".into(),
                name: "Urgent".into(),
                color: "var(--affine-palette-line-red)".into(),
            }),
            1_020,
        )
        .expect("create tag");

    let launch_with_bridge = |bridge: MobileWorkspaceBridge| {
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let handle: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
            Default::default();
        let handle_out = handle.clone();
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
        let window = handle.borrow_mut().take().expect("window");
        let headless = platform.windows().into_iter().next().expect("headless");
        (platform, app, window, headless)
    };

    let (platform, app, window, headless) = launch_with_bridge(bridge);
    app.update(|cx| {
        window.update(cx, |v, _, cx| {
            v.state.switch_tab(MobileTab::Explorer, 0.0);
            v.state.navigate_target(
                NavTarget::Collection(String::new()),
                Origin::Direct(DirectKind::AllDocs),
            );
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    headless.request_frame();

    let col_star_id = format!(
        "mobile.explorer.star.collection.{}",
        affine_mobile::encode_scoped_doc_target(WS_ID, "col-notes")
    );
    let tag_star_id = format!(
        "mobile.explorer.star.tag.{}",
        affine_mobile::encode_scoped_doc_target(WS_ID, "tag-urgent")
    );

    let col_star_pt = app
        .update(|cx| {
            window.update(cx, |_, win, _| {
                let b = win.frame_snapshot().elements[col_star_id.as_str()].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
        })
        .unwrap();
    headless.simulate_click(col_star_pt);
    platform.run_until_parked();
    headless.request_frame();

    app.update(|cx| {
        window.update(cx, |v, _, cx| {
            v.state.navigate_target(
                NavTarget::Tag(String::new()),
                Origin::Direct(DirectKind::AllDocs),
            );
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    headless.request_frame();

    let tag_ok = app
        .update(|cx| {
            window.update(cx, |v, _, cx| {
                v.perform_a11y_action(&tag_star_id, MobileA11yAction::Activate, cx)
            })
        })
        .unwrap();
    assert!(tag_ok);
    platform.run_until_parked();
    headless.request_frame();

    let (mut bridge, state) = app
        .update(|cx| {
            window.update(cx, |v, _, _| {
                let bridge = v
                    .take_workspace_bridge(2_000)
                    .expect("bridge")
                    .expect("detach");
                let state = std::mem::replace(
                    &mut v.state,
                    seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09"),
                );
                (bridge, state)
            })
        })
        .unwrap();
    bridge
        .flush_session_mutations(&state, &store, 2_010)
        .await
        .expect("flush favorites");
    store.checkpoint().await.expect("checkpoint");
    store.close().await;

    // Cold reopen: both Collection and Tag favorites reload from `userdata$<uid>$favorite`.
    let store2 = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("reopen sqlite store");
    let session2 = store2
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9832,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            3_000,
        )
        .await
        .expect("reload session");
    let favs2: Vec<FavoriteRef> = session2.favorites().into_iter().map(|r| r.target).collect();
    assert!(favs2.contains(&FavoriteRef::new(FavoriteKind::Collection, "col-notes")));
    assert!(favs2.contains(&FavoriteRef::new(FavoriteKind::Tag, "tag-urgent")));

    let (platform2, app2, window2, headless2) =
        launch_with_bridge(MobileWorkspaceBridge::new(session2));
    app2.update(|cx| {
        window2.update(cx, |v, _, cx| {
            v.state.switch_tab(MobileTab::Explorer, 0.0);
            v.state.navigate_target(
                NavTarget::Collection(String::new()),
                Origin::Direct(DirectKind::AllDocs),
            );
            cx.notify();
        })
    })
    .unwrap();
    platform2.run_until_parked();
    headless2.request_frame();

    let col_selected_reopened = app2
        .update(|cx| {
            window2.update(cx, |v, _, _| {
                v.published_a11y_tree().nodes[&col_star_id].state.selected
            })
        })
        .unwrap();
    assert!(
        col_selected_reopened,
        "collection favorite must remain starred after SQLite reopen"
    );

    // Toggle collection favorite off via UI click and verify removal persists across a third open.
    let col_unstar_pt = app2
        .update(|cx| {
            window2.update(cx, |_, win, _| {
                let b = win.frame_snapshot().elements[col_star_id.as_str()].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
        })
        .unwrap();
    headless2.simulate_click(col_unstar_pt);
    platform2.run_until_parked();
    headless2.request_frame();

    let (mut bridge2, state2) = app2
        .update(|cx| {
            window2.update(cx, |v, _, _| {
                let bridge = v
                    .take_workspace_bridge(4_000)
                    .expect("bridge2")
                    .expect("detach2");
                let state = std::mem::replace(
                    &mut v.state,
                    seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09"),
                );
                (bridge, state)
            })
        })
        .unwrap();
    bridge2
        .flush_session_mutations(&state2, &store2, 4_010)
        .await
        .expect("flush unfavorite");
    store2.checkpoint().await.expect("checkpoint2");
    store2.close().await;

    let store3 = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("third open");
    let session3 = store3
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            9833,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            5_000,
        )
        .await
        .expect("reload session3");
    let favs3: Vec<FavoriteRef> = session3.favorites().into_iter().map(|r| r.target).collect();
    assert!(!favs3.contains(&FavoriteRef::new(FavoriteKind::Collection, "col-notes")));
    assert!(favs3.contains(&FavoriteRef::new(FavoriteKind::Tag, "tag-urgent")));
    store3.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}

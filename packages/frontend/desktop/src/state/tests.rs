use super::*;
use crate::{PeekAction, quick_search::QuickSearchItem};

#[tokio::test]
async fn duplicate_queues_the_workspace_root_and_survives_local_reopen() {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, SqliteWorkspaceStore};
    use affine_store::{DocRoute, WorkspaceResource, directory::DocId};
    use blocksuite_playground_doc::read::BlockContent;

    use crate::doc_store::SessionWriter;
    mod memory_peer {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../client/tests/support/document_peer.rs"
        ));
    }
    let peer = memory_peer::MemoryDocumentPeer::default();

    const SERVER: &str = "test-server";
    const ORIGIN: &str = "https://example.com";
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let space = state.store.active_workspace().id.clone();
    let now = state.logical_clock_ms;
    let sqlite = SqliteWorkspaceStore::open_in_memory(&space).await.unwrap();
    let mut session = sqlite
        .load_workspace_session("desktop", 41, HostKind::Native, SERVER, ORIGIN, now)
        .await
        .unwrap();
    session.bind_document_peer(Box::new(peer.clone())).unwrap();
    let session = Arc::new(Mutex::new(session));
    state.store.bind_writer(SessionWriter::new(
        space.clone(),
        session.clone(),
        Default::default(),
        now,
    ));

    let source_tags = state.store.get_doc("doc-arch").unwrap().meta.tags.clone();
    assert!(!source_tags.is_empty());
    let copy = state.duplicate_header_doc("doc-arch").expect("copy");
    assert_eq!(
        state.store.get_doc(&copy).unwrap().meta.updated_date_ms,
        Some(state.logical_clock_ms)
    );
    let title = "AFFiNE Desktop Shell Architecture(1)";
    state.store.unbind_writer();
    let mut session = Arc::into_inner(session).unwrap().into_inner().unwrap();
    let queued = peer.take_pushes();
    // One root update registers the page and one sets its tags.
    assert_eq!(
        queued
            .iter()
            .filter(|push| matches!(&push.address.route,
        DocRoute::Workspace { id, resource: WorkspaceResource::Root } if id == &space))
            .count(),
        2
    );
    assert!(queued.iter().any(|push| matches!(&push.address.route,
        DocRoute::Workspace { id, resource: WorkspaceResource::Page(page) } if id == &space && page == &copy)));
    sqlite
        .flush_session_mutations(&mut session, Some(SERVER), state.logical_clock_ms)
        .await
        .unwrap();
    drop(session);

    let reopened = sqlite
        .load_workspace_session("desktop", 42, HostKind::Native, SERVER, ORIGIN, now)
        .await
        .unwrap();
    let entry = reopened
        .directory()
        .lock_directory()
        .get_doc(&DocId::new(copy.clone()).unwrap())
        .unwrap()
        .expect("copy in persisted directory");
    assert_eq!(entry.title, title);
    assert_eq!(entry.tags, source_tags);
    let row = reopened
        .directory()
        .lock_directory()
        .db()
        .root()
        .get_page(&copy)
        .unwrap()
        .unwrap();
    assert_eq!(row.updated_date_ms, Some(state.logical_clock_ms));
    let page = sqlite.load_doc_session(&copy, 42).await.unwrap().unwrap();
    let root = page.read_page_snapshot().unwrap().root.unwrap();
    assert!(matches!(&root.content, BlockContent::Page { title: text } if text.plain == title));
}

#[test]
fn duplicate_keeps_the_tags_of_its_source_without_a_session() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let tags = state.store.get_doc("doc-arch").unwrap().meta.tags.clone();
    assert!(!tags.is_empty());
    let copy = state.duplicate_header_doc("doc-arch").expect("copy");
    assert_eq!(state.store.get_doc(&copy).unwrap().meta.tags, tags);
    assert_eq!(
        state.store.get_doc(&copy).unwrap().meta.updated_date_ms,
        Some(state.logical_clock_ms)
    );
    let page = state.store.directory.db().root().get_page(&copy).unwrap();
    assert_eq!(page.expect("copy in meta.pages").tags, tags);
}

#[test]
fn duplicated_doc_title_numbers_a_trailing_sequence_like_0_27_5() {
    // Expected titles are the output of `getDuplicatedDocTitle`
    // (`packages/frontend/core/src/modules/doc/services/duplicate-title.ts`) for each input.
    for (title, expected) in [
        ("", "(1)"),
        ("Foo", "Foo(1)"),
        ("Foo(1)", "Foo(2)"),
        ("Foo (2)", "Foo (3)"),
        ("Foo(9)", "Foo(10)"),
        (" Foo ", " Foo (1)"),
        ("Foo (1) ", "Foo (1) (1)"),
        ("Foo(x)", "Foo(x)(1)"),
        ("Foo()", "Foo()(1)"),
        ("(3)", "(4)"),
        ("a(1)(2)", "a(1)(3)"),
        ("Foo(007)", "Foo(8)"),
        ("Foo\u{ff08}1\u{ff09}", "Foo\u{ff08}1\u{ff09}(1)"),
        ("Foo(1", "Foo(1(1)"),
        ("中文(5)", "中文(6)"),
        ("Foo(\u{661})", "Foo(\u{661})(1)"),
        ("Foo(-1)", "Foo(-1)(1)"),
    ] {
        assert_eq!(duplicated_doc_title(title), expected, "{title:?}");
    }
}

#[test]
fn sidebar_folder_crud_and_trash_lifecycle() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
    let folder_id = state.create_folder("Q4 Release", Some("f-eng".into()));
    assert!(state.store.docs_in_folder(&folder_id).is_empty());

    let doc_id = state.create_new_doc(DocMode::Page);
    state.store.move_doc_to_folder(&doc_id, Some(&folder_id));
    assert_eq!(state.store.docs_in_folder(&folder_id).len(), 1);
    assert!(state.store.remove_doc_from_folder(&doc_id, &folder_id));
    assert!(state.store.docs_in_folder(&folder_id).is_empty());

    // Trash -> Restore -> Trash -> Permanent Delete
    assert!(state.trash_doc(&doc_id));
    assert!(state.store.trashed_docs().iter().any(|d| d.id == doc_id));
    assert!(state.restore_doc(&doc_id));
    assert!(!state.store.trashed_docs().iter().any(|d| d.id == doc_id));
    assert!(state.trash_doc(&doc_id));
    assert!(state.permanently_delete_doc(&doc_id));
    assert!(state.store.get_doc(&doc_id).is_none());
}

#[test]
fn new_page_stores_an_empty_title_and_displays_untitled() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let id = state.create_new_doc(DocMode::Page);
    let doc = state.store.get_doc(&id).expect("new page");
    assert!(doc.meta.title.is_empty());
    let (title, _) = doc
        .try_session()
        .expect("session")
        .read_editable_text("root")
        .expect("page title");
    assert!(title.is_empty());
    assert_eq!(
        state.route_title(state.split.active().active_route()),
        "Untitled"
    );
}

#[test]
fn split_view_shares_live_crdt_doc_across_page_and_edgeless_panes() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
    state.open_split_edgeless_for_active_doc();
    assert_eq!(state.split.panes.len(), 2);
    assert_eq!(state.split.panes[0].active_mode(), DocViewMode::Page);
    assert_eq!(state.split.panes[1].active_mode(), DocViewMode::Edgeless);
    assert_eq!(
        state.split.panes[0].active_route().doc_id(),
        Some("doc-arch")
    );
    assert_eq!(
        state.split.panes[1].active_route().doc_id(),
        Some("doc-arch")
    );

    let rev_before = state.store.get_doc("doc-arch").unwrap().revision;
    let block_id = state
        .store
        .append_paragraph(
            "doc-arch",
            "Live synced paragraph across split panes",
            1_764_302_000,
        )
        .expect("append paragraph");
    let live = state.store.get_doc("doc-arch").unwrap();
    assert!(live.revision > rev_before);
    let root = live.snapshot().root.as_ref().unwrap();
    assert!(root.walk().any(|n| n.id == block_id));
}

#[test]
fn peek_view_opens_its_document_in_the_current_pane() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
    state.open_peek_view("doc-board");
    assert!(state.peek_view.is_open());
    assert_eq!(state.peek_view.doc_id.as_deref(), Some("doc-board"));
    state.apply_peek_action(PeekAction::OpenInCurrentPane);
    assert!(!state.peek_view.is_open());
    assert_eq!(
        state.split.active().active_route().doc_id(),
        Some("doc-board")
    );
}

#[test]
fn theme_preference_three_states_and_large_workspace_search() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
    state.set_system_theme(ThemeMode::Dark);
    state.set_theme_preference(ThemePreference::System);
    assert_eq!(state.theme, ThemeMode::Dark);
    state.set_theme_preference(ThemePreference::Light);
    assert_eq!(state.theme, ThemeMode::Light);
    state.set_theme_preference(ThemePreference::Dark);
    assert_eq!(state.theme, ThemeMode::Dark);

    for i in 0..165 {
        state.store.create_doc(
            format!("Bulk Spec Document {i:03}"),
            DocMode::Page,
            None,
            1_764_310_000 + i,
        );
    }
    assert!(state.store.visible_docs().len() >= 165);
    state.open_quick_search();
    state.quick_search.set_query("Bulk Spec Document 160");
    let items = state.quick_search.items(&state.store);
    assert!(items.iter().any(|item| matches!(
        item,
        QuickSearchItem::Doc { title, .. } if title == "Bulk Spec Document 160"
    )));

    // A color mode change sets the preference and the resolved theme together.
    state.set_theme_preference(ThemePreference::Light);
    state.set_theme_preference(ThemePreference::Dark);
    assert_eq!(state.theme, ThemeMode::Dark);
    assert_eq!(state.theme_preference, ThemePreference::Dark);

    // External DesktopDocStore constructed via from_doc_store starts with zero synthetic drafts.
    let external = DesktopAppState::from_doc_store(
        DesktopDocStore::seed_showcase("2026-11-28"),
        ThemeMode::Light,
        "2026-11-28",
    );
    assert_eq!(external.draft_store.draft_count(), 0);
}

#[test]
fn rename_doc_splices_real_nanoid_root_title_in_place() {
    let mut store = DesktopDocStore::seed_showcase("2026-11-28");
    let doc_id = "doc-nanoid-root";
    let mut session = blocksuite_playground_doc::session::PageDocSession::new(
        doc_id,
        blocksuite_playground_doc::client_id_from_seed(42),
    )
    .unwrap();
    session
        .add_block(
            "xK9mP2qR7v",
            blocksuite_playground_doc::schema::BlockSpec::Page {
                title: "Initial Title".into(),
            },
            None,
            None,
            100,
        )
        .unwrap();
    store.register_seeded(
        crate::doc_store::DesktopDocMeta {
            id: doc_id.into(),
            title: "Initial Title".into(),
            summary: String::new(),
            default_mode: DocMode::Page,
            page_width: None,
            tags: Vec::new(),
            is_favorite: false,
            trashed: false,
            journal_date: None,
            updated_date_ms: None,
            updated_at_ms: 100,
            outgoing_refs: Vec::new(),
        },
        session,
        String::new(),
        String::new(),
    );

    assert!(store.rename_doc(doc_id, "Updated NanoID Title", 200));
    let updated = store.get_doc(doc_id).unwrap();
    assert_eq!(updated.meta.title, "Updated NanoID Title");
    let root = updated.snapshot().root.as_ref().unwrap();
    assert_eq!(root.id, "xK9mP2qR7v");
    match &root.content {
        blocksuite_playground_doc::read::BlockContent::Page { title } => {
            assert_eq!(title.plain, "Updated NanoID Title");
        }
        other => panic!("expected Page root block, got {other:?}"),
    }
}

#[test]
fn switching_workspaces_isolates_docs_and_mutations() {
    let mut store = DesktopDocStore::seed_showcase("2026-11-28");
    assert_eq!(store.active_workspace_idx, 0);
    let original_title = store.get_doc("doc-arch").unwrap().meta.title.clone();

    // Switch to workspace 1 (Personal Notes) — must have its own isolated doc map.
    store.switch_workspace(1);
    assert_eq!(store.active_workspace_idx, 1);
    assert!(
        store.get_doc("doc-arch").is_none(),
        "workspace 1 must not share workspace 0's docs"
    );
    let b_id = store.create_doc("Workspace B Only", DocMode::Page, None, 1_764_330_000);
    assert!(store.rename_doc(&b_id, "Workspace B Renamed", 1_764_330_010));

    // Switch back to workspace 0 — completely unaffected.
    store.switch_workspace(0);
    assert_eq!(
        store.get_doc("doc-arch").unwrap().meta.title,
        original_title
    );
    assert!(store.get_doc(&b_id).is_none());

    // Switch back to workspace 1 — retains its own doc.
    store.switch_workspace(1);
    assert_eq!(
        store.get_doc(&b_id).unwrap().meta.title,
        "Workspace B Renamed"
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn disk_draft_backend_persists_draft_and_attachment_across_reopen() {
    let temp_root = std::env::temp_dir().join("affine-desktop-draft-persist-test");
    let _ = std::fs::remove_dir_all(&temp_root);
    let payload = b"persisted-desktop-attachment-bytes-v1";

    let hash = {
        let store = DesktopDocStore::seed_showcase("2026-11-28");
        let mut state = DesktopAppState::from_doc_store_with_draft_dir(
            store,
            &temp_root,
            ThemeMode::Light,
            "2026-11-28",
        )
        .unwrap();
        assert_eq!(state.draft_store.draft_count(), 0);
        state
            .draft_store
            .upsert_draft(
                "draft-persisted",
                "ws-1",
                Some("doc-arch".into()),
                "Persisted Draft Title",
                "Body survives restart",
                1_764_340_000,
            )
            .unwrap();
        let (hash, _) = state
            .draft_store
            .attach_bytes(
                "draft-persisted",
                "spec.png",
                "image/png",
                payload,
                1_764_340_010,
            )
            .unwrap();
        hash
    };

    // Reopen a brand new DesktopAppState pointing at the same isolated draft directory.
    let store2 = DesktopDocStore::seed_showcase("2026-11-28");
    let reopened = DesktopAppState::from_doc_store_with_draft_dir(
        store2,
        &temp_root,
        ThemeMode::Light,
        "2026-11-28",
    )
    .unwrap();
    let draft = reopened.draft_store.get_draft("draft-persisted").unwrap();
    assert_eq!(draft.title, "Persisted Draft Title");
    assert_eq!(draft.body_markdown, "Body survives restart");
    assert_eq!(
        reopened
            .draft_store
            .read_attachment(&hash)
            .unwrap()
            .as_slice(),
        payload
    );
    let _ = std::fs::remove_dir_all(&temp_root);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn unwritable_disk_draft_dir_fails_closed_instead_of_falling_back_to_ram() {
    let temp_root = std::env::temp_dir().join("affine-desktop-unwritable-draft-test");
    let _ = std::fs::remove_dir_all(&temp_root);
    std::fs::create_dir_all(&temp_root).unwrap();
    // Create a regular file at `.affine-desktop-drafts` so `create_dir_all` fails reliably
    // regardless of OS permissions or root UID.
    std::fs::write(temp_root.join(".affine-desktop-drafts"), b"blocker").unwrap();

    let mut store = DesktopDocStore::seed_showcase("2026-11-28");
    store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
        temp_root.join("sample.affine"),
        "ws-blocked".to_string(),
        0,
    ));
    let mut state = DesktopAppState::from_doc_store(store, ThemeMode::Light, "2026-11-28");
    assert!(
        state.draft_store_error.is_some(),
        "failed disk draft dir init must expose draft_store_error"
    );
    let save_err = state.draft_store.upsert_draft(
        "d-1",
        "ws-blocked",
        None,
        "Must Fail",
        "Should not pretend to persist in RAM",
        1_764_350_000,
    );
    assert!(
        matches!(
            save_err,
            Err(crate::draft_store::DraftStoreError::Backend(_))
        ),
        "saving draft when disk draft dir failed to open must return Err, got {save_err:?}"
    );

    // Path-traversal and forbidden-DB-suffix space_ids must fail closed without panicking.
    for bad_space_id in ["../escape", "evil.db", "ws.affine"] {
        let mut store_bad = DesktopDocStore::seed_showcase("2026-11-28");
        store_bad.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
            temp_root.join("sample.affine"),
            bad_space_id.to_string(),
            0,
        ));
        let mut state_bad =
            DesktopAppState::from_doc_store(store_bad, ThemeMode::Light, "2026-11-28");
        assert!(
            state_bad.draft_store_error.is_some(),
            "invalid space_id `{bad_space_id}` must expose draft_store_error"
        );
        assert!(
            state_bad
                .draft_store
                .upsert_draft("d-2", bad_space_id, None, "Bad", "Body", 1_764_350_001)
                .is_err(),
            "saving draft for invalid space_id `{bad_space_id}` must return Err"
        );
    }
    let _ = std::fs::remove_dir_all(&temp_root);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn readonly_sqlite_reads_uncompacted_updates_and_never_swallows_hydration_errors() {
    let db_path = std::env::temp_dir().join("affine-desktop-uncompacted-ro-test.affine");
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));

    // Seed a SQLite workspace with a root doc + a page doc having BOTH snapshots AND uncompacted updates.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let doc_id = "doc-uncompacted";
    rt.block_on(async {
        let storage =
            affine_store::sqlite::SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
        storage.connect().await.unwrap();
        let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(
            "ws-ro-test",
            affine_store::LOCAL_USER_ID,
            blocksuite_playground_doc::client_id_from_seed(11),
        );
        ws_db.initialize_meta().unwrap();
        let mut dir = affine_store::directory::WorkspaceDirectory::new(ws_db);
        dir.create_doc(affine_store::directory::CreateDocRequest {
            id: affine_store::directory::CreateDocId::explicit(
                affine_store::directory::DocId::new(doc_id).unwrap(),
            ),
            title: "Uncompacted Doc".into(),
            mode: DocMode::Page,
            now_ms: 1_764_350_000,
        })
        .unwrap();
        let root_bin = dir.db().root().encode_update_v1().unwrap();
        storage.set_space_id("ws-ro-test").await.unwrap();
        storage
            .push_update("ws-ro-test", &root_bin, 1_764_350_000)
            .await
            .unwrap();
        let _ = storage.get_doc("ws-ro-test").await.unwrap();

        let mut page = blocksuite_playground_doc::session::PageDocSession::new(
            doc_id,
            blocksuite_playground_doc::client_id_from_seed(12),
        )
        .unwrap();
        page.add_block(
            "root-nano",
            blocksuite_playground_doc::schema::BlockSpec::Page {
                title: "Uncompacted Doc".into(),
            },
            None,
            None,
            100,
        )
        .unwrap();
        page.add_block(
            "surf-nano",
            blocksuite_playground_doc::schema::BlockSpec::Surface,
            Some("root-nano"),
            None,
            101,
        )
        .unwrap();
        page.add_block(
            "note-nano",
            blocksuite_playground_doc::schema::BlockSpec::Note { xywh: None },
            Some("root-nano"),
            None,
            102,
        )
        .unwrap();
        let snap_bin = page.encode_update_v1().unwrap();
        storage
            .push_update(doc_id, &snap_bin, 1_764_350_001)
            .await
            .unwrap();
        // Compact initial state into `snapshots` table.
        let _ = storage.get_doc(doc_id).await.unwrap();

        let sv = page.encode_state_vector_v1().unwrap();
        page.add_block(
            "p-tail",
            blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                text: "Uncompacted update row payload".into(),
            },
            Some("note-nano"),
            None,
            103,
        )
        .unwrap();
        let delta = page.encode_diff_v1(&sv).unwrap();
        // Push into `updates` table without compacting!
        storage
            .push_update(doc_id, &delta, 1_764_350_002)
            .await
            .unwrap();
        storage.checkpoint().await.unwrap();
        storage.close().await;
    });
    let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));

    let hash_before = crate::ContentHash::of_bytes(&std::fs::read(&db_path).unwrap());
    let (mut store, stats) = DesktopDocStore::open_sqlite_file(&db_path).unwrap();
    assert!(stats.total_docs >= 1);
    assert!(store.get_doc(doc_id).is_some());

    // Must hydrate BOTH snapshot + uncompacted update row without SQLITE_READONLY,
    // and backfill real `note_id` & `surface_id`.
    assert_eq!(store.ensure_doc_hydrated(doc_id), Ok(true));
    let entry = store.get_doc(doc_id).unwrap();
    assert_eq!(entry.note_id, "note-nano");
    assert_eq!(entry.surface_id, "surf-nano");
    assert!(entry.snapshot().block("p-tail").is_some());

    // Zero writeback on disk!
    let hash_after = crate::ContentHash::of_bytes(&std::fs::read(&db_path).unwrap());
    assert_eq!(hash_before, hash_after);

    // Now verify hydration error is propagated and NEVER falsely marks `hydrated = true`.
    let _ = std::fs::remove_file(&db_path);
    if let Some(backing) = store.sqlite_backing.as_mut() {
        backing.path = std::env::temp_dir().join("nonexistent-missing-workspace.affine");
    }
    store.docs.get_mut(doc_id).unwrap().hydration = crate::doc_store::DocHydrationState::Unchecked;
    assert!(store.ensure_doc_hydrated(doc_id).is_err());
    assert!(
        !store.get_doc(doc_id).unwrap().is_hydrated(),
        "failed hydration must NOT mark entry as hydrated"
    );
}

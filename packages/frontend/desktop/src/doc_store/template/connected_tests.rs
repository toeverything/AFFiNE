use affine_store::directory::DocMode;

use super::*;

#[test]
fn connected_session_template_apply_compares_authoritative_directory_and_updates_root_meta() {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, WorkspaceSession};

    const T_INIT: i64 = 1_796_212_800_000;
    const T_APPLY: i64 = 1_796_472_000_000;

    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let space_id = store.active_workspace().id.clone();

    // Build a root-only (empty body) template with the same title as target so only properties
    // change when applied.
    let tpl = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);
    {
        let tpl_entry = store.docs.get_mut(&tpl).expect("tpl");
        let session = tpl_entry.ensure_session().expect("tpl session");
        let snap = session.read_page_snapshot().expect("tpl snap");
        let root = snap.root.as_ref().expect("root");
        let root_id = root.id.clone();
        let child_ids: Vec<String> = root.children.iter().map(|c| c.id.clone()).collect();
        for child_id in child_ids {
            session
                .delete_block_subtree(&root_id, &child_id, (T_INIT + 1) as u64)
                .expect("remove template child");
        }
        let updated_snap = session.read_page_snapshot_arc().expect("updated snap");
        tpl_entry.set_snapshot(updated_snap);
    }
    let target = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);

    // Template has custom:status = "ready"; local mirror of target also has "ready".
    store
        .directory
        .db_mut()
        .upsert_db_row(
            DOC_PROPERTIES,
            &serde_json::json!({ "id": tpl, "custom:status": "ready" }),
        )
        .expect("tpl property");
    store
        .directory
        .db_mut()
        .upsert_db_row(
            DOC_PROPERTIES,
            &serde_json::json!({ "id": target, "custom:status": "ready" }),
        )
        .expect("local target property");

    // Build connected WorkspaceSession whose authoritative directory has target's
    // custom:status = "draft" and target's updatedDate = None.
    let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 77);
    ws_db.initialize_meta().expect("init ws_db meta");
    ws_db
        .create_page(
            affine_store::workspace_db::PageIdSource::Explicit(&tpl),
            "Shared Title",
            T_INIT,
        )
        .expect("ws_db tpl page");
    ws_db
        .create_page(
            affine_store::workspace_db::PageIdSource::Explicit(&target),
            "Shared Title",
            T_INIT,
        )
        .expect("ws_db target page");
    ws_db
        .upsert_db_row(
            DOC_PROPERTIES,
            &serde_json::json!({ "id": tpl, "custom:status": "ready" }),
        )
        .expect("ws_db tpl property");
    ws_db
        .upsert_db_row(
            DOC_PROPERTIES,
            &serde_json::json!({ "id": target, "custom:status": "draft" }),
        )
        .expect("ws_db target draft property");
    ws_db.drain_pending_updates();

    let ws_session = WorkspaceSession::from_local_workspace_db(ws_db, 77, HostKind::Native, T_INIT)
        .expect("workspace session");
    let shared = Arc::new(Mutex::new(ws_session));
    let pending = PendingUpdates::default();
    store.bind_writer(SessionWriter::new(
        space_id.clone(),
        Arc::clone(&shared),
        Arc::clone(&pending),
        T_INIT,
    ));
    store.docs.get_mut(&target).unwrap().meta.updated_date_ms = None;

    // Apply template: authoritative ws_session has "draft" while local mirror has "ready".
    assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));

    let table_doc_id = DOC_PROPERTIES.local_doc_id();
    {
        let mut guard = shared.lock().unwrap();
        let row = guard
            .directory()
            .lock_directory()
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.get_raw_row(&target))
            .expect("authoritative target row");
        assert_eq!(row.get("custom:status"), Some(&serde_json::json!("ready")));
        assert_eq!(
            guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&target)
                .expect("get_page")
                .expect("page meta")
                .updated_date_ms,
            Some(T_APPLY)
        );
        let updates = guard.drain_persist_updates();
        let prop_updates = updates.iter().filter(|u| u.doc_id == table_doc_id).count();
        let root_updates = updates.iter().filter(|u| u.doc_id == space_id).count();
        assert_eq!(prop_updates, 1, "expected 1 docProperties persist update");
        assert_eq!(root_updates, 1, "expected 1 workspace root persist update");
    }
    assert_eq!(
        store.get_doc(&target).unwrap().meta.updated_date_ms,
        Some(T_APPLY)
    );

    // Re-applying when authoritative ws_session already matches "ready" must enqueue nothing
    // and must not advance updated_date_ms.
    assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY + 5_000));
    {
        let mut guard = shared.lock().unwrap();
        assert!(
            guard.drain_persist_updates().is_empty(),
            "zero-change re-apply must not enqueue persist updates"
        );
        assert_eq!(
            guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&target)
                .expect("get_page")
                .expect("page meta")
                .updated_date_ms,
            Some(T_APPLY)
        );
    }
    assert_eq!(
        store.get_doc(&target).unwrap().meta.updated_date_ms,
        Some(T_APPLY)
    );
}

#[test]
fn connected_session_template_apply_reads_authoritative_template_row_without_reverting_target() {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, WorkspaceSession};

    const T_INIT: i64 = 1_796_212_800_000;
    const T_APPLY: i64 = 1_796_472_000_000;

    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let space_id = store.active_workspace().id.clone();

    let tpl = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);
    {
        let tpl_entry = store.docs.get_mut(&tpl).expect("tpl");
        let session = tpl_entry.ensure_session().expect("tpl session");
        let snap = session.read_page_snapshot().expect("tpl snap");
        let root = snap.root.as_ref().expect("root");
        let root_id = root.id.clone();
        let child_ids: Vec<String> = root.children.iter().map(|c| c.id.clone()).collect();
        for child_id in child_ids {
            session
                .delete_block_subtree(&root_id, &child_id, (T_INIT + 1) as u64)
                .expect("remove template child");
        }
        let updated_snap = session.read_page_snapshot_arc().expect("updated snap");
        tpl_entry.set_snapshot(updated_snap);
    }
    let target = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);

    // Stale local mirror still holds "draft" for both template and target.
    store
        .directory
        .db_mut()
        .upsert_db_row(
            DOC_PROPERTIES,
            &serde_json::json!({ "id": tpl, "custom:status": "draft" }),
        )
        .expect("local tpl draft");
    store
        .directory
        .db_mut()
        .upsert_db_row(
            DOC_PROPERTIES,
            &serde_json::json!({ "id": target, "custom:status": "draft" }),
        )
        .expect("local target draft");

    // Authoritative connected session starts from the same baseline and then updates both
    // template and target from "draft" to "ready" before the local mirror refreshes.
    let initial_props = store
        .directory
        .db()
        .db_table(DOC_PROPERTIES)
        .and_then(|table| table.encode_update_v1().ok())
        .expect("encode initial docProperties");
    let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 78);
    ws_db.initialize_meta().expect("init ws_db meta");
    ws_db
        .load_db_table(DOC_PROPERTIES, &initial_props)
        .expect("seed ws_db docProperties");
    for id in [&tpl, &target] {
        ws_db
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit(id),
                "Shared Title",
                T_INIT,
            )
            .expect("ws_db page");
        ws_db
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": id, "custom:status": "ready" }),
            )
            .expect("ws_db ready property");
    }
    ws_db.drain_pending_updates();

    let ws_session = WorkspaceSession::from_local_workspace_db(ws_db, 78, HostKind::Native, T_INIT)
        .expect("workspace session");
    let shared = Arc::new(Mutex::new(ws_session));
    let pending = PendingUpdates::default();
    store.bind_writer(SessionWriter::new(
        space_id,
        Arc::clone(&shared),
        Arc::clone(&pending),
        T_INIT,
    ));
    store.docs.get_mut(&target).unwrap().meta.updated_date_ms = None;

    assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));

    {
        let mut guard = shared.lock().unwrap();
        let row = guard
            .directory()
            .lock_directory()
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.get_raw_row(&target))
            .expect("authoritative target row");
        assert_eq!(row.get("custom:status"), Some(&serde_json::json!("ready")));
        assert!(
            guard.drain_persist_updates().is_empty(),
            "matching authoritative rows must enqueue 0 persist updates"
        );
        assert_eq!(
            guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&target)
                .expect("get_page")
                .expect("page meta")
                .updated_date_ms,
            None
        );
    }
    assert_eq!(store.get_doc(&target).unwrap().meta.updated_date_ms, None);
    assert_eq!(
        store
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.get_raw_row(&target))
            .and_then(|row| row.get("custom:status").cloned()),
        Some(serde_json::json!("ready"))
    );
}

#[test]
fn connected_session_template_apply_refreshes_local_page_width_without_stamping_updated_date() {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, WorkspaceSession};

    const T_INIT: i64 = 1_796_212_800_000;
    const T_APPLY: i64 = 1_796_472_000_000;

    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let space_id = store.active_workspace().id.clone();

    let tpl = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);
    {
        let tpl_entry = store.docs.get_mut(&tpl).expect("tpl");
        let session = tpl_entry.ensure_session().expect("tpl session");
        let snap = session.read_page_snapshot().expect("tpl snap");
        let root = snap.root.as_ref().expect("root");
        let root_id = root.id.clone();
        let child_ids: Vec<String> = root.children.iter().map(|c| c.id.clone()).collect();
        for child_id in child_ids {
            session
                .delete_block_subtree(&root_id, &child_id, (T_INIT + 1) as u64)
                .expect("remove template child");
        }
        let updated_snap = session.read_page_snapshot_arc().expect("updated snap");
        tpl_entry.set_snapshot(updated_snap);
    }
    let target = store.create_doc("Shared Title", DocMode::Page, None, T_INIT);

    // Authoritative connected session already has pageWidth = fullWidth on both rows, while
    // local entry.meta.page_width is still None and local directory mirror is behind.
    let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 79);
    ws_db.initialize_meta().expect("init ws_db meta");
    for id in [&tpl, &target] {
        ws_db
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit(id),
                "Shared Title",
                T_INIT,
            )
            .expect("ws_db page");
        ws_db
            .upsert_db_row(
                DOC_PROPERTIES,
                &serde_json::json!({ "id": id, "pageWidth": "fullWidth" }),
            )
            .expect("ws_db pageWidth");
    }
    ws_db.drain_pending_updates();

    let ws_session = WorkspaceSession::from_local_workspace_db(ws_db, 79, HostKind::Native, T_INIT)
        .expect("workspace session");
    let shared = Arc::new(Mutex::new(ws_session));
    let pending = PendingUpdates::default();
    store.bind_writer(SessionWriter::new(
        space_id,
        Arc::clone(&shared),
        Arc::clone(&pending),
        T_INIT,
    ));
    {
        let target_meta = &mut store.docs.get_mut(&target).unwrap().meta;
        target_meta.page_width = None;
        target_meta.updated_date_ms = None;
    }

    assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));

    assert_eq!(
        store.get_doc(&target).unwrap().meta.page_width,
        Some(PageWidth::Full)
    );
    assert_eq!(store.get_doc(&target).unwrap().meta.updated_date_ms, None);
    assert_eq!(
        store
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.get_raw_row(&target))
            .and_then(|row| row.get("pageWidth").cloned()),
        Some(serde_json::json!("fullWidth"))
    );
    let mut guard = shared.lock().unwrap();
    assert!(
        guard.drain_persist_updates().is_empty(),
        "local page_width refresh must enqueue 0 persist updates"
    );
    assert_eq!(
        guard
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page(&target)
            .expect("get_page")
            .expect("page meta")
            .updated_date_ms,
        None
    );
}

#[test]
fn connected_session_create_doc_from_template_reads_authoritative_props_and_single_enqueues() {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, WorkspaceSession};

    const T_INIT: i64 = 1_796_212_800_000;
    const T_CREATE: i64 = 1_796_472_000_000;

    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let space_id = store.active_workspace().id.clone();
    let tpl = store.create_doc("Authoritative Tpl", DocMode::Page, None, T_INIT);
    store
        .append_paragraph(&tpl, "Template body line", T_INIT)
        .expect("tpl body");

    // Stale local mirror has custom:status = "draft"; authoritative ws_session has "ready"
    // and pageWidth = "fullWidth".
    store
        .directory
        .db_mut()
        .upsert_db_row(
            DOC_PROPERTIES,
            &serde_json::json!({ "id": tpl, "custom:status": "draft" }),
        )
        .expect("local tpl draft");

    let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 80);
    ws_db.initialize_meta().expect("init ws_db meta");
    ws_db
        .create_page(
            affine_store::workspace_db::PageIdSource::Explicit(&tpl),
            "Authoritative Tpl",
            T_INIT,
        )
        .expect("ws_db tpl page");
    ws_db
        .upsert_db_row(
            DOC_PROPERTIES,
            &serde_json::json!({
                "id": tpl,
                "custom:status": "ready",
                "pageWidth": "fullWidth"
            }),
        )
        .expect("ws_db tpl authoritative props");
    ws_db.drain_pending_updates();

    let ws_session = WorkspaceSession::from_local_workspace_db(ws_db, 80, HostKind::Native, T_INIT)
        .expect("workspace session");
    let shared = Arc::new(Mutex::new(ws_session));
    let pending = PendingUpdates::default();
    store.bind_writer(SessionWriter::new(
        space_id,
        Arc::clone(&shared),
        Arc::clone(&pending),
        T_INIT,
    ));

    let created = store
        .create_doc_from_template(&tpl, T_CREATE)
        .expect("create_doc_from_template");
    assert_eq!(
        store.get_doc(&created).unwrap().meta.page_width,
        Some(PageWidth::Full)
    );
    let table_doc_id = DOC_PROPERTIES.local_doc_id();
    let mut guard = shared.lock().unwrap();
    let row = guard
        .directory()
        .lock_directory()
        .db()
        .db_table(DOC_PROPERTIES)
        .and_then(|table| table.get_raw_row(&created))
        .expect("created docProperties row");
    assert_eq!(row.get("custom:status"), Some(&serde_json::json!("ready")));
    assert_eq!(row.get("pageWidth"), Some(&serde_json::json!("fullWidth")));
    let updates = guard.drain_persist_updates();
    let prop_updates = updates.iter().filter(|u| u.doc_id == table_doc_id).count();
    assert_eq!(prop_updates, 1, "expected 1 docProperties persist update");
}

#[test]
fn connected_session_template_apply_respects_throttle_window_and_tail_flush() {
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::{Arc, Mutex},
    };

    use affine_client::{HostKind, WorkspaceSession};

    const T_INIT: i64 = 1_796_212_800_000;
    const T_RENAME: i64 = 1_796_472_000_000;
    const T_OTHER: i64 = T_RENAME + 250;
    const T_APPLY: i64 = T_RENAME + 500;
    const T_FLUSH: i64 = T_RENAME + 1_000;

    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let space_id = store.active_workspace().id.clone();

    let tpl = store.create_doc("Body Template", DocMode::Page, None, T_INIT);
    store
        .append_paragraph(&tpl, "Template body line", T_INIT)
        .expect("tpl body");
    let target = store.create_doc("Untitled", DocMode::Page, None, T_INIT);
    let other = store.create_doc("Other Doc", DocMode::Page, None, T_INIT);

    let mut ws_db = affine_store::workspace_db::WorkspaceDb::new(&space_id, "local", 81);
    ws_db.initialize_meta().expect("init ws_db meta");
    for (id, title) in [
        (&tpl, "Body Template"),
        (&target, "Untitled"),
        (&other, "Other Doc"),
    ] {
        ws_db
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit(id),
                title,
                T_INIT,
            )
            .expect("ws_db page");
    }
    ws_db.drain_pending_updates();

    let ws_session = WorkspaceSession::from_local_workspace_db(ws_db, 81, HostKind::Native, T_INIT)
        .expect("workspace session");
    let shared = Arc::new(Mutex::new(ws_session));
    let pending = PendingUpdates::default();
    store.bind_writer(SessionWriter::new(
        space_id.clone(),
        Arc::clone(&shared),
        Arc::clone(&pending),
        T_INIT,
    ));

    // 1. Rename target at T_RENAME -> leading edge writes updatedDate = T_RENAME.
    assert!(store.rename_doc(&target, "Kept", T_RENAME));
    // 2. Rename other at T_OTHER (T_RENAME + 250ms) -> updatedDate = T_OTHER.
    assert!(store.rename_doc(&other, "Other Updated", T_OTHER));
    shared.lock().unwrap().drain_persist_updates();

    // 3. Apply non-empty body template at T_APPLY (T_RENAME + 500ms, inside 1000ms throttle).
    //    Title is kept ("Kept"), so rename_doc is skipped; ws_session throttles updatedDate.
    assert!(store.apply_template_to_empty_doc(&tpl, &target, T_APPLY));

    let order_updated_desc = |store: &DesktopDocStore| -> Vec<String> {
        let mut docs = [
            store.get_doc(&target).unwrap().meta.clone(),
            store.get_doc(&other).unwrap().meta.clone(),
        ];
        docs.sort_by(|a, b| {
            b.updated_date_ms
                .cmp(&a.updated_date_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        docs.into_iter().map(|m| m.id).collect()
    };

    // At T_APPLY, authoritative root, entry.meta, and Updated desc order all agree on T_RENAME.
    {
        let guard = shared.lock().unwrap();
        let root_page = guard
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page(&target)
            .expect("get_page")
            .expect("page meta");
        assert_eq!(root_page.updated_date_ms, Some(T_RENAME));
    }
    assert_eq!(
        store.get_doc(&target).unwrap().meta.updated_date_ms,
        Some(T_RENAME)
    );
    assert_eq!(store.get_doc(&target).unwrap().meta.updated_at_ms, T_RENAME);
    assert_eq!(
        order_updated_desc(&store),
        vec![other.clone(), target.clone()]
    );

    // 4. Tail flush at T_FLUSH (T_RENAME + 1000ms) publishes updatedDate = T_FLUSH; syncing
    //    the root update refreshes entry.meta and flips Updated desc order.
    let root_update = {
        let mut guard = shared.lock().unwrap();
        guard
            .flush_page_edits(T_FLUSH, false)
            .expect("flush_page_edits");
        let root_page = guard
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page(&target)
            .expect("get_page")
            .expect("page meta");
        assert_eq!(root_page.updated_date_ms, Some(T_FLUSH));
        guard
            .drain_persist_updates()
            .into_iter()
            .find(|u| u.doc_id == space_id)
            .expect("tail flush root update")
            .update
    };
    {
        let mut guard = shared.lock().unwrap();
        let mut deleted = BTreeSet::new();
        assert!(store.merge_stored_workspace(
            &mut guard,
            BTreeMap::from([(space_id.clone(), Some(root_update))]),
            &mut deleted,
        ));
    }
    assert_eq!(
        store.get_doc(&target).unwrap().meta.updated_date_ms,
        Some(T_FLUSH)
    );
    assert_eq!(store.get_doc(&target).unwrap().meta.updated_at_ms, T_FLUSH);
    assert_eq!(
        order_updated_desc(&store),
        vec![target.clone(), other.clone()]
    );
}

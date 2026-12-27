use blocksuite_editor::EditorDocMode;
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

use crate::{
    HostKind, WorkspaceSession,
    doc_sync::{catalog_session, catalog_system_ready, typed_states},
};

fn page(id: &str, state: &[u8], client: u64) -> PageDocSession {
    let mut page = PageDocSession::new(id, client).unwrap();
    page.apply_remote_update_v1(state).unwrap();
    page
}

fn text(session: &WorkspaceSession, id: &str) -> String {
    format!("{:?}", session.doc_snapshot(id).unwrap())
}

/// A session over a durable store that holds the pages `0..count`.
fn stored_session(count: usize) -> (WorkspaceSession, Vec<String>, Vec<u8>) {
    let (mut session, _) = catalog_session(count, None);
    catalog_system_ready(&mut session);
    let ids: Vec<String> = (0..count).map(|index| format!("doc-{index:05}")).collect();
    session.seed_disk_baseline_docs(ids.iter().cloned());
    session.enable_durable_doc_eviction(true);
    (session, ids, typed_states(&["stored"]).remove(0))
}

fn install(session: &mut WorkspaceSession, id: &str, state: &[u8]) -> u64 {
    session
        .install_loaded_doc(id, page(id, state, session.client_id()))
        .unwrap()
        .unwrap()
}

#[test]
fn eviction_closes_the_oldest_unpinned_pages_above_the_target() {
    let (mut session, ids, state) = stored_session(20);
    for id in &ids[..16] {
        install(&mut session, id, &state);
    }
    assert!(session.evict_idle_open_docs().doc_ids.is_empty());
    session.touch_open_doc(&ids[0]);
    install(&mut session, &ids[16], &state);
    session
        .apply_remote_update_bytes(&ids[1], &typed_states(&["stored", "peer"])[1], 5)
        .unwrap();
    session.drain_persist_updates();
    assert_eq!(
        session.evict_idle_open_docs().doc_ids,
        [ids[1].clone()],
        "a broadcast does not use a page"
    );
    assert_eq!(session.loaded_doc_count(), 16);
    assert_eq!(session.directory().cached_snapshot_count(), 16);

    session.set_pinned_open_docs(ids.iter().cloned());
    for id in &ids {
        install(&mut session, id, &state);
    }
    assert!(session.evict_idle_open_docs().doc_ids.is_empty());
    assert_eq!(session.loaded_doc_count(), 20, "pins can exceed the target");
    session.set_pinned_open_docs([ids[0].clone()]);
    assert_eq!(session.evict_idle_open_docs().doc_ids, ids[1..5]);

    session.enable_durable_doc_eviction(false);
    session.set_max_open_docs(1);
    assert!(session.evict_idle_open_docs().doc_ids.is_empty());
    session.enable_durable_doc_eviction(true);
    assert_eq!(session.evict_idle_open_docs().doc_ids.len(), 15);
    assert!(session.is_doc_loaded(&ids[0]));
}

#[test]
fn unsaved_and_unacknowledged_pages_stay_open_until_every_mark_clears() {
    let (mut session, ids, state) = stored_session(2);
    session.set_max_open_docs(0);
    let id = ids[0].as_str();
    install(&mut session, id, &state);
    let evicts = |session: &mut WorkspaceSession, expected: bool, label: &str| {
        let evicted = session.evict_idle_open_docs().doc_ids;
        assert_eq!(evicted, ids[..usize::from(expected)], "{label}");
        if expected {
            install(session, id, &state);
        }
    };
    evicts(&mut session, true, "clean");

    session.note_doc_write_queued(id, 1);
    evicts(&mut session, false, "write 1 runs");
    session.note_doc_write_queued(id, 2);
    session.confirm_doc_write_persisted(id, 1);
    evicts(&mut session, false, "write 2 runs");
    session.abort_doc_write_persisted(id, 2);
    evicts(&mut session, false, "write 2 failed");
    session.confirm_doc_write_persisted(id, 1);
    evicts(&mut session, false, "a late receipt of write 1");
    session.note_doc_write_queued(id, 3);
    session.confirm_doc_write_persisted(id, 3);
    evicts(&mut session, true, "write 3 holds all changes");

    let seq = session.local_write_seq(id);
    let mut editor = page(id, &state, 42);
    let edit = editor
        .insert_text("p0", "prop:text", 0, "mine ", 9)
        .unwrap()
        .unwrap()
        .update;
    session.merge_local_doc_update(id, &edit, 10).unwrap();
    assert_eq!(session.local_write_seq(id), seq + 1);
    evicts(&mut session, false, "not in the store");
    session.drain_persist_updates();
    evicts(&mut session, false, "no server receipt");

    session.doc_sync.on_doc_loaded(id, 11);
    for (index, word) in ["one ", "two "].into_iter().enumerate() {
        let now = 12 + index as u64;
        let edit = editor
            .insert_text("p0", "prop:text", 0, word, now)
            .unwrap()
            .unwrap()
            .update;
        session
            .merge_local_doc_update(id, &edit, now as i64)
            .unwrap();
    }
    session.drain_persist_updates();
    session.edit_windows.clear();
    let sent = session.doc_sync.entry(id).unwrap().in_flight_pushes.clone();
    let sent: Vec<u64> = sent.into_iter().collect();
    for seq in sent[1..].iter().rev() {
        session.doc_sync.on_doc_update_pushed(id, *seq, 20);
        evicts(&mut session, false, "the first receipt is missing");
    }
    session.doc_sync.on_doc_update_pushed(id, sent[0], 21);
    evicts(&mut session, false, "the next flush stores the receipts");
    session.doc_sync.clear_server_has_state(id);
    evicts(&mut session, true, "the store holds every receipt");

    assert!(session.delete_document_permanently(&ids[1], 11).unwrap());
    let deleted = page(&ids[1], &state, 7);
    assert_eq!(
        session.install_loaded_doc(ids[1].clone(), deleted),
        Ok(None)
    );
}

#[test]
fn reopened_pages_keep_missed_changes_and_never_repeat_an_instance() {
    let (mut session, ids, state) = stored_session(1);
    session.set_max_open_docs(0);
    let id = ids[0].as_str();
    let first = install(&mut session, id, &state);
    let version = session.doc_instance_version(id).unwrap();
    assert_eq!(session.evict_idle_open_docs().doc_ids, ids);
    assert_eq!(session.doc_instance_version(id), None);

    let missed = typed_states(&["stored", "missed"]).remove(1);
    for _ in 0..2 {
        session.apply_remote_update_bytes(id, &missed, 20).unwrap();
        assert!(!session.is_doc_loaded(id), "a broadcast opens no page");
    }
    let second = install(&mut session, id, &state);
    assert!(second > first);
    assert_ne!(session.doc_instance_version(id).unwrap(), version);
    assert!(text(&session, id).contains("missed"));

    let mut editor = page(id, &missed, 42);
    let edit = editor
        .insert_text("p0", "prop:text", 0, "mine ", 21)
        .unwrap()
        .unwrap()
        .update;
    session.merge_local_doc_update(id, &edit, 22).unwrap();
    assert_eq!(
        install(&mut session, id, &state),
        second,
        "a late read merges into the open page"
    );
    assert!(text(&session, id).contains("mine stored"));
}

#[test]
fn a_reopened_page_at_the_same_revision_names_the_files_of_its_new_content() {
    let (mut session, ids, stored) = stored_session(1);
    session.set_max_open_docs(0);
    let id = ids[0].as_str();
    let mut revisions = Vec::new();
    for source in ["first-file", "second-file"] {
        let mut editor = page(id, &stored, 42);
        let image = BlockSpec::Image {
            source_id: source.into(),
            width: 12.0,
            height: 10.0,
            caption: String::new(),
            xywh: None,
        };
        editor
            .add_block("image", image, Some("note"), None, 5)
            .unwrap();
        install(&mut session, id, &editor.encode_update_v1().unwrap());
        revisions.push(session.doc_instance_version(id).unwrap().1);
        let missing: Vec<String> = session.missing_blobs(Some(id)).into_keys().collect();
        assert_eq!(missing, [source]);
        assert_eq!(session.evict_idle_open_docs().doc_ids, ids);
        assert!(!session.is_blob_referenced(source));
    }
    assert_eq!(revisions[0], revisions[1]);
}

#[test]
fn broadcasts_to_a_closed_page_wait_for_its_next_open_and_a_damaged_one_loads_the_page_again() {
    let (mut session, ids, stored) = stored_session(1);
    session.set_max_open_docs(0);
    let id = ids[0].as_str();
    let mut peer = page(id, &stored, 42);
    let first = peer.insert_text("p0", "prop:text", 0, "first ", 5);
    let first = first.unwrap().unwrap().update;
    let second = peer.insert_text("p0", "prop:text", 0, "second ", 5);
    let second = second.unwrap().unwrap().update;
    let removal = peer.remove_text("p0", "prop:text", 0, 7, 5);
    let removal = removal.unwrap().unwrap().update;

    install(&mut session, id, &stored);
    assert_eq!(session.evict_idle_open_docs().doc_ids, ids);
    for update in [&second, &second, &removal, &first] {
        session.apply_remote_update_bytes(id, update, 6).unwrap();
        assert!(!session.is_doc_loaded(id));
        assert!(!session.is_stored_doc_cold(id), "the store misses a change");
    }
    install(&mut session, id, &stored);
    let shown = text(&session, id);
    assert!(shown.contains("first stored"), "{shown}");
    assert!(!shown.contains("second"), "{shown}");
    session.drain_persist_updates();
    assert_eq!(session.evict_idle_open_docs().doc_ids, ids);

    session
        .apply_remote_update_bytes(id, &[1, 1, 255, 255], 7)
        .unwrap();
    install(&mut session, id, &stored);
    assert!(text(&session, id).contains("stored"));
    assert!(session.drain_persist_updates().is_empty());
    assert!(session.evict_idle_open_docs().doc_ids.is_empty());
    assert!(
        session.doc_sync.is_load_in_flight(id) || session.doc_sync.entry(id).unwrap().load_failed
    );

    assert!(session.delete_document_permanently(id, 8).unwrap());
    assert!(!session.apply_remote_update_bytes(id, &first, 9).unwrap());
    let late = page(id, &stored, 7);
    assert_eq!(session.install_loaded_doc(id, late), Ok(None));
    assert!(!session.is_doc_loaded(id));
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test]
async fn two_hundred_pages_and_edits_to_closed_pages_survive_a_restart() {
    let dir = std::env::temp_dir().join(format!("affine-open-docs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let open = async || {
        crate::SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws")
            .await
            .unwrap()
    };
    let load = async |store: &crate::SqliteWorkspaceStore, client: u64| {
        store
            .load_workspace_session("u-1", client, HostKind::Native, "", "", 1_000)
            .await
            .unwrap()
    };
    let store = open().await;
    let mut session = load(&store, 7).await;
    let mut ids = Vec::new();
    for index in 0..200 {
        let (doc, updates) = session
            .create_document(&format!("Page {index}"), EditorDocMode::Page, None, 1_001)
            .unwrap();
        session.enqueue_pending_persist_updates(updates);
        ids.push(doc.id.as_str().to_owned());
    }
    assert!(
        session.evict_idle_open_docs().doc_ids.is_empty(),
        "no page is in the store yet"
    );
    store
        .flush_session_mutations(&mut session, None, 1_002)
        .await
        .unwrap();
    session.evict_idle_open_docs();
    assert!(session.loaded_doc_count() <= crate::DEFAULT_MAX_OPEN_DOCS + 1);

    let closed = ids
        .iter()
        .find(|id| !session.is_doc_loaded(id))
        .unwrap()
        .clone();
    let stored = store.storage().get_doc_readonly(&closed).await.unwrap();
    let mut editor = page(&closed, &stored.unwrap().bin, 42);
    let edit = editor
        .insert_text("p-1", "prop:text", 0, "kept", 1_003)
        .unwrap()
        .unwrap()
        .update;
    session
        .merge_local_doc_update(&closed, &edit, 1_004)
        .unwrap();
    assert!(!session.is_doc_loaded(&closed));
    store
        .flush_session_mutations(&mut session, None, 1_005)
        .await
        .unwrap();
    for id in ids.iter().take(60) {
        store
            .open_or_hydrate_document(&mut session, id, 1_006)
            .await
            .unwrap();
        store
            .flush_session_mutations(&mut session, None, 1_006)
            .await
            .unwrap();
        session.evict_idle_open_docs();
        assert!(session.loaded_doc_count() <= crate::DEFAULT_MAX_OPEN_DOCS);
    }
    drop(session);
    store.close().await;

    let store = open().await;
    let mut session = load(&store, 8).await;
    for id in &ids {
        store
            .open_or_hydrate_document(&mut session, id, 1_010)
            .await
            .unwrap();
    }
    assert!(text(&session, &closed).contains("kept"));
    store.close().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_target_of_zero_keeps_only_the_protected_pages_and_each_release_changes_the_mark() {
    let (mut session, ids, state) = stored_session(22);
    for id in &ids {
        install(&mut session, id, &state);
    }
    session.set_max_open_docs(0);
    session.set_pinned_open_docs(ids[..4].iter().cloned());
    session
        .doc_sync
        .seed_unpushed_docs(ids[4..8].iter().cloned());
    for id in &ids[8..12] {
        session.note_doc_write_queued(id, 1);
    }
    let mark = session.doc_release_mark();
    assert_eq!(session.evict_idle_open_docs().doc_ids, ids[12..]);
    let evicted = session.doc_release_mark();
    assert_ne!(evicted, mark);
    assert!(session.evict_idle_open_docs().doc_ids.is_empty());
    assert_eq!(session.doc_release_mark(), evicted);

    for id in &ids[8..12] {
        session.confirm_doc_write_persisted(id, 1);
    }
    let stored = session.doc_release_mark();
    assert_ne!(stored, evicted);
    session.confirm_doc_write_persisted(&ids[8], 1);
    assert_eq!(session.doc_release_mark(), stored);
    assert_eq!(session.evict_idle_open_docs().doc_ids, ids[8..12]);

    session.enable_durable_doc_eviction(false);
    session.set_pinned_open_docs(Vec::<String>::new());
    assert!(session.evict_idle_open_docs().doc_ids.is_empty());
}

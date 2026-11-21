use affine_store::workspace_db::{FolderRow, PageIdSource, WorkspaceDb, WorkspaceDbTableName};
use affine_store::{CommitReceipt, LocalSeq, PeerSyncEvent};
use blocksuite_playground_doc::session::PageDocSession;

use super::{
    catalog::LoadOwner,
    realtime_tests::{
        ScriptedPeer, catalog_inventory, catalog_loaded, catalog_session, catalog_system_ready,
        typed_states,
    },
};
use crate::WorkspaceSession;

const PAGE: &str = "doc-00000";

#[test]
fn web_catalog_completion_waits_for_the_local_body_of_a_dirty_page() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    session.restore_web_replica_mutations([], []);
    let address = session.doc_address(PAGE).unwrap();
    catalog_inventory(&mut session, &peer, 1, 5);
    assert_eq!(
        peer.with(|s| s.loads.clone()),
        std::slice::from_ref(&address)
    );
    session.set_catalog_foreground(std::slice::from_ref(&address));
    session.set_web_local_read_barrier([PAGE.to_owned()].into_iter().collect());
    let remote = typed_states(&["server body"]).remove(0);
    catalog_loaded(&peer, address.clone(), &remote, 10);
    session.process_sync_events(6).unwrap();
    assert!(!session.is_doc_loaded(PAGE));
    assert!(session.pending_catalog_writes().is_empty());

    let local = typed_states(&["durable local changes"]).remove(0);
    let mut page = PageDocSession::new(PAGE, 12).unwrap();
    page.apply_remote_update_v1(&local).unwrap();
    session.register_loaded_doc(PAGE, page);
    session.set_web_local_read_barrier(Default::default());
    session.request_foreground_doc(&address, 7);
    assert!(matches!(
        session.doc_sync.catalog.loads.get(PAGE),
        Some(LoadOwner::Foreground { full: false })
    ));
    assert_eq!(peer.with(|s| s.loads.len()), 2);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_release_frees_stored_receipts_so_the_next_unpushed_page_gets_its_turn() {
    const BATCH: usize = 16;
    let (mut session, peer) = catalog_session(BATCH + 1, None);
    catalog_system_ready(&mut session);
    let ids: Vec<_> = (0..=BATCH).map(|i| format!("doc-{i:05}")).collect();
    session.restore_web_replica_mutations(ids.clone(), []);
    session.set_web_local_read_barrier(ids.iter().cloned().collect());
    session.poll_web_reconciliation(ids.iter().map(String::as_str), 4);
    assert!(peer.with(|s| s.loads.is_empty()));

    let state = typed_states(&["local"]).remove(0);
    for id in &ids[..BATCH] {
        let mut page = PageDocSession::new(id, 7).unwrap();
        page.apply_remote_update_v1(&state).unwrap();
        session.merge_web_unopened_doc(id.clone(), page).unwrap();
    }
    assert!(session.unpushed_subdocs_to_hydrate(BATCH).is_empty());

    session.set_web_local_read_barrier([ids[BATCH].clone()].into_iter().collect());
    session.poll_web_reconciliation(ids.iter().map(String::as_str), 5);
    assert_eq!(peer.with(|s| s.diffs), BATCH);
    assert_eq!(peer.with(|s| s.loads.len()), BATCH);
    for id in &ids[..BATCH] {
        catalog_loaded(&peer, session.doc_address(id).unwrap(), &state, 6);
    }
    session.process_sync_events(6).unwrap();
    assert_eq!(peer.with(|s| s.pushes.len()), BATCH);
    let mark = session.doc_release_mark();
    session.release_settled_unopened_docs();
    assert_eq!(session.doc_release_mark(), mark);
    assert_eq!(
        session.unopened_unpushed_docs.len(),
        BATCH,
        "no receipt yet"
    );

    session.note_doc_write_queued(&ids[0], 1);
    for id in &ids[..BATCH] {
        let receipt = CommitReceipt {
            address: session.doc_address(id).unwrap(),
            seq: LocalSeq(1),
        };
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Committed {
                receipt,
                timestamp_ms: 7,
            });
        });
    }
    session.process_sync_events(7).unwrap();
    assert!(
        ids[..BATCH]
            .iter()
            .all(|id| session.doc_sync.is_push_acked(id, 1))
    );
    assert!(!session.doc_sync.is_push_acked(&ids[BATCH], 1));
    // The host stores the changes that the answers brought.
    session.drain_persist_updates();
    session.release_settled_unopened_docs();
    assert_eq!(session.doc_release_mark(), mark + 1);
    let held: Vec<_> = session.unopened_unpushed_docs.keys().collect();
    assert_eq!(held, [&ids[0]], "its last write is not stored yet");
    assert_eq!(session.unpushed_subdocs_to_hydrate(BATCH), ids[BATCH..]);

    session.confirm_doc_write_persisted(&ids[0], 1);
    session.release_settled_unopened_docs();
    assert!(session.unopened_unpushed_docs.is_empty());

    let id = &ids[BATCH];
    let mut page = PageDocSession::new(id, 7).unwrap();
    page.apply_remote_update_v1(&state).unwrap();
    session.merge_web_unopened_doc(id.clone(), page).unwrap();
    assert!(!session.is_doc_loaded(id));
    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation([id.as_str()], 8);
    assert_eq!(peer.with(|s| s.diffs), BATCH + 1);
    assert_eq!(
        peer.with(|s| s.loads.last().cloned()),
        session.doc_address(id)
    );
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_start_reconciles_one_unopened_page_and_managed_docs_after_their_reads() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    let root = session.space_id().to_owned();
    let table = session.managed_workspace_table_ids().remove(0);
    let ids = [root, table, PAGE.to_owned()];
    session.restore_web_replica_mutations(ids.clone(), []);
    session.set_web_local_read_barrier(ids.iter().cloned().collect());
    session.poll_web_reconciliation(ids.iter().map(String::as_str), 4);
    assert!(peer.with(|s| s.loads.is_empty()));

    let root_bytes = session.local_doc_state_v1(&ids[0]).unwrap();
    {
        use affine_store::workspace_db::WORKSPACE_DB_TABLE_NAMES;
        let mut directory = session.directory().lock_directory();
        directory
            .db_mut()
            .apply_remote_root_update(&root_bytes)
            .unwrap();
        directory
            .db_mut()
            .load_db_table(WORKSPACE_DB_TABLE_NAMES[0], &[0, 0])
            .unwrap();
    }
    let state = typed_states(&["pending local state"]).remove(0);
    let mut page = PageDocSession::new(PAGE, 7).unwrap();
    page.apply_remote_update_v1(&state).unwrap();
    session.merge_web_unopened_doc(PAGE.into(), page).unwrap();
    assert_eq!(session.unopened_loaded_doc_count(), 1);
    assert!(ids.iter().all(|id| !session.is_doc_loaded(id)));
    session.set_web_local_read_barrier(Default::default());
    session.poll_web_reconciliation(ids.iter().map(String::as_str), 5);
    assert_eq!(peer.with(|s| s.diffs), ids.len());
    for id in &ids {
        let address = session.doc_address(id).unwrap();
        let state = session.local_doc_state_v1(id).unwrap();
        catalog_loaded(&peer, address.clone(), &state, 6);
        peer.with(|s| {
            s.events.push(PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address,
                    seq: LocalSeq(1),
                },
                timestamp_ms: 7,
            })
        });
    }
    session.process_sync_events(7).unwrap();
    assert!(ids.iter().all(|id| session.doc_sync.is_push_acked(id, 1)));
    session.drain_persist_updates();
    session.release_settled_unopened_docs();
    assert_eq!(session.unopened_loaded_doc_count(), 0);
}

#[test]
fn web_release_mark_changes_only_when_an_unopened_page_leaves() {
    let (mut session, _) = catalog_session(1, None);
    let mark = session.doc_release_mark();
    session.release_settled_unopened_docs();
    assert!(session.take_unopened_unpushed_doc(PAGE).is_none());
    assert_eq!(session.doc_release_mark(), mark);
    let page = PageDocSession::new(PAGE, 7).unwrap();
    session.merge_web_unopened_doc(PAGE.into(), page).unwrap();
    assert!(session.take_unopened_unpushed_doc(PAGE).is_some());
    assert_eq!(session.doc_release_mark(), mark + 1);
}

#[test]
fn web_catalog_confirmed_tombstone_discards_a_foreground_page_with_a_pending_write() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    let page = PageDocSession::new(PAGE, 7).unwrap();
    session.register_loaded_doc(PAGE, page);
    session.restore_web_replica_mutations([PAGE.to_owned()], []);
    let address = session.doc_address(PAGE).unwrap();
    session.set_catalog_foreground(std::slice::from_ref(&address));

    session.discard_web_replica_writes(PAGE, true);
    session.request_foreground_doc(&address, 5);
    session.poll_web_reconciliation([PAGE], 5);
    assert!(session.is_permanently_deleted(PAGE));
    assert!(!session.is_doc_loaded(PAGE));
    assert!(peer.with(|s| s.loads.is_empty() && s.pushes.is_empty()));
    assert!(session.drain_pending_deleted_docs().is_empty());
}

pub(super) fn broadcast_behind_disk_barrier(
    session: &mut WorkspaceSession,
    peer: &ScriptedPeer,
    updates: &[(&str, &[u8])],
) {
    let events = updates
        .iter()
        .map(|(id, update)| PeerSyncEvent::Updated {
            address: session.doc_address(id).unwrap(),
            updates_v1: vec![update.to_vec()],
            timestamp_ms: 5,
        })
        .collect::<Vec<_>>();
    session.set_web_local_read_barrier(updates.iter().map(|(id, _)| (*id).to_owned()).collect());
    peer.with(|script| script.events.extend(events));
    session.process_sync_events(5).unwrap();
    assert!(session.drain_persist_updates().is_empty());
    assert!(
        updates
            .iter()
            .all(|(id, _)| session.doc_sync.has_subscription_gap(id))
    );
    session.set_web_local_read_barrier(Default::default());
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_barrier_release_repairs_the_root_and_a_managed_table() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    session.restore_web_replica_mutations([], []);
    let root = session.space_id().to_owned();
    let folders = WorkspaceDbTableName::Folders;
    let table = folders.local_doc_id();
    let root_before = session.local_doc_state_v1(&root).unwrap();
    let mut remote =
        WorkspaceDb::from_root_update_v1(&root, "alice", 18, &root_before, &[]).unwrap();
    let added = "added-behind-barrier";
    let root_update = remote
        .create_page(PageIdSource::Explicit(added), "Remote page", 5)
        .unwrap()
        .update
        .unwrap();
    let table_update = remote
        .upsert_db_row(
            folders,
            &FolderRow {
                id: "remote-folder".into(),
                parent_id: None,
                data: "Remote folder".into(),
                folder_type: "folder".into(),
                index: "a0".into(),
            },
        )
        .unwrap();
    session
        .directory()
        .lock_directory()
        .db_mut()
        .load_db_table(folders, &[0, 0])
        .unwrap();
    session.doc_sync.on_doc_loaded(&table, 3);
    assert!(session.doc_sync.is_synced(&root) && session.doc_sync.is_synced(&table));

    broadcast_behind_disk_barrier(
        &mut session,
        &peer,
        &[(&root, &root_update), (&table, &table_update)],
    );
    assert!(peer.with(|s| s.loads.is_empty()));
    session.process_sync_events(6).unwrap();
    let root_address = session.doc_address(&root).unwrap();
    let table_address = session.doc_address(&table).unwrap();
    assert_eq!(peer.with(|s| s.diffs), 2);
    assert_eq!(
        peer.with(|s| s.loads.clone()),
        [table_address.clone(), root_address.clone()]
    );
    catalog_loaded(&peer, root_address, &root_update, 5);
    catalog_loaded(&peer, table_address, &table_update, 5);
    session.process_sync_events(7).unwrap();
    let persisted = session.drain_persist_updates();
    assert_eq!(
        persisted
            .iter()
            .map(|update| update.doc_id.as_str())
            .collect::<Vec<_>>(),
        [root.as_str(), table.as_str()]
    );
    let directory = session.directory().lock_directory();
    assert!(
        directory
            .db()
            .root()
            .list_pages()
            .unwrap()
            .iter()
            .any(|page| page.id == added)
    );
    assert!(
        directory
            .db()
            .has_db_row_entry(folders, "remote-folder")
            .unwrap()
    );
    assert_eq!(peer.with(|s| s.loads.len()), 2);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn web_catalog_barrier_release_repairs_the_root_after_an_in_flight_load() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    session.restore_web_replica_mutations([], []);
    let root = session.space_id().to_owned();
    session.dispatch_incremental_load(&root, 4);
    assert!(matches!(
        session.doc_sync.catalog.loads.get(&root),
        Some(LoadOwner::Foreground { full: false })
    ));
    let root_before = session.local_doc_state_v1(&root).unwrap();
    let mut remote =
        WorkspaceDb::from_root_update_v1(&root, "alice", 18, &root_before, &[]).unwrap();
    let update = remote
        .create_page(PageIdSource::Explicit("remote-page"), "Remote page", 5)
        .unwrap()
        .update
        .unwrap();
    broadcast_behind_disk_barrier(&mut session, &peer, &[(&root, &update)]);
    session.process_sync_events(6).unwrap();
    assert_eq!(peer.with(|s| s.diffs), 1);
    let address = session.doc_address(&root).unwrap();
    catalog_loaded(&peer, address.clone(), &[0, 0], 4);
    session.process_sync_events(7).unwrap();
    assert_eq!(peer.with(|s| s.diffs), 2);
    assert_eq!(peer.with(|s| s.loads.clone()), [address.clone(), address]);
}

#[test]
fn web_catalog_barrier_release_repairs_a_synced_unopened_page() {
    let (mut session, peer) = catalog_session(1, None);
    catalog_system_ready(&mut session);
    session.restore_web_replica_mutations([], []);
    let updates = typed_states(&["stored", "remote change"]);
    let mut page = PageDocSession::new(PAGE, 12).unwrap();
    page.apply_remote_update_v1(&updates[0]).unwrap();
    session
        .merge_web_unopened_doc(PAGE.to_owned(), page)
        .unwrap();
    session.doc_sync.on_doc_loaded(PAGE, 3);
    assert!(!session.is_doc_loaded(PAGE));
    assert!(session.doc_sync.is_synced(PAGE));
    assert!(!session.doc_sync.needs_reconcile_push(PAGE));
    broadcast_behind_disk_barrier(&mut session, &peer, &[(PAGE, &updates[1])]);
    assert!(peer.with(|s| s.loads.is_empty()));
    session.process_sync_events(6).unwrap();
    let address = session.doc_address(PAGE).unwrap();
    assert_eq!(peer.with(|s| s.diffs), 1);
    assert_eq!(
        peer.with(|s| s.loads.clone()),
        std::slice::from_ref(&address)
    );
    catalog_loaded(&peer, address, &updates[1], 5);
    session.process_sync_events(7).unwrap();
    assert_eq!(session.drain_persist_updates().len(), 1);
    assert!(!session.is_doc_loaded(PAGE));
    assert_eq!(peer.with(|s| s.loads.len()), 1);
}

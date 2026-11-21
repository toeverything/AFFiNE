//! Authoritative document-lifecycle mutations on [`WorkspaceSession`] (rename, trash, restore,
//! permanent delete, and WAL flush queue management). Journal binding, favorites, and folder
//! placement live in `organize`.

mod custom_properties;
mod open_docs;
#[cfg(all(test, feature = "cloud-sync"))]
mod open_docs_tests;
mod organize;
mod persist;
mod remote_apply;
mod updated_date;

pub(crate) use open_docs::OpenDocTracker;
pub use open_docs::{DEFAULT_MAX_OPEN_DOCS, DocInstanceGen, EvictedOpenDocs};
pub(crate) use updated_date::EditWindow;

#[cfg(not(target_family = "wasm"))]
pub(crate) use persist::RowProof;
pub(crate) use persist::RowStamp;
#[cfg(feature = "cloud-sync")]
pub(crate) use remote_apply::page_apply_error;

#[cfg(feature = "cloud-sync")]
use affine_store::{LocalSeq, PeerSyncState};
use affine_store::{PushIntent, workspace_db::PendingDocUpdate};
use blocksuite_editor::EditorDocId;
#[cfg(any(feature = "cloud-sync", not(target_family = "wasm")))]
use blocksuite_playground_doc::session::PageDocSession;
use blocksuite_playground_doc::{
    crdt_v1::{crdt_update_waits_beyond_sv_v1, merge_crdt_updates_v1},
    read::BlockContent,
};

use crate::{
    ClientError, ClientResult,
    doc_sync::is_non_empty_update,
    session::{
        UnhydratedDelta, UnhydratedDeltaOrigin, WorkspaceSession, rotate_page_client_if_required,
    },
};

#[cfg(feature = "cloud-sync")]
use crate::remote::PushUpdate;

/// Merge the updates of the commits of one local change into one update. A single update goes
/// out as it is. `None` tells that the change wrote nothing.
fn merge_commit_updates(
    updates: impl IntoIterator<Item = Vec<u8>>,
) -> ClientResult<Option<Vec<u8>>> {
    let mut updates: Vec<Vec<u8>> = updates
        .into_iter()
        .filter(|u| is_non_empty_update(u))
        .collect();
    if updates.len() < 2 {
        return Ok(updates.pop());
    }
    let slices: Vec<&[u8]> = updates.iter().map(Vec::as_slice).collect();
    merge_crdt_updates_v1(&slices)
        .map(Some)
        .map_err(|e| ClientError::Store(e.to_string()))
}

impl WorkspaceSession {
    /// Resend existing local state of `doc_id` for cold-start reconciliation. The push writes no
    /// new SQLite row.
    #[cfg(feature = "cloud-sync")]
    pub(crate) fn push_reconcile_doc_update(
        &mut self,
        doc_id: &str,
        update: Vec<u8>,
        intent: PushIntent,
        now_ms: i64,
    ) -> ClientResult<()> {
        if let Some(address) = self.doc_address(doc_id)
            && let Some(peer) = &mut self.sync
        {
            let seq = self.doc_sync.next_push_sequence(doc_id);
            peer.push(
                PushUpdate {
                    address,
                    seq: LocalSeq(seq),
                    update_v1: update,
                    intent,
                },
                now_ms,
            )?;
            self.doc_sync.record_reconcile_push_dispatched(doc_id);
        }
        Ok(())
    }

    /// Merge authoritative local Yjs V1 CRDT update bytes (for example produced by an embedded
    /// `PlaygroundView`) into this session's `PageDocSession`, updating the directory snapshot,
    /// `peer`, and `pending_persist_updates` whenever the encoded CRDT state
    /// (`StructStore` or `DeleteSet`) advances.
    pub fn merge_local_doc_update(
        &mut self,
        doc_id: &str,
        update_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<bool> {
        if update_v1.is_empty()
            || update_v1 == [0, 0]
            || self.doc_sync.is_permanently_deleted(doc_id)
        {
            return Ok(false);
        }
        let is_open = self.open_docs.contains_key(doc_id);
        let page_opt = if is_open {
            self.open_docs.get_mut(doc_id)
        } else {
            self.unopened_unpushed_docs.get_mut(doc_id)
        };
        let Some(page) = page_opt else {
            // Document is not yet hydrated from SQLite; stage the delta without inserting an
            // empty PageDocSession into `open_docs` so later hydration merges with the disk base.
            if self
                .unhydrated_pending_deltas
                .get(doc_id)
                .is_some_and(|staged| staged.iter().any(|delta| delta.update == update_v1))
            {
                return Ok(false);
            }
            let push = self.push_local_doc_update(doc_id, update_v1, PushIntent::Update, now_ms)?;
            self.unhydrated_pending_deltas
                .entry(doc_id.to_string())
                .or_default()
                .push(UnhydratedDelta {
                    update: update_v1.to_vec(),
                    timestamp_ms: Some(now_ms),
                    origin: UnhydratedDeltaOrigin::Local,
                });
            self.push_stamped_persist_update(
                PendingDocUpdate {
                    doc_id: doc_id.to_string(),
                    update: update_v1.to_vec(),
                },
                push.stamp(),
            );
            // The disk base is not in memory yet. Only a nonempty V1 delta can be an edit.
            if crdt_update_waits_beyond_sv_v1(&[0], update_v1).unwrap_or(false) {
                self.record_page_edit(doc_id, None, now_ms)?;
            }
            return Ok(true);
        };
        let applied = page
            .apply_remote_update_v1(update_v1)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        rotate_page_client_if_required(page)?;
        let commit = merge_commit_updates(applied.commits.into_iter().map(|c| c.update))?;
        let integrated = commit.is_some();
        let diff = match commit {
            // A single local edit comes back as its own commit.
            Some(diff) if diff == update_v1 => diff,
            // Keep a part of the update that waits for a missing update, so that storage and the
            // server get it now.
            commit => {
                let sv = page
                    .encode_state_vector_v1()
                    .map_err(|e| ClientError::Store(e.to_string()))?;
                let waits = crdt_update_waits_beyond_sv_v1(&sv, update_v1)
                    .map_err(|e| ClientError::Store(e.to_string()))?;
                match (commit, waits) {
                    (Some(diff), true) => merge_crdt_updates_v1(&[&diff, update_v1])
                        .map_err(|e| ClientError::Store(e.to_string()))?,
                    (Some(diff), false) => diff,
                    (None, true) => update_v1.to_vec(),
                    (None, false) => return Ok(false),
                }
            }
        };
        let page_rev = page.revision();
        let snapshot = is_open
            .then(|| page.read_page_snapshot_arc().ok())
            .flatten();
        let push =
            self.push_local_doc_update(doc_id, diff.as_slice(), PushIntent::Update, now_ms)?;
        self.push_stamped_persist_update(
            PendingDocUpdate {
                doc_id: doc_id.to_string(),
                update: diff,
            },
            push.stamp(),
        );
        // A waiting fragment also goes to storage, but has no local transaction yet.
        if integrated {
            let title = snapshot
                .as_ref()
                .and_then(|snap| match &snap.root.as_ref()?.content {
                    BlockContent::Page { title } => Some(title.plain.as_str()),
                    _ => None,
                });
            self.record_page_edit(doc_id, title, now_ms)?;
        }
        if let Some(snap) = snapshot {
            self.directory
                .upsert_doc_snapshot(&EditorDocId::new(doc_id), snap, page_rev);
        }
        self.touch_open_doc(doc_id);
        Ok(true)
    }

    /// Rename `doc_id` authoritatively in both `WorkspaceRootDoc` (`meta.pages`) and its open
    /// `PageDocSession` (`affine:page` `prop:title`), queuing root and page CRDT updates for
    /// `peer` and SQLite WAL persistence.
    pub fn rename_document(
        &mut self,
        doc_id: &str,
        new_title: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let mut changed = self
            .directory
            .lock_directory()
            .db()
            .root()
            .get_page(doc_id)?
            .ok_or_else(|| ClientError::DocNotFound(doc_id.to_owned()))?
            .title
            != new_title;
        if let Some(page) = self.open_docs.get_mut(doc_id) {
            let snap = page
                .read_page_snapshot_arc()
                .map_err(|e| ClientError::Store(e.to_string()))?;
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
                && title.plain != new_title
            {
                let ts = now_ms.max(0) as u64;
                let old_len = title.plain.encode_utf16().count() as u64;
                let removed = if old_len > 0 {
                    page.remove_text(&root.id, "prop:title", 0, old_len, ts)
                        .map_err(|e| ClientError::Store(e.to_string()))?
                } else {
                    None
                };
                let inserted = if new_title.is_empty() {
                    None
                } else {
                    page.insert_text(&root.id, "prop:title", 0, new_title, ts)
                        .map_err(|e| ClientError::Store(e.to_string()))?
                };
                if let Some(diff) =
                    merge_commit_updates(removed.into_iter().chain(inserted).map(|c| c.update))?
                {
                    let updated_snap = page
                        .read_page_snapshot_arc()
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                    let page_rev = page.revision();
                    self.directory.upsert_doc_snapshot(
                        &EditorDocId::new(doc_id),
                        updated_snap,
                        page_rev,
                    );
                    let push = self.push_local_doc_update(
                        doc_id,
                        diff.as_slice(),
                        PushIntent::Update,
                        now_ms,
                    )?;
                    self.push_stamped_persist_update(
                        PendingDocUpdate {
                            doc_id: doc_id.to_string(),
                            update: diff,
                        },
                        push.stamp(),
                    );
                    changed = true;
                }
            }
        }
        if changed {
            self.record_page_edit(doc_id, Some(new_title), now_ms)?;
        }
        Ok(changed)
    }

    /// Soft-delete (trash) `doc_id` in `WorkspaceRootDoc` and queue the root update for sync/WAL.
    pub fn trash_document(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .trash_page(doc_id, now_ms)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        if let Some(bytes) = root_update {
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes,
                PushIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
            return Ok(true);
        }
        Ok(false)
    }

    /// Restore a trashed `doc_id` in `WorkspaceRootDoc` and queue the root update for sync/WAL.
    pub fn restore_document(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .restore_page(doc_id)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        if let Some(bytes) = root_update {
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes,
                PushIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
            return Ok(true);
        }
        Ok(false)
    }

    /// Permanently delete `doc_id` from `WorkspaceRootDoc` (`meta.pages` and `spaces`), evict any
    /// in-memory open page session, discard queued offline pushes for `doc_id`, issue
    /// `space:delete-doc` when connected, and queue `doc_id` for SQLite WAL row deletion
    /// (`updates`, `snapshots`, `clocks`, `indexer_sync`) plus a durable tombstone in `peer_clocks`.
    pub fn delete_document_permanently(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .delete_page(doc_id)
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        self.edit_windows.remove(doc_id);
        self.open_docs.remove(doc_id);
        self.open_marks.forget_doc(doc_id);
        self.unopened_unpushed_docs.remove(doc_id);
        self.disk_baseline_doc_ids.remove(doc_id);
        self.unhydrated_pending_deltas.remove(doc_id);
        self.forget_unverified_remote_doc(doc_id);
        self.evicted_remote_doc_ids.retain(|id| id != doc_id);
        #[cfg(not(target_family = "wasm"))]
        self.clock_receipts.forget(doc_id);
        #[cfg(feature = "cloud-sync")]
        let address = self.doc_address(doc_id);
        #[cfg(feature = "cloud-sync")]
        if let Some(address) = &address
            && let Some(peer) = &mut self.sync
        {
            peer.discard(address);
        }
        self.doc_sync.mark_permanently_deleted(doc_id);
        #[cfg(feature = "cloud-sync")]
        self.remove_doc_image_blob_refs(doc_id);
        if self.active_doc_id.as_deref() == Some(doc_id) {
            self.active_doc_id = None;
        }
        self.pending_persist_updates
            .retain(|(u, _)| u.doc_id != doc_id);
        if !self.pending_deleted_docs.iter().any(|d| d == doc_id) {
            self.pending_deleted_docs.push(doc_id.to_string());
        }
        #[cfg(feature = "cloud-sync")]
        if let Some(address) = address
            && let Some(peer) = &mut self.sync
            && peer.state() == PeerSyncState::Ready
            && peer.delete(address, now_ms).is_ok()
        {
            self.doc_sync.mark_delete_in_flight(doc_id);
        }
        if let Some(bytes) = root_update {
            let push = self.push_local_doc_update(
                self.space_id.clone(),
                bytes,
                PushIntent::Update,
                now_ms,
            )?;
            self.drain_directory_updates_stamped(push);
            return Ok(true);
        }
        Ok(false)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_persisted_delete_tombstones(&mut self, doc_ids: Vec<String>) {
        self.doc_sync.seed_persisted_delete_tombstones(doc_ids);
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_acked_local_delete_tombstones(&mut self, doc_ids: Vec<String>) {
        self.doc_sync.seed_acked_local_delete_tombstones(doc_ids);
    }

    /// Continue the push numbering of `doc_id` after the highest sequence number in storage.
    pub fn seed_doc_local_seq(&mut self, doc_id: &str, last_seq: u64) {
        self.doc_sync.seed_doc_local_seq(doc_id, last_seq);
    }

    /// Restore the push state of `doc_id` that storage kept across a reopen.
    pub fn restore_doc_pushes(
        &mut self,
        doc_id: &str,
        acked_seq: Option<u64>,
        pending_unacked: &[u64],
        out_of_order_acked: &[u64],
    ) {
        self.doc_sync
            .restore_doc_pushes(doc_id, acked_seq, pending_unacked, out_of_order_acked);
    }

    /// Restore Web replica mutations that are still waiting for a server receipt.
    #[cfg(feature = "cloud-sync")]
    pub fn restore_web_replica_mutations(
        &mut self,
        unpushed: impl IntoIterator<Item = String>,
        deleted: impl IntoIterator<Item = String>,
    ) {
        self.web_replica = true;
        self.doc_sync.seed_persisted_delete_tombstones(deleted);
        self.doc_sync.seed_unpushed_docs(unpushed);
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_unpushed_docs(&mut self, doc_ids: impl IntoIterator<Item = String>) {
        self.doc_sync.seed_unpushed_docs(doc_ids);
    }

    /// Keep a page with unacknowledged local changes in memory for its push, without opening it.
    #[cfg(any(feature = "cloud-sync", not(target_family = "wasm")))]
    pub fn register_unopened_unpushed_doc(&mut self, doc_id: String, page: PageDocSession) {
        if !self.doc_sync.is_permanently_deleted(&doc_id) && !self.open_docs.contains_key(&doc_id) {
            self.unopened_unpushed_docs.insert(doc_id, page);
        }
    }

    /// Unopened subdocs with local changes that the server has not acknowledged, up to the free
    /// slots of a batch of `limit` in-memory unopened subdocs. Empty while the session is offline.
    #[cfg(all(feature = "cloud-sync", not(target_family = "wasm")))]
    pub(crate) fn unpushed_subdocs_to_hydrate(&self, limit: usize) -> Vec<String> {
        if !self.is_sync_ready() {
            return Vec::new();
        }
        self.doc_sync
            .pending_push_doc_ids()
            .into_iter()
            .filter(|id| {
                !self.has_local_state(id)
                    && self.doc_sync.needs_reconcile_push(id)
                    && !self.doc_sync.is_load_in_flight(id)
            })
            .take(limit.saturating_sub(self.unopened_unpushed_docs.len()))
            .collect()
    }

    /// Drop unopened subdocs whose local changes the server holds and the store records as pushed.
    #[cfg(any(feature = "cloud-sync", not(target_family = "wasm")))]
    pub fn release_settled_unopened_docs(&mut self) {
        // The flush of a SQLite store takes the documents that the server holds. A Web replica
        // has no such flush, and its store records each receipt before this call.
        #[cfg(feature = "cloud-sync")]
        if self.web_replica {
            let unsaved = self
                .doc_sync
                .drain_server_held_docs()
                .into_iter()
                .filter(|id| self.awaits_store(id))
                .collect();
            self.doc_sync.restore_server_held_docs(unsaved);
        }
        let before = self.unopened_unpushed_docs.len();
        let doc_sync = &self.doc_sync;
        #[cfg(feature = "cloud-sync")]
        let mut released = Vec::new();
        self.unopened_unpushed_docs.retain(|id, _| {
            let settled = doc_sync.is_settled(id);
            #[cfg(feature = "cloud-sync")]
            if settled {
                released.push(id.clone());
            }
            !settled
        });
        if self.unopened_unpushed_docs.len() < before {
            self.open_marks.note_release();
        }
        #[cfg(feature = "cloud-sync")]
        self.requeue_catalog_docs_after_release(released);
    }

    /// Take a page that is in memory only for its push.
    #[cfg(any(feature = "cloud-sync", not(target_family = "wasm")))]
    pub fn take_unopened_unpushed_doc(&mut self, doc_id: &str) -> Option<PageDocSession> {
        let page = self.unopened_unpushed_docs.remove(doc_id);
        if page.is_some() {
            self.open_marks.note_release();
        }
        page
    }

    pub fn is_permanently_deleted(&self, doc_id: &str) -> bool {
        self.doc_sync.is_permanently_deleted(doc_id)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn drain_acked_remote_deletes_for_flush(&mut self) -> Vec<String> {
        self.doc_sync.drain_acked_deletes_for_flush()
    }
}

#[cfg(all(test, feature = "cloud-sync"))]
mod tests {
    use affine_store::{DocDiff, PeerSyncEvent};
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    use super::*;
    use crate::{
        doc_sync::{DocSyncPhase, MAX_LOADING_STAGED_DELTAS},
        host::{HostKind, MemoryHostBridge},
        test_peer::MemoryDocumentPeer,
    };

    #[test]
    fn passive_unknown_broadcasts_stay_zero_resident_and_active_load_doc_does_not_drop_deltas() {
        const SYNC_URL: &str = "https://app.affine.pro";
        let mut host = MemoryHostBridge::new(HostKind::Native, "inst-passive");
        let mut session = WorkspaceSession::new(
            "ws-passive",
            "u-1",
            21,
            HostKind::Native,
            "affine-cloud",
            SYNC_URL,
            1_000,
        )
        .unwrap();

        let peer = MemoryDocumentPeer::default();
        session.bind_document_peer(Box::new(peer.clone())).unwrap();
        session.on_ws_open(&mut host, SYNC_URL, 1_050).unwrap();

        let entries_before = session.doc_sync().entry_count();
        let payload = vec![0xab; 4096];
        for i in 0..2_000usize {
            let doc_id = format!("unknown-doc-{}", i % 200);
            let address = session.doc_address(&doc_id).unwrap();
            peer.set_event(PeerSyncEvent::Updated {
                address,
                updates_v1: vec![payload.clone()],
                timestamp_ms: 2_000 + i as i64,
            });
            session
                .on_tick(&mut host, SYNC_URL, 2_000 + i as i64)
                .unwrap();
        }
        assert_eq!(
            session.unhydrated_pending_delta_doc_count(),
            0,
            "2,000 passive unknown-doc broadcasts must leave zero resident unhydrated docs"
        );
        assert_eq!(
            session.unhydrated_pending_delta_bytes(),
            0,
            "2,000 passive unknown-doc broadcasts must leave zero resident bytes"
        );
        assert_eq!(
            session.doc_sync().entry_count(),
            entries_before,
            "passive unknown-doc broadcasts must not grow DocSyncCoordinator entries"
        );

        // Active LoadingRemote load-doc with burst > MAX_LOADING_STAGED_DELTAS keeps staging
        // bounded and schedules a follow-up incremental load-doc after DocLoaded applies.
        let active_doc = "remote-burst-doc";
        assert_eq!(session.doc_sync.begin_remote_load(active_doc), Ok(true));
        let address = session.doc_address(active_doc).unwrap();
        session
            .sync
            .as_mut()
            .unwrap()
            .load(address.clone(), 5_000)
            .unwrap();
        session.doc_sync.mark_load_in_flight(active_doc);

        let mut server = PageDocSession::new(active_doc, 900).unwrap();
        server
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Burst".into(),
                },
                None,
                None,
                5_001,
            )
            .unwrap();
        server
            .add_block(
                "note-1",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                5_002,
            )
            .unwrap();
        let base_full = server.encode_update_v1().unwrap();
        let base_sv = server.encode_state_vector_v1().unwrap();

        let mut last_sv = base_sv.clone();
        for idx in 0..(MAX_LOADING_STAGED_DELTAS + 5) {
            server
                .add_block(
                    &format!("p-{idx}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("item-{idx}"),
                    },
                    Some("note-1"),
                    None,
                    5_100 + idx as u64,
                )
                .unwrap();
            let delta = server.encode_diff_v1(&last_sv).unwrap();
            last_sv = server.encode_state_vector_v1().unwrap();
            peer.set_event(PeerSyncEvent::Updated {
                address: address.clone(),
                updates_v1: vec![delta],
                timestamp_ms: 5_100 + idx as i64,
            });
            session
                .on_tick(&mut host, SYNC_URL, 5_100 + idx as i64)
                .unwrap();
        }
        let staged_len = match &session.doc_sync().entry(active_doc).unwrap().phase {
            DocSyncPhase::LoadingRemote { staged_deltas } => staged_deltas.len(),
            other => panic!("expected LoadingRemote, got {other:?}"),
        };
        assert_eq!(
            staged_len, MAX_LOADING_STAGED_DELTAS,
            "active LoadingRemote staging must stay bounded at MAX_LOADING_STAGED_DELTAS"
        );
        assert!(
            session
                .doc_sync()
                .entry(active_doc)
                .unwrap()
                .stale_reload_needed,
            "overflowing staging cap must arm stale_reload_needed"
        );

        let loads_before = peer
            .take_loads()
            .into_iter()
            .filter(|a| a == &address)
            .count();
        assert_eq!(loads_before, 1);
        peer.set_event(PeerSyncEvent::Loaded {
            address: address.clone(),
            diff: DocDiff {
                update_v1: base_full,
                state_vector_v1: base_sv,
            },
            timestamp_ms: 5_500,
        });
        session.on_tick(&mut host, SYNC_URL, 5_500).unwrap();
        let loads_after = loads_before
            + peer
                .take_loads()
                .into_iter()
                .filter(|a| a == &address)
                .count();
        assert_eq!(
            loads_after,
            loads_before + 1,
            "bounded overflow during active load-doc must immediately trigger follow-up incremental load-doc"
        );
        assert!(session.doc_sync().is_load_in_flight(active_doc));

        // Verify follow-up incremental load-doc delivers the tail deltas beyond MAX_LOADING_STAGED_DELTAS.
        let hydrated_sv = session
            .open_document(active_doc)
            .unwrap()
            .encode_state_vector_v1()
            .unwrap();
        let tail_diff = server.encode_diff_v1(&hydrated_sv).unwrap();
        peer.set_event(PeerSyncEvent::Loaded {
            address,
            diff: DocDiff {
                update_v1: tail_diff,
                state_vector_v1: last_sv,
            },
            timestamp_ms: 5_600,
        });
        session.on_tick(&mut host, SYNC_URL, 5_600).unwrap();
        let final_snap = session.doc_snapshot(active_doc).unwrap();
        let last_block_id = format!("p-{}", MAX_LOADING_STAGED_DELTAS + 4);
        assert!(
            final_snap.block(&last_block_id).is_some(),
            "follow-up incremental load-doc must recover all concurrent broadcasts after cut"
        );

        // Verify lease cleanup across failed load, permission revoked, disconnect, and delete.
        for (doc_id, cleanup_kind) in [
            ("lease-fail", "fail"),
            ("lease-perm", "perm"),
            ("lease-disc", "disc"),
            ("lease-del", "del"),
        ] {
            session.doc_sync.begin_remote_load(doc_id).unwrap();
            session.doc_sync.mark_load_in_flight(doc_id);
            assert!(
                session
                    .doc_sync
                    .stage_remote_delta_if_loading(doc_id, &[1, 2, 3])
            );
            session.doc_sync.mark_stale_reload_needed(doc_id);
            match cleanup_kind {
                "fail" => session.doc_sync.on_load_request_failed(doc_id),
                "perm" => session.doc_sync.on_doc_permission_revoked(doc_id),
                "disc" => session.doc_sync.on_disconnected(),
                "del" => session.doc_sync.mark_permanently_deleted(doc_id),
                _ => unreachable!(),
            }
            let entry = session.doc_sync.entry(doc_id).unwrap();
            assert!(
                !entry.load_in_flight,
                "{cleanup_kind} must clear load_in_flight"
            );
            assert!(
                !entry.stale_reload_needed,
                "{cleanup_kind} must clear stale_reload_needed"
            );
            if let DocSyncPhase::LoadingRemote { staged_deltas } = &entry.phase {
                assert!(
                    staged_deltas.is_empty(),
                    "{cleanup_kind} must clear staged_deltas"
                );
            }
        }
    }
}

#[cfg(test)]
mod local_merge_tests {
    use super::*;
    use crate::{EditorDocMode, HostKind};

    fn local_session_with_doc() -> (WorkspaceSession, String) {
        let mut db = affine_store::workspace_db::WorkspaceDb::new("local-ws", "local-user", 1);
        db.initialize_meta().unwrap();
        let mut session =
            WorkspaceSession::from_local_workspace_db(db, 1, HostKind::Web, 1_000).unwrap();
        let (doc, _) = session
            .create_document("Seed", EditorDocMode::Page, Some("seed"), 1_010)
            .unwrap();
        session.drain_persist_updates();
        (session, doc.id.as_str().to_owned())
    }

    fn body_text(page: &PageDocSession) -> String {
        let snap = page.read_page_snapshot().unwrap();
        let root = snap.root.unwrap();
        root.walk()
            .find_map(|block| match &block.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn merge_local_doc_update_reports_delete_set_and_pending_changes_for_open_and_unopened_docs() {
        for open in [true, false] {
            let (mut session, seed_id) = local_session_with_doc();
            let base = session.doc_update_v1(&seed_id).unwrap();
            let id = if open {
                seed_id
            } else {
                let mut page = PageDocSession::new("unopened", 3).unwrap();
                page.apply_remote_update_v1(&base).unwrap();
                session.register_unopened_unpushed_doc("unopened".to_owned(), page);
                "unopened".to_owned()
            };
            let mut editor = PageDocSession::new(&id, 2).unwrap();
            editor.apply_remote_update_v1(&base).unwrap();
            let mut remote = PageDocSession::new(&id, 4).unwrap();
            remote.apply_remote_update_v1(&base).unwrap();
            let mut edit = |index: u64, text: &str, len: u64, now_ms: u64| {
                let commit = if text.is_empty() {
                    editor.remove_text("p-1", "prop:text", index, len, now_ms)
                } else {
                    editor.insert_text("p-1", "prop:text", index, text, now_ms)
                };
                commit.unwrap().unwrap().update
            };
            let insert = edit(0, "abcdef", 0, 2_000);
            let delete = edit(1, "", 2, 2_001);
            let first = edit(0, "x", 0, 2_002);
            let second = edit(1, "y", 0, 2_003);
            let delete_again = edit(0, "", 1, 2_004);
            let steps = [
                ("insert", &insert, true),
                ("pure delete", &delete, true),
                ("replayed insert under a delete set", &insert, false),
                ("replayed delete", &delete, false),
                ("edit after a gap enters pending", &second, true),
                ("replayed waiting edit is kept again", &second, true),
                ("missing edit applies pending", &first, true),
                ("pure delete under a delete set", &delete_again, true),
            ];
            for ((label, update, expected), now_ms) in steps.into_iter().zip(3_000..) {
                let changed = session.merge_local_doc_update(&id, update, now_ms).unwrap();
                assert_eq!(changed, expected, "open={open}: {label}");
                let writes = session.drain_persist_updates();
                let date_writes = usize::from(open && label == "insert");
                assert_eq!(
                    writes.len(),
                    usize::from(expected) + date_writes,
                    "open={open}: {label}"
                );
                assert_eq!(
                    writes
                        .iter()
                        .filter(|w| w.doc_id == session.space_id())
                        .count(),
                    date_writes
                );
                for write in writes
                    .into_iter()
                    .filter(|w| w.doc_id != session.space_id())
                {
                    assert_eq!(write.doc_id, id, "open={open}: {label}");
                    remote.apply_remote_update_v1(&write.update).unwrap();
                }
            }
            assert_eq!(session.open_docs.contains_key(&id), open);
            let local = if open {
                &session.open_docs[&id]
            } else {
                &session.unopened_unpushed_docs[&id]
            };
            assert_eq!(body_text(&editor), "yadef");
            assert_eq!(body_text(local), "yadef", "open={open}");
            assert_eq!(body_text(&remote), "yadef", "open={open}");
        }
    }

    #[test]
    fn rename_document_reports_root_only_and_page_title_changes() {
        let (mut session, id) = local_session_with_doc();
        // Make the root title differ from the page title.
        session
            .directory()
            .lock_directory()
            .db_mut()
            .rename_page(&id, "Stale")
            .unwrap();
        for (title, expected, page_writes) in [
            ("Seed", true, 0),
            ("Renamed", true, 1),
            ("Renamed", false, 0),
        ] {
            assert_eq!(
                session.rename_document(&id, title, 4_000).unwrap(),
                expected,
                "{title}"
            );
            let writes = session.drain_persist_updates();
            assert_eq!(
                writes.iter().filter(|w| w.doc_id == id).count(),
                page_writes,
                "{title}"
            );
            let root_title = session
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(&id)
                .unwrap()
                .unwrap()
                .title;
            assert_eq!(root_title, title);
        }
    }

    /// The local session and one peer replica that applies every persisted update of `id`.
    struct Replicated {
        session: WorkspaceSession,
        id: String,
        editor: PageDocSession,
        peer: PageDocSession,
    }

    impl Replicated {
        fn new() -> Self {
            let (session, id) = local_session_with_doc();
            let base = session.doc_update_v1(&id).unwrap();
            let replica = |client| {
                let mut page = PageDocSession::new(&id, client).unwrap();
                page.apply_remote_update_v1(&base).unwrap();
                page
            };
            let (editor, peer) = (replica(2), replica(4));
            Self {
                session,
                id,
                editor,
                peer,
            }
        }

        /// Give the peer every page write and return their sizes.
        fn sync_peer(&mut self) -> Vec<usize> {
            let writes = self.session.drain_persist_updates();
            writes
                .iter()
                .filter(|w| w.doc_id == self.id)
                .map(|w| {
                    self.peer.apply_remote_update_v1(&w.update).unwrap();
                    w.update.len()
                })
                .collect()
        }

        /// Compare the peer with the session by state vector, delete set, and page snapshot.
        /// Bytes of a full update can differ, because a local delete keeps its content for undo.
        fn assert_peer_matches(&self, label: &str) {
            let local = &self.session.open_docs[&self.id];
            let state = |page: &PageDocSession| {
                let sv = page.encode_state_vector_v1().unwrap();
                let delete_set = page.encode_diff_v1(&sv).unwrap();
                (sv, delete_set, page.read_page_snapshot().unwrap())
            };
            assert!(
                state(&self.peer) == state(local),
                "{label}: the peer differs"
            );
        }

        /// Write 3,000 separate deleted ranges into the body text of the session.
        fn with_deleted_history() -> Self {
            const DELETED: u64 = 3_000;
            let mut doc = Self::new();
            doc.edit_text(0, &"ab".repeat(DELETED as usize), 0);
            for i in 0..DELETED {
                doc.editor
                    .remove_text("p-1", "prop:text", i, 1, 2_100 + i)
                    .unwrap();
            }
            let state = doc.editor.encode_update_v1().unwrap();
            assert!(
                doc.session
                    .merge_local_doc_update(&doc.id, &state, 2_000)
                    .unwrap()
            );
            doc.sync_peer();
            doc
        }

        fn edit_text(&mut self, index: u64, text: &str, len: u64) -> Vec<u8> {
            let commit = if text.is_empty() {
                self.editor
                    .remove_text("p-1", "prop:text", index, len, 9_000)
            } else {
                self.editor
                    .insert_text("p-1", "prop:text", index, text, 9_000)
            };
            commit.unwrap().unwrap().update
        }
    }

    #[test]
    fn local_merges_and_renames_persist_only_new_changes_over_deleted_history() {
        let mut doc = Replicated::with_deleted_history();
        let full = doc.session.doc_update_v1(&doc.id).unwrap().len();
        let insert = doc.edit_text(0, "z", 0);
        let delete = doc.edit_text(1, "", 1);
        let stale_state = doc.editor.encode_update_v1().unwrap();
        doc.edit_text(0, "q", 0);
        doc.edit_text(3, "", 2);
        let full_state = doc.editor.encode_update_v1().unwrap();
        let hidden_insert = doc.edit_text(0, "w", 0);
        let waiting_delete = doc.edit_text(0, "", 1);
        let steps: [(&str, &[u8], bool); 9] = [
            ("insert", &insert, true),
            ("pure delete", &delete, true),
            ("replayed pure delete", &delete, false),
            ("replayed full state", &stale_state, false),
            ("full state with new items", &full_state, true),
            ("delete that waits for its insert", &waiting_delete, true),
            ("replayed waiting delete", &waiting_delete, true),
            ("insert that frees the waiting delete", &hidden_insert, true),
            ("replayed freed delete", &waiting_delete, false),
        ];
        for (label, update, expected) in steps {
            assert_eq!(
                doc.session
                    .merge_local_doc_update(&doc.id, update, 10_000)
                    .unwrap(),
                expected,
                "{label}"
            );
            let sizes = doc.sync_peer();
            assert_eq!(sizes.len(), usize::from(expected), "{label}");
            assert!(
                sizes.iter().all(|&len| len < 150),
                "{label}: {sizes:?} of {full}"
            );
            doc.assert_peer_matches(label);
        }
        for (title, expected) in [("Renamed", true), ("Renamed", false), ("", true)] {
            assert_eq!(
                doc.session.rename_document(&doc.id, title, 11_000).unwrap(),
                expected,
                "{title:?}"
            );
            let sizes = doc.sync_peer();
            assert_eq!(sizes.len(), usize::from(expected), "{title:?}");
            assert!(
                sizes.iter().all(|&len| len < 150),
                "{title:?}: {sizes:?} of {full}"
            );
            doc.assert_peer_matches(title);
        }
    }

    #[test]
    fn merge_local_doc_update_persists_formatting_cleanup_with_the_remote_change() {
        let bold = || y_octo::TextAttributes::from([("bold".to_string(), y_octo::Any::True)]);
        let mut doc = Replicated::new();
        let text = doc.edit_text(0, "hello", 0);
        assert!(
            doc.session
                .merge_local_doc_update(&doc.id, &text, 3_000)
                .unwrap()
        );
        doc.sync_peer();
        let mut other = PageDocSession::new(&doc.id, 7).unwrap();
        other
            .apply_remote_update_v1(&doc.session.doc_update_v1(&doc.id).unwrap())
            .unwrap();
        let local_bold = doc
            .editor
            .format_text("p-1", "prop:text", 0, 5, bold(), 3_001)
            .unwrap()
            .unwrap()
            .update;
        let other_bold = other
            .format_text("p-1", "prop:text", 0, 5, bold(), 3_002)
            .unwrap()
            .unwrap()
            .update;
        assert!(
            doc.session
                .merge_local_doc_update(&doc.id, &local_bold, 3_003)
                .unwrap()
        );
        doc.sync_peer();
        let mut probe = PageDocSession::new(&doc.id, 8).unwrap();
        probe
            .apply_remote_update_v1(&doc.session.doc_update_v1(&doc.id).unwrap())
            .unwrap();
        assert_eq!(
            probe
                .apply_remote_update_v1(&other_bold)
                .unwrap()
                .commits
                .len(),
            2,
            "the concurrent format adds a cleanup commit"
        );
        assert!(
            doc.session
                .merge_local_doc_update(&doc.id, &other_bold, 3_004)
                .unwrap()
        );
        assert_eq!(doc.sync_peer().len(), 1);
        doc.assert_peer_matches("formatting cleanup");
    }

    #[test]
    fn merge_local_doc_update_keeps_only_the_parts_that_wait_for_missing_updates() {
        let merge = |a: &[u8], b: &[u8]| merge_crdt_updates_v1(&[a, b]).unwrap();
        for case in [
            "mixed insert",
            "mixed delete",
            "known state",
            "stale replay",
        ] {
            let mut doc = Replicated::new();
            let known = doc.edit_text(0, "abc", 0);
            assert!(
                doc.session
                    .merge_local_doc_update(&doc.id, &known, 3_000)
                    .unwrap()
            );
            doc.sync_peer();
            let mut other = PageDocSession::new(&doc.id, 7).unwrap();
            let known_state = doc.session.doc_update_v1(&doc.id).unwrap();
            other.apply_remote_update_v1(&known_state).unwrap();
            let integrable = other
                .insert_text("p-1", "prop:text", 3, "i", 3_001)
                .unwrap()
                .unwrap()
                .update;
            // The session never gets `missing` before the updates that depend on it.
            let missing = doc.edit_text(0, "m", 0);
            let waiting_insert = doc.edit_text(0, "w", 0);
            let waiting_delete = doc.edit_text(1, "", 1);
            let steps: Vec<(&str, Vec<u8>, bool)> = match case {
                "mixed insert" => {
                    vec![("new and waiting", merge(&integrable, &waiting_insert), true)]
                }
                "mixed delete" => {
                    vec![("new and waiting", merge(&integrable, &waiting_delete), true)]
                }
                "known state" => vec![(
                    "known and waiting",
                    merge(&known_state, &waiting_delete),
                    true,
                )],
                _ => vec![
                    ("waiting insert", waiting_insert.clone(), true),
                    ("stale replay", known_state.clone(), false),
                ],
            };
            for (label, update, expected) in steps {
                let changed = doc
                    .session
                    .merge_local_doc_update(&doc.id, &update, 3_100)
                    .unwrap();
                assert_eq!(changed, expected, "{case}: {label}");
                assert_eq!(
                    doc.sync_peer().len(),
                    usize::from(expected),
                    "{case}: {label}"
                );
            }
            // The peer gets `missing` from elsewhere, so it has the waiting parts only from the
            // writes of the session.
            doc.peer.apply_remote_update_v1(&missing).unwrap();
            let expected_text = match case {
                "mixed insert" => "wmabci",
                "mixed delete" => "abci",
                "known state" => "abc",
                _ => "wmabc",
            };
            assert_eq!(body_text(&doc.peer), expected_text, "{case}");
            assert!(
                doc.session
                    .merge_local_doc_update(&doc.id, &missing, 3_200)
                    .unwrap()
            );
            doc.sync_peer();
            doc.assert_peer_matches(case);
        }
    }
}

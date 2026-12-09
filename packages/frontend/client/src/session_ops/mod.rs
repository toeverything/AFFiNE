//! Authoritative document-lifecycle mutations on [`WorkspaceSession`] (rename, trash, restore,
//! permanent delete, and WAL flush queue management). Journal binding, favorites, and folder
//! placement live in `organize`.

mod custom_properties;
mod organize;
mod persist;
mod remote_apply;

#[cfg(not(target_family = "wasm"))]
pub(crate) use persist::RowProof;
pub(crate) use persist::RowStamp;

#[cfg(feature = "cloud-sync")]
use affine_store::{LocalSeq, PeerSyncState};
use affine_store::{PushIntent, workspace_db::PendingDocUpdate};
use blocksuite_editor::EditorDocId;
use blocksuite_playground_doc::read::BlockContent;

use crate::{
    ClientError, ClientResult,
    doc_sync::is_non_empty_update,
    session::{
        UnhydratedDelta, UnhydratedDeltaOrigin, WorkspaceSession, rotate_page_client_if_required,
    },
};

#[cfg(feature = "cloud-sync")]
use crate::remote::PushUpdate;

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
            return Ok(true);
        };
        let before_sv = page
            .encode_state_vector_v1()
            .map_err(|e| ClientError::Store(e.to_string()))?;
        // The diff against the own state vector holds zero structs and only the delete set.
        let before_ds = page
            .encode_diff_v1(&before_sv)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        page.apply_remote_update_v1(update_v1)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        rotate_page_client_if_required(page)?;
        let after_diff = page
            .encode_diff_v1(&before_sv)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        if after_diff == before_ds {
            return Ok(false);
        }
        let diff = if is_non_empty_update(&after_diff) {
            after_diff
        } else {
            page.encode_update_v1()
                .map_err(|e| ClientError::Store(e.to_string()))?
        };
        if is_open {
            // Read both before the next `self` call ends the borrow of `page`.
            let page_rev = page.revision();
            let page_snap = page.read_page_snapshot().ok();
            if let Some(snap) = page_snap {
                if let Some(root) = &snap.root
                    && let BlockContent::Page { title } = &root.content
                {
                    let root_update = {
                        let mut dir = self.directory.lock_directory();
                        let current = dir
                            .db()
                            .root()
                            .get_page(doc_id)
                            .ok()
                            .flatten()
                            .map(|p| p.title);
                        if current
                            .as_deref()
                            .is_some_and(|t| t != title.plain.as_str())
                        {
                            dir.db_mut()
                                .rename_page(doc_id, &title.plain)
                                .map_err(|e| ClientError::Store(e.to_string()))?
                        } else {
                            None
                        }
                    };
                    if let Some(bytes) = root_update {
                        let root_push = self.push_local_doc_update(
                            self.space_id.clone(),
                            bytes,
                            PushIntent::Update,
                            now_ms,
                        )?;
                        self.drain_directory_updates_stamped(root_push);
                    }
                }
                self.directory.upsert_doc_snapshot(
                    &EditorDocId::new(doc_id),
                    std::sync::Arc::new(snap),
                    page_rev,
                );
            }
        }
        let push =
            self.push_local_doc_update(doc_id, diff.as_slice(), PushIntent::Update, now_ms)?;
        self.push_stamped_persist_update(
            PendingDocUpdate {
                doc_id: doc_id.to_string(),
                update: diff,
            },
            push.stamp(),
        );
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
        let mut changed = false;
        let root_update = {
            let mut dir = self.directory.lock_directory();
            dir.db_mut()
                .rename_page(doc_id, new_title)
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
            changed = true;
        }
        if let Some(page) = self.open_docs.get_mut(doc_id) {
            let snap = page
                .read_page_snapshot()
                .map_err(|e| ClientError::Store(e.to_string()))?;
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
                && title.plain != new_title
            {
                let before_sv = page
                    .encode_state_vector_v1()
                    .map_err(|e| ClientError::Store(e.to_string()))?;
                let before_ds = page
                    .encode_diff_v1(&before_sv)
                    .map_err(|e| ClientError::Store(e.to_string()))?;
                let ts = now_ms.max(0) as u64;
                let old_len = title.plain.encode_utf16().count() as u64;
                if old_len > 0 {
                    page.remove_text(&root.id, "prop:title", 0, old_len, ts)
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                }
                if !new_title.is_empty() {
                    page.insert_text(&root.id, "prop:title", 0, new_title, ts)
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                }
                let after_diff = page
                    .encode_diff_v1(&before_sv)
                    .map_err(|e| ClientError::Store(e.to_string()))?;
                // The root rename above can already have set `changed`.
                if after_diff != before_ds {
                    let diff = if is_non_empty_update(&after_diff) {
                        after_diff
                    } else {
                        page.encode_update_v1()
                            .map_err(|e| ClientError::Store(e.to_string()))?
                    };
                    let updated_snap = page
                        .read_page_snapshot()
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                    let page_rev = page.revision();
                    self.directory.upsert_doc_snapshot(
                        &EditorDocId::new(doc_id),
                        std::sync::Arc::new(updated_snap),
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
        self.open_docs.remove(doc_id);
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

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn seed_unpushed_subdoc_baseline(
        &mut self,
        doc_id: String,
        page: blocksuite_playground_doc::session::PageDocSession,
    ) {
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

    /// Drop unopened subdocs whose local changes the server holds and SQLite records as pushed.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn release_settled_unopened_docs(&mut self) {
        let doc_sync = &self.doc_sync;
        self.unopened_unpushed_docs
            .retain(|id, _| !doc_sync.is_settled(id));
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn take_unopened_unpushed_doc(
        &mut self,
        doc_id: &str,
    ) -> Option<blocksuite_playground_doc::session::PageDocSession> {
        self.unopened_unpushed_docs.remove(doc_id)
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
    use blocksuite_playground_doc::session::PageDocSession;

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
                session.seed_unpushed_subdoc_baseline("unopened".to_owned(), page);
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
                ("replayed pending edit", &second, false),
                ("missing edit applies pending", &first, true),
                ("pure delete under a delete set", &delete_again, true),
            ];
            for ((label, update, expected), now_ms) in steps.into_iter().zip(3_000..) {
                let changed = session.merge_local_doc_update(&id, update, now_ms).unwrap();
                assert_eq!(changed, expected, "open={open}: {label}");
                let writes = session.drain_persist_updates();
                assert_eq!(writes.len(), usize::from(expected), "open={open}: {label}");
                for write in writes {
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
}

//! Atomic SQLite mutation flush, deferred server-state checks, and unopened subdoc hydration for
//! [`SqliteWorkspaceStore`].

use std::collections::{BTreeMap, BTreeSet};

use affine_store::{
    LocalSeq,
    sqlite::{CheckedAdvance, PeerProof, UpdateStamp},
    workspace_db::PendingDocUpdate,
};
#[cfg(feature = "cloud-sync")]
use affine_store::{PeerSyncEvent, sqlite::session_mutations::CatalogDocCommit};

use super::SqliteWorkspaceStore;
#[cfg(feature = "cloud-sync")]
use crate::host::HostBridge;
use crate::{
    ClientResult,
    session::WorkspaceSession,
    session_ops::{RowProof, RowStamp},
};

/// Most unopened subdocs with unpushed local changes that a session holds in memory at once.
#[cfg(feature = "cloud-sync")]
const UNPUSHED_SUBDOC_BATCH: usize = 16;

impl SqliteWorkspaceStore {
    /// Atomically flush pending CRDT updates, deletions, tombstones, and scoped `pushed_clock`
    /// advances in one `BEGIN IMMEDIATE` SQLite transaction, then hydrate the next batch of
    /// unopened unpushed subdocs when connected. Cancellation-safe via RAII rollback.
    pub async fn flush_session_mutations(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<usize> {
        self.flush_and_note(session, peer, now_ms, None).await
    }

    /// Flush as [`Self::flush_session_mutations`] does, and add to `written` the documents that
    /// the committed transaction wrote, also when a step after the commit fails.
    pub async fn flush_session_mutations_noting(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
        now_ms: i64,
        written_docs: &mut BTreeSet<String>,
    ) -> ClientResult<usize> {
        self.flush_and_note(session, peer, now_ms, Some(written_docs))
            .await
    }

    async fn flush_and_note(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
        now_ms: i64,
        mut written_docs: Option<&mut BTreeSet<String>>,
    ) -> ClientResult<usize> {
        let written = self
            .commit_session_mutations(session, peer, now_ms, written_docs.as_deref_mut())
            .await?;
        session.release_settled_unopened_docs();
        #[cfg(feature = "cloud-sync")]
        {
            let catalog_written = self
                .commit_cold_catalog_docs(session, now_ms, written_docs)
                .await?;
            self.hydrate_unpushed_subdocs(session, now_ms).await?;
            Ok(written + catalog_written)
        }
        #[cfg(not(feature = "cloud-sync"))]
        Ok(written)
    }

    /// Run one periodic sync tick: flush SQLite mutations, then advance sync timers and frames.
    #[cfg(feature = "cloud-sync")]
    pub async fn on_sync_tick(
        &self,
        session: &mut WorkspaceSession,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        self.flush_and_note(session, None, now_ms, None).await?;
        self.tick_peer_and_flush_invalidations(session, host, ws_url, now_ms)
            .await
    }

    /// Run a sync tick as [`Self::on_sync_tick`] does, and add to `written` the documents that
    /// its committed flush wrote, also when the tick fails after the commit.
    #[cfg(feature = "cloud-sync")]
    pub async fn on_sync_tick_noting(
        &self,
        session: &mut WorkspaceSession,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
        written: &mut BTreeSet<String>,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        self.flush_and_note(session, None, now_ms, Some(written))
            .await?;
        self.tick_peer_and_flush_invalidations(session, host, ws_url, now_ms)
            .await
    }

    #[cfg(feature = "cloud-sync")]
    async fn tick_peer_and_flush_invalidations(
        &self,
        session: &mut WorkspaceSession,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<PeerSyncEvent>> {
        let events = session.on_tick(host, ws_url, now_ms);
        self.flush_catalog_invalidations(session).await?;
        events
    }

    #[cfg(feature = "cloud-sync")]
    async fn flush_catalog_invalidations(
        &self,
        session: &mut WorkspaceSession,
    ) -> ClientResult<()> {
        let invalidation = session.catalog_invalidation();
        if invalidation.all || !invalidation.documents.is_empty() {
            let scope = Self::resolve_session_peer(session, None);
            self.storage
                .invalidate_catalog_pulls(&scope, invalidation.all, &invalidation.documents)
                .await?;
            let committed = invalidation.clone();
            session.confirm_catalog_invalidation(&committed);
        }
        Ok(())
    }

    pub(crate) async fn commit_session_mutations(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
        now_ms: i64,
        written_docs: Option<&mut BTreeSet<String>>,
    ) -> ClientResult<usize> {
        session.flush_page_edits(now_ms, false)?;
        self.persist_queued_blobs(session, peer).await?;
        #[cfg(feature = "cloud-sync")]
        let (catalog_writes, pulled) = {
            self.flush_catalog_invalidations(session).await?;
            let writes = session
                .pending_catalog_writes()
                .into_iter()
                .filter(|write| {
                    if session.is_permanently_deleted(&write.doc_id) {
                        session.discard_deleted_catalog_write(&write.doc_id);
                        return false;
                    }
                    write.foreground
                })
                .collect::<Vec<_>>();
            let pulled = writes
                .iter()
                .map(|write| (write.doc_id.clone(), write.timestamp_ms))
                .collect::<BTreeMap<_, _>>();
            (writes, pulled)
        };
        #[cfg(feature = "cloud-sync")]
        let pulled: BTreeMap<&str, i64> = pulled
            .iter()
            .map(|(id, &timestamp)| (id.as_str(), timestamp))
            .collect();
        #[cfg(not(feature = "cloud-sync"))]
        let pulled = BTreeMap::new();
        struct FlushRollbackGuard<'a> {
            session: &'a mut WorkspaceSession,
            deleted: Vec<String>,
            acked_remote_deletes: Vec<String>,
            server_held_docs: Vec<String>,
            stamped_updates: Vec<(PendingDocUpdate, RowStamp)>,
            committed: bool,
        }

        impl Drop for FlushRollbackGuard<'_> {
            fn drop(&mut self) {
                if !self.committed {
                    self.session.restore_failed_flush(
                        std::mem::take(&mut self.deleted),
                        std::mem::take(&mut self.acked_remote_deletes),
                        std::mem::take(&mut self.server_held_docs),
                        std::mem::take(&mut self.stamped_updates),
                    );
                }
            }
        }

        // Look up the staged and the evicted remote documents in SQLite: another writer can have
        // added them after this session started.
        let unhydrated = session.unhydrated_delta_doc_ids();
        let lookup: Vec<String> = unhydrated
            .iter()
            .chain(&session.evicted_remote_doc_ids)
            .cloned()
            .collect();
        let in_sqlite = if lookup.is_empty() {
            Default::default()
        } else {
            self.storage.existing_doc_ids(&lookup).await?
        };
        let (existing_unhydrated, missing_unhydrated): (Vec<String>, Vec<String>) = unhydrated
            .into_iter()
            .partition(|doc_id| in_sqlite.contains(doc_id));
        if !missing_unhydrated.is_empty() {
            session.discard_remote_unhydrated_deltas_without_baseline(&missing_unhydrated);
        }
        session.settle_evicted_remote_docs(&in_sqlite);
        let deleted = session.drain_pending_deleted_docs();
        let acked_remote_deletes = session.drain_acked_remote_deletes_for_flush();
        let mut stamped_updates = session.drain_stamped_persist_updates();
        stamped_updates.extend(session.drain_unhydrated_deltas_for_docs(&existing_unhydrated));
        let sync_peer = Self::resolve_session_peer(session, peer);
        let create_peer = peer.map(|p| Self::resolve_session_peer(session, Some(p)));
        let has_peer = !sync_peer.trim().is_empty();
        let server_held_docs = if has_peer {
            session.doc_sync.drain_server_held_docs()
        } else {
            Vec::new()
        };
        let held_rows = if has_peer {
            session.clock_receipts.held_rows(&session.doc_sync)
        } else {
            Vec::new()
        };
        if deleted.is_empty()
            && acked_remote_deletes.is_empty()
            && server_held_docs.is_empty()
            && stamped_updates.is_empty()
            && held_rows.is_empty()
            && pulled.is_empty()
        {
            return Ok(0);
        }
        let mut rollback = FlushRollbackGuard {
            session,
            deleted,
            acked_remote_deletes,
            server_held_docs,
            stamped_updates,
            committed: false,
        };
        let acked_set: std::collections::HashSet<&str> = rollback
            .acked_remote_deletes
            .iter()
            .map(String::as_str)
            .collect();
        let tombstone_remote_deletes: Vec<String> = rollback
            .deleted
            .iter()
            .filter(|id| !acked_set.contains(id.as_str()))
            .cloned()
            .collect();
        let updates: Vec<PendingDocUpdate> = rollback
            .stamped_updates
            .iter()
            .map(|(u, _)| u.clone())
            .collect();
        #[cfg(feature = "cloud-sync")]
        let doc_sync = &rollback.session.doc_sync;
        let update_stamps: Vec<UpdateStamp> = rollback
            .stamped_updates
            .iter()
            .map(|entry| {
                let stamp = entry.1;
                #[cfg(feature = "cloud-sync")]
                let local_seq = match stamp.proof {
                    RowProof::Pushed(seq) => Some(LocalSeq(seq)),
                    RowProof::Remote | RowProof::Unproven => None,
                };
                #[cfg(not(feature = "cloud-sync"))]
                let local_seq = None;
                UpdateStamp {
                    event_ms: stamp.event_ms,
                    held_by_peer: has_peer
                        && match stamp.proof {
                            RowProof::Remote => true,
                            #[cfg(feature = "cloud-sync")]
                            RowProof::Pushed(seq) => doc_sync.is_push_acked(&entry.0.doc_id, seq),
                            RowProof::Unproven => false,
                        },
                    local_seq,
                }
            })
            .collect();
        let acked_seq_prefixes: Vec<(String, LocalSeq)> = if has_peer {
            let mut prefixes: BTreeMap<&str, u64> = BTreeMap::new();
            let candidate_ids = held_rows
                .iter()
                .map(|r| r.doc_id.as_str())
                .chain(rollback.server_held_docs.iter().map(String::as_str))
                .chain(updates.iter().map(|u| u.doc_id.as_str()));
            for doc_id in candidate_ids {
                if let Some(acked) = rollback
                    .session
                    .doc_sync
                    .entry(doc_id)
                    .and_then(|e| e.acked_push_seq)
                {
                    prefixes
                        .entry(doc_id)
                        .and_modify(|prev| *prev = (*prev).max(acked))
                        .or_insert(acked);
                }
            }
            prefixes
                .into_iter()
                .map(|(doc_id, seq)| (doc_id.to_string(), LocalSeq(seq)))
                .collect()
        } else {
            Vec::new()
        };
        let proof = has_peer.then_some(PeerProof {
            peer: sync_peer.as_str(),
            held_rows: &held_rows,
            held_doc_ids: &rollback.server_held_docs,
            acked_seq_prefixes: &acked_seq_prefixes,
        });
        let (commit, accepted_catalog_pulls) = self
            .storage
            .apply_session_mutations_with_pulls(
                &rollback.deleted,
                &tombstone_remote_deletes,
                &rollback.acked_remote_deletes,
                &updates,
                &update_stamps,
                create_peer.as_deref(),
                proof,
                &pulled,
                now_ms,
            )
            .await?;
        rollback.committed = true;
        if let Some(written_docs) = written_docs {
            // The deleted documents, and the updates that the transaction stored: it skips empty
            // updates and the updates of deleted documents.
            written_docs.extend(rollback.deleted.iter().cloned());
            written_docs.extend(commit.rows.iter().flatten().map(|row| row.doc_id.clone()));
        }
        let session = &mut *rollback.session;
        #[cfg(feature = "cloud-sync")]
        for write in &catalog_writes {
            if accepted_catalog_pulls.contains(&write.doc_id) {
                session.confirm_cold_doc_persisted(write);
            } else if has_peer {
                session.seed_acked_local_delete_tombstones(vec![write.doc_id.clone()]);
            }
        }
        #[cfg(not(feature = "cloud-sync"))]
        let _ = accepted_catalog_pulls;
        if has_peer {
            session.clock_receipts.mark_offered(&session.doc_sync);
        }
        let new_rows = commit
            .rows
            .iter()
            .zip(&rollback.stamped_updates)
            .zip(&update_stamps);
        for ((row, (_, stamp)), sent) in new_rows {
            let push_seq = match stamp.proof {
                RowProof::Remote => None,
                #[cfg(feature = "cloud-sync")]
                RowProof::Pushed(seq) => Some(seq),
                RowProof::Unproven => continue,
            };
            if let Some(row) = row
                && has_peer
            {
                session
                    .clock_receipts
                    .record(row.clone(), push_seq, sent.held_by_peer);
            }
        }
        for (doc_id, pushed) in &commit.pushed_clocks {
            session
                .clock_receipts
                .settle(doc_id, &session.doc_sync, |row| {
                    pushed.is_some_and(|clock| row.timestamp <= clock)
                });
        }
        session.seed_disk_baseline_docs(updates.into_iter().map(|u| u.doc_id));
        let held_behind: Vec<String> = commit
            .behind_doc_ids
            .into_iter()
            .filter(|doc_id| rollback.server_held_docs.contains(doc_id))
            .collect();
        self.check_held_states(session, &sync_peer, held_behind)
            .await?;
        Ok(commit.rows.iter().flatten().count())
    }

    #[cfg(feature = "cloud-sync")]
    async fn commit_cold_catalog_docs(
        &self,
        session: &mut WorkspaceSession,
        now_ms: i64,
        mut written_docs: Option<&mut BTreeSet<String>>,
    ) -> ClientResult<usize> {
        let scope = Self::resolve_session_peer(session, None);
        let mut written = 0;
        for write in session
            .pending_catalog_writes()
            .into_iter()
            .filter(|write| !write.foreground)
        {
            let id = &write.doc_id;
            if session.is_doc_loaded(id) || session.doc_sync.has_pending_push(id) {
                session.abort_cold_doc_persisted(&write, now_ms);
                continue;
            }
            let result = self
                .storage
                .commit_catalog_doc(&scope, id, &write.update_v1, write.timestamp_ms, now_ms)
                .await;
            match result {
                Ok(CatalogDocCommit::Written(_)) => {
                    written += 1;
                    session.confirm_cold_doc_persisted(&write);
                    if let Some(docs) = written_docs.as_mut() {
                        docs.insert(id.clone());
                    }
                }
                Ok(CatalogDocCommit::NeedsReconciliation) => {
                    session.abort_cold_doc_persisted(&write, now_ms);
                    session.seed_unpushed_docs([id.clone()]);
                }
                Ok(CatalogDocCommit::Deleted) => {
                    session.abort_cold_doc_persisted(&write, now_ms);
                    session.seed_acked_local_delete_tombstones(vec![id.clone()]);
                }
                Err(error) => {
                    session.abort_cold_doc_persisted(&write, now_ms);
                    return Err(error.into());
                }
            }
        }
        Ok(written)
    }

    /// Advance `pushed_clock` for documents blocked by another writer via a deferred content check.
    pub(super) async fn check_held_states(
        &self,
        session: &mut WorkspaceSession,
        peer: &str,
        doc_ids: Vec<String>,
    ) -> ClientResult<()> {
        let mut remaining = doc_ids.into_iter();
        while let Some(doc_id) = remaining.next() {
            let Some(state) = session.local_doc_state_v1(&doc_id) else {
                continue;
            };
            let acked_prefix = session
                .doc_sync
                .entry(&doc_id)
                .and_then(|entry| entry.acked_push_seq)
                .map(LocalSeq);
            let outcome = self
                .storage
                .advance_pushed_clock_with_state_and_prefix(peer, &doc_id, &state, acked_prefix)
                .await;
            match outcome {
                Ok(CheckedAdvance::Advanced(clock)) => {
                    session
                        .clock_receipts
                        .settle(&doc_id, &session.doc_sync, |row| row.timestamp <= clock);
                }
                Ok(CheckedAdvance::Unchanged) => {}
                Ok(CheckedAdvance::Busy) => {
                    session.doc_sync.restore_server_held_docs(vec![doc_id]);
                }
                Err(err) => {
                    session.doc_sync.restore_server_held_docs(
                        std::iter::once(doc_id).chain(remaining).collect(),
                    );
                    return Err(err.into());
                }
            }
        }
        Ok(())
    }

    /// Hydrate up to `UNPUSHED_SUBDOC_BATCH` unopened unpushed subdocs while connected.
    #[cfg(feature = "cloud-sync")]
    async fn hydrate_unpushed_subdocs(
        &self,
        session: &mut WorkspaceSession,
        now_ms: i64,
    ) -> ClientResult<()> {
        for doc_id in session.unpushed_subdocs_to_hydrate(UNPUSHED_SUBDOC_BATCH) {
            let Some((mut page, _)) = self.load_doc_page(&doc_id, session.client_id()).await?
            else {
                continue;
            };
            session.replay_unhydrated_deltas_into(&doc_id, &mut page);
            session.register_unopened_unpushed_doc(doc_id.clone(), page);
            session.ensure_loaded_doc_synced(&doc_id, now_ms);
        }
        Ok(())
    }
}

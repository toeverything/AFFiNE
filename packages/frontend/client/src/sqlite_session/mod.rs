//! Native SQLite WAL persistence adapter for [`WorkspaceSession`].
//!
//! Opens `<base_dir>/<spaceId>.db` in place using `affine_store::sqlite::SqliteDocStorage`
//! (5-step frozen `0.27.5` schema, WAL mode, `synchronous = FULL`, `foreign_keys = ON`).

mod blobs;
mod quarantine;

use std::collections::BTreeMap;
use std::path::Path;

#[cfg(feature = "cloud-sync")]
use crate::host::HostBridge;
#[cfg(feature = "cloud-sync")]
use affine_store::PeerSyncEvent;
use affine_store::{
    AccountScope, LocalSeq,
    sqlite::{
        BlobRecord, CheckedAdvance, CommittedRow, PeerProof, PendingBlobUpload, SetBlob,
        SqliteDocStorage, UpdateStamp, millis_to_naive_utc, naive_utc_to_millis,
        resolve_account_scope, resolve_peer_key, resolve_workspace_db_path,
    },
    workspace_db::{
        PendingDocUpdate, USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES, WorkspaceDb,
        WorkspaceDbTableName,
    },
};
use blocksuite_playground_doc::session::PageDocSession;

use crate::{
    ClientError, ClientResult,
    blob_ingest::IngestedBlobRecord,
    host::HostKind,
    session::WorkspaceSession,
    session_ops::{RowProof, RowStamp},
};

/// Most unopened subdocs with unpushed local changes that a session holds in memory at once.
#[cfg(feature = "cloud-sync")]
const UNPUSHED_SUBDOC_BATCH: usize = 16;

/// Native SQLite WAL workspace store bound to a single `<spaceId>.db`.
pub struct SqliteWorkspaceStore {
    space_id: String,
    storage: SqliteDocStorage,
}

impl SqliteWorkspaceStore {
    /// Open or create `<base_dir>/workspaces/<space_type>/<peer>/<space_id>.db` in WAL mode and
    /// apply the 5-step schema migrations.
    pub async fn open(
        base_dir: &Path,
        space_type: &str,
        peer: &str,
        space_id: &str,
    ) -> ClientResult<Self> {
        let db_path = resolve_workspace_db_path(base_dir, space_type, peer, space_id)?;
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ClientError::Store(format!("creating workspace dir: {e}")))?;
        }
        let storage = SqliteDocStorage::new(db_path.to_string_lossy().to_string());
        storage.connect().await?;
        storage.set_space_id(space_id).await?;
        Ok(Self {
            space_id: space_id.to_string(),
            storage,
        })
    }

    /// Open an existing `.db` / `.affine` file in read-only mode without migrations or writeback.
    pub async fn open_existing_file(db_path: &Path) -> ClientResult<Self> {
        let storage = SqliteDocStorage::open_read_only(db_path.to_string_lossy().to_string());
        let space_id = storage.get_space_id().await?.ok_or_else(|| {
            ClientError::Store("workspace SQLite file has no stored space_id".into())
        })?;
        Ok(Self { space_id, storage })
    }

    /// Open a standalone static `.affine` / `.db` backup archive with `immutable(true)` and zero
    /// `-wal` / `-shm` sidecar creation.
    pub async fn open_backup_immutable_file(db_path: &Path) -> ClientResult<Self> {
        let storage =
            SqliteDocStorage::open_backup_immutable(db_path.to_string_lossy().to_string())?;
        let space_id = storage.get_space_id().await?.ok_or_else(|| {
            ClientError::Store("workspace SQLite file has no stored space_id".into())
        })?;
        Ok(Self { space_id, storage })
    }

    /// Open an isolated in-memory SQLite store for deterministic tests.
    pub async fn open_in_memory(space_id: &str) -> ClientResult<Self> {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await?;
        storage.set_space_id(space_id).await?;
        Ok(Self {
            space_id: space_id.to_string(),
            storage,
        })
    }

    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    pub fn storage(&self) -> &SqliteDocStorage {
        &self.storage
    }

    pub(super) fn session_account_scope(session: &WorkspaceSession) -> Option<AccountScope> {
        resolve_account_scope(
            session.auth().server_id(),
            session.auth().base_url(),
            &session.user_id,
        )
    }

    fn resolve_session_peer(session: &WorkspaceSession, explicit_peer: Option<&str>) -> String {
        let scope = Self::session_account_scope(session);
        resolve_peer_key(scope.as_ref(), explicit_peer, session.auth().server_id())
    }

    /// Load or initialize a [`WorkspaceSession`] from persisted root, `db$*`, and `userdata$*`
    /// documents. Subdocs hydrate lazily via [`Self::open_or_hydrate_document`].
    pub async fn load_workspace_session(
        &self,
        user_id: &str,
        client_id: u64,
        host_kind: HostKind,
        server_id: &str,
        base_url: &str,
        now_ms: i64,
    ) -> ClientResult<WorkspaceSession> {
        let account_scope = resolve_account_scope(server_id, base_url, user_id);
        let peer_key = resolve_peer_key(account_scope.as_ref(), None, server_id);
        let root_opt = self.storage.get_doc(&self.space_id).await?;
        let db = if let Some(root_rec) = root_opt {
            let mut loaded_tables: Vec<(WorkspaceDbTableName, Vec<u8>)> = Vec::new();
            for &table in WORKSPACE_DB_TABLE_NAMES {
                if let Some(rec) = self.storage.get_doc(&table.local_doc_id()).await? {
                    loaded_tables.push((table, rec.bin));
                }
            }
            let table_refs: Vec<(WorkspaceDbTableName, &[u8])> = loaded_tables
                .iter()
                .map(|(t, bin)| (*t, bin.as_slice()))
                .collect();
            let mut db = WorkspaceDb::from_root_update_v1(
                &self.space_id,
                user_id,
                client_id,
                &root_rec.bin,
                &table_refs,
            )?;
            for &table in USERDATA_TABLE_NAMES {
                for doc_id in db.userdata_load_ids(table) {
                    if let Some(rec) = self.storage.get_doc(&doc_id).await? {
                        db.load_userdata_table_from(table, &doc_id, &rec.bin)?;
                        break;
                    }
                }
            }
            db
        } else if self.storage.is_read_only() {
            return Err(ClientError::Store(
                "read-only workspace SQLite file has no root document".into(),
            ));
        } else {
            let mut fresh = WorkspaceDb::new(&self.space_id, user_id, client_id);
            fresh.initialize_meta()?;
            let init_updates = fresh.drain_pending_updates();
            if !init_updates.is_empty() {
                let committed = self
                    .storage
                    .push_updates_batch(&init_updates, None, now_ms)
                    .await?;
                if !peer_key.trim().is_empty()
                    && let Some((_, ts)) = committed.iter().find(|(id, _)| id == &self.space_id)
                {
                    self.storage
                        .set_peer_pushed_clock(&peer_key, &self.space_id, *ts)
                        .await?;
                }
            }
            fresh
        };

        let root_is_empty_bootstrap = db
            .root()
            .list_pages()
            .map(|pages| pages.is_empty())
            .unwrap_or(false)
            && db
                .root()
                .subdoc_guids()
                .map(|guids| guids.is_empty())
                .unwrap_or(false);

        let mut session = WorkspaceSession::from_workspace_db(
            db, client_id, host_kind, server_id, base_url, now_ms,
        )?;
        #[cfg(feature = "cloud-sync")]
        {
            session.has_sqlite_backing = !self.storage.is_read_only();
        }
        let all_deleted = self.storage.list_permanently_deleted_doc_ids().await?;
        let deleted_set: std::collections::HashSet<&str> =
            all_deleted.iter().map(String::as_str).collect();
        let disk_docs: Vec<String> = self
            .storage
            .get_doc_clocks(None)
            .await?
            .into_iter()
            .map(|c| c.doc_id)
            .filter(|doc_id| !deleted_set.contains(doc_id.as_str()))
            .collect();
        if !self.storage.is_read_only() {
            if let Some(scope) = &account_scope {
                let watermarks = self.storage.list_contiguous_seq_watermarks(scope).await?;
                for (doc_id, wm) in watermarks {
                    if deleted_set.contains(doc_id.as_str()) {
                        continue;
                    }
                    let highest_seq = wm
                        .pending_commits
                        .keys()
                        .next_back()
                        .copied()
                        .max(wm.contiguous_acked_seq)
                        .unwrap_or(0);
                    if wm.out_of_order_acked_seqs.is_empty() {
                        // Without out-of-order receipts above a gap, pre-restart unacked writes
                        // are reconciled via `seed_unpushed_docs` on the new connection rather
                        // than treated as still in-flight on a closed socket. Keep `acked_seq`
                        // and advance `last_assigned_seq` monotonically past `highest_seq`.
                        session.restore_doc_pushes(&doc_id, wm.contiguous_acked_seq, &[], &[]);
                        if highest_seq > 0 {
                            session.seed_doc_local_seq(&doc_id, highest_seq);
                        }
                    } else {
                        let pending_unacked: Vec<u64> = wm
                            .pending_commits
                            .keys()
                            .copied()
                            .filter(|seq| !wm.out_of_order_acked_seqs.contains(seq))
                            .collect();
                        let out_of_order: Vec<u64> =
                            wm.out_of_order_acked_seqs.iter().copied().collect();
                        session.restore_doc_pushes(
                            &doc_id,
                            wm.contiguous_acked_seq,
                            &pending_unacked,
                            &out_of_order,
                        );
                    }
                    for (seq, slot) in wm.pending_commits {
                        session.clock_receipts.record(
                            CommittedRow {
                                doc_id: doc_id.clone(),
                                prev_clock: slot.prev_clock_ms.map(millis_to_naive_utc),
                                timestamp: millis_to_naive_utc(slot.timestamp_ms),
                            },
                            Some(seq),
                            wm.out_of_order_acked_seqs.contains(&seq),
                        );
                    }
                }
            }
            let pending_remote_deletes =
                self.storage.list_pending_remote_delete_tombstones().await?;
            let unpushed: Vec<(String, i64)> = if peer_key.trim().is_empty() {
                Vec::new()
            } else {
                self.storage.list_unpushed_doc_clocks(&peer_key).await?
            }
            .into_iter()
            .filter(|(doc_id, _)| {
                !deleted_set.contains(doc_id.as_str())
                    && !(root_is_empty_bootstrap && doc_id == &self.space_id)
            })
            .collect();
            session.seed_persisted_delete_tombstones(pending_remote_deletes);
            session.seed_unpushed_docs(unpushed.into_iter().map(|(doc_id, _)| doc_id));
        }
        session.seed_acked_local_delete_tombstones(all_deleted);
        session.seed_disk_baseline_docs(disk_docs);
        Ok(session)
    }

    /// Lazily open `doc_id` from local SQLite WAL, or request remote hydration when connected.
    pub async fn open_or_hydrate_document<'a>(
        &self,
        session: &'a mut WorkspaceSession,
        doc_id: &str,
        now_ms: i64,
    ) -> ClientResult<&'a PageDocSession> {
        #[cfg(not(feature = "cloud-sync"))]
        let _ = now_ms;
        if session.is_permanently_deleted(doc_id) {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        }
        if session.is_doc_loaded(doc_id) {
            #[cfg(feature = "cloud-sync")]
            session.ensure_loaded_doc_synced(doc_id, now_ms);
            return session.open_document(doc_id);
        }
        let from_unopened = session.take_unopened_unpushed_doc(doc_id);
        let was_unopened = from_unopened.is_some();
        let has_pending_deltas = session.has_unhydrated_pending_deltas(doc_id);
        let candidate = match from_unopened {
            Some(page) => Some((page, None)),
            None => match self.load_doc_page(doc_id, session.client_id()).await? {
                Some((page, clock_ms)) => Some((page, Some(clock_ms))),
                None if has_pending_deltas => Some((
                    PageDocSession::new(doc_id, session.client_id())
                        .map_err(|e| ClientError::Store(e.to_string()))?,
                    None,
                )),
                None => None,
            },
        };
        if let Some((mut page, clock_ms)) = candidate {
            #[cfg(not(feature = "cloud-sync"))]
            let _ = clock_ms;
            if has_pending_deltas {
                session.replay_unhydrated_deltas_into(doc_id, &mut page);
            }
            let has_root_baseline = page
                .read_page_snapshot()
                .ok()
                .and_then(|snap| snap.root)
                .is_some();
            if has_root_baseline {
                #[cfg(feature = "cloud-sync")]
                {
                    // Another session can write this document after this session started: push those
                    // rows through reconciliation instead of counting them as already pushed.
                    let peer_key = Self::resolve_session_peer(session, None);
                    if let Some(clock_ms) = clock_ms
                        && !peer_key.trim().is_empty()
                        && !self.storage.is_read_only()
                        && !session.doc_sync().needs_reconcile_push(doc_id)
                        && self
                            .storage
                            .get_peer_pushed_clock(&peer_key, doc_id)
                            .await?
                            .is_none_or(|pushed| naive_utc_to_millis(pushed.timestamp) < clock_ms)
                    {
                        session.seed_unpushed_docs([doc_id.to_string()]);
                    }
                }
                session.register_loaded_doc(doc_id, page);
                #[cfg(feature = "cloud-sync")]
                session.ensure_loaded_doc_synced(doc_id, now_ms);
                return session.open_document(doc_id);
            }
            if was_unopened {
                session.seed_unpushed_subdoc_baseline(doc_id.to_string(), page);
            }
        }
        if self.storage.is_read_only() {
            return Err(ClientError::DocNotFound(doc_id.to_string()));
        }
        #[cfg(feature = "cloud-sync")]
        return session.request_remote_doc_load(doc_id, now_ms);
        #[cfg(not(feature = "cloud-sync"))]
        Err(ClientError::DocNotFound(doc_id.to_string()))
    }

    /// Atomically flush pending CRDT updates, deletions, tombstones, and scoped `pushed_clock`
    /// advances in one `BEGIN IMMEDIATE` SQLite transaction, then hydrate the next batch of
    /// unopened unpushed subdocs when connected. Cancellation-safe via RAII rollback.
    pub async fn flush_session_mutations(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<usize> {
        let written = self.commit_session_mutations(session, peer, now_ms).await?;
        session.release_settled_unopened_docs();
        #[cfg(feature = "cloud-sync")]
        self.hydrate_unpushed_subdocs(session, now_ms).await?;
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
        self.flush_session_mutations(session, None, now_ms).await?;
        session.on_tick(host, ws_url, now_ms)
    }

    pub(crate) async fn commit_session_mutations(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<usize> {
        self.persist_queued_blobs(session, peer).await?;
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
        let commit = self
            .storage
            .apply_session_mutations_atomic(
                &rollback.deleted,
                &tombstone_remote_deletes,
                &rollback.acked_remote_deletes,
                &updates,
                &update_stamps,
                create_peer.as_deref(),
                proof,
                now_ms,
            )
            .await?;
        rollback.committed = true;
        let session = &mut *rollback.session;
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

    /// Advance `pushed_clock` for documents blocked by another writer via a deferred content check.
    async fn check_held_states(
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
            session.seed_unpushed_subdoc_baseline(doc_id.clone(), page);
            session.ensure_loaded_doc_synced(&doc_id, now_ms);
        }
        Ok(())
    }

    /// Persist a batch of pending CRDT updates in one `BEGIN IMMEDIATE` WAL transaction.
    pub async fn persist_pending_updates(
        &self,
        updates: &[PendingDocUpdate],
        peer: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<usize> {
        Ok(self
            .storage
            .push_updates_batch(updates, peer, now_ms)
            .await?
            .len())
    }

    /// Persist a single incremental CRDT update for `doc_id`.
    pub async fn persist_doc_update(
        &self,
        doc_id: &str,
        update_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<()> {
        self.storage.push_update(doc_id, update_v1, now_ms).await?;
        Ok(())
    }

    /// Load a single document's CRDT state into a live [`PageDocSession`].
    pub async fn load_doc_session(
        &self,
        doc_id: &str,
        client_id: u64,
    ) -> ClientResult<Option<PageDocSession>> {
        Ok(self
            .load_doc_page(doc_id, client_id)
            .await?
            .map(|(page, _)| page))
    }

    async fn load_doc_page(
        &self,
        doc_id: &str,
        client_id: u64,
    ) -> ClientResult<Option<(PageDocSession, i64)>> {
        let rec_opt = self.storage.get_doc(doc_id).await?;
        let Some(rec) = rec_opt else {
            return Ok(None);
        };
        let mut page = PageDocSession::new(doc_id, client_id)
            .map_err(|e| ClientError::Store(e.to_string()))?;
        if !rec.bin.is_empty() && rec.bin != [0, 0] {
            page.apply_remote_update_v1(&rec.bin)
                .map_err(|e| ClientError::Store(e.to_string()))?;
            crate::session::rotate_page_client_if_required(&mut page)?;
        }
        Ok(Some((page, naive_utc_to_millis(rec.timestamp))))
    }

    /// Persist an ingested blob and register an un-uploaded `peer_blob_sync` row atomically.
    pub async fn persist_ingested_blob(
        &self,
        peer: &str,
        record: &IngestedBlobRecord,
        bytes: &[u8],
    ) -> ClientResult<()> {
        self.storage
            .set_blob_for_peer(
                peer,
                SetBlob {
                    key: record.key.clone(),
                    data: bytes.to_vec(),
                    mime: record.mime_type.clone(),
                },
            )
            .await?;
        Ok(())
    }

    pub async fn get_blob(&self, key: &str) -> ClientResult<Option<BlobRecord>> {
        Ok(self.storage.get_blob(key).await?)
    }

    pub async fn pending_blob_uploads(&self, peer: &str) -> ClientResult<Vec<PendingBlobUpload>> {
        Ok(self.storage.list_pending_blob_uploads(peer).await?)
    }

    pub async fn mark_blob_uploaded(
        &self,
        peer: &str,
        blob_key: &str,
        uploaded_at_ms: i64,
    ) -> ClientResult<()> {
        self.storage
            .set_blob_uploaded_at(peer, blob_key, Some(millis_to_naive_utc(uploaded_at_ms)))
            .await?;
        Ok(())
    }

    pub async fn checkpoint(&self) -> ClientResult<()> {
        self.storage.checkpoint().await?;
        Ok(())
    }

    pub async fn close(&self) {
        self.storage.close().await;
    }
}

#[cfg(test)]
mod tests {
    #![cfg(feature = "cloud-sync")]

    use affine_store::share_ingest::{
        ShareIngestRequest, SharePayloadKind, ingest_share_item_into_sqlite,
    };

    use super::*;
    use crate::{
        blob_ingest::{PickedMediaInput, prepare_ingested_blob},
        session::{
            MAX_EVICTED_REMOTE_DOCS, MAX_UNVERIFIED_REMOTE_BYTES, MAX_UNVERIFIED_REMOTE_DOCS,
        },
    };

    const SERVER: &str = "affine-cloud";

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "affine-sqlite-session-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    async fn open_session(store: &SqliteWorkspaceStore, client_id: u64) -> WorkspaceSession {
        store
            .load_workspace_session(
                "u-1",
                client_id,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                1_000,
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn favorites_survive_cold_reopen_after_local_or_remote_first_write() {
        use affine_store::workspace_db::{
            FavoriteKind, FavoritePosition, FavoriteRef, UserdataTableName, WorkspaceDbTableName,
        };

        let dir = temp_dir("favorites");
        let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-fav")
            .await
            .unwrap();
        let mut session = open_session(&store, 21).await;
        let folder = FavoriteRef::new(FavoriteKind::Folder, "f-1");
        assert!(session.set_doc_favorite("doc-a", true, 1_100).unwrap());
        assert!(!session.set_doc_favorite("doc-a", true, 1_100).unwrap());
        assert!(
            session
                .place_favorite(
                    &folder,
                    FavoritePosition::After(&FavoriteRef::new(FavoriteKind::Doc, "doc-a")),
                    1_200
                )
                .unwrap()
        );
        assert!(session.is_doc_favorite("doc-a"));
        store
            .flush_session_mutations(&mut session, None, 1_300)
            .await
            .unwrap();
        let own = UserdataTableName::Favorite.local_doc_id("u-1");
        let stored = store.storage().get_doc(&own).await.unwrap().unwrap();
        assert!(
            store
                .storage()
                .get_doc(&WorkspaceDbTableName::DocProperties.local_doc_id())
                .await
                .unwrap()
                .is_none(),
            "favorites write no document property"
        );

        let keys = |session: &WorkspaceSession| -> Vec<String> {
            session
                .favorites()
                .into_iter()
                .map(|f| f.target.key())
                .collect()
        };
        let reopened = open_session(&store, 22).await;
        assert_eq!(keys(&reopened), ["doc:doc-a", "folder:f-1"]);

        // Without a table of its own, the session reads the table of a local workspace.
        let local = UserdataTableName::Favorite.local_doc_id(affine_store::LOCAL_USER_ID);
        store.storage().delete_doc(&own).await.unwrap();
        store
            .storage()
            .push_update(&local, stored.bin, 1_400)
            .await
            .unwrap();
        let mut adopted = open_session(&store, 23).await;
        assert_eq!(keys(&adopted), ["doc:doc-a", "folder:f-1"]);
        assert!(adopted.set_doc_favorite("doc-a", false, 1_500).unwrap());
        assert_eq!(keys(&adopted), ["folder:f-1"]);
        store
            .flush_session_mutations(&mut adopted, None, 1_600)
            .await
            .unwrap();
        store.close().await;

        let cold = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-fav")
            .await
            .unwrap();
        assert!(cold.storage().get_doc(&own).await.unwrap().is_some());
        assert_eq!(keys(&open_session(&cold, 24).await), ["folder:f-1"]);

        cold.storage().delete_doc(&own).await.unwrap();
        let mut adopted = open_session(&cold, 25).await;
        assert_eq!(keys(&adopted), ["doc:doc-a", "folder:f-1"]);
        let mut remote = WorkspaceDb::new("ws-fav", "u-1", 26);
        let remote_tag = FavoriteRef::new(FavoriteKind::Tag, "remote");
        let update = remote
            .place_favorite(&remote_tag, FavoritePosition::First)
            .unwrap()
            .unwrap();
        assert!(
            adopted
                .apply_remote_update_bytes(&own, &update, 1_700)
                .unwrap()
        );
        cold.flush_session_mutations(&mut adopted, None, 1_800)
            .await
            .unwrap();
        cold.close().await;

        let cold = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-fav")
            .await
            .unwrap();
        assert!(cold.storage().get_doc(&own).await.unwrap().is_some());
        assert_eq!(
            keys(&open_session(&cold, 27).await),
            ["doc:doc-a", "tag:remote", "folder:f-1"]
        );
        cold.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn userdata_settings_and_integration_refs_survive_cold_reopen_and_local_migration() {
        use affine_store::workspace_db::{DocIntegrationRefRow, SettingsRow, UserdataTableName};
        use serde_json::json;

        let dir = temp_dir("userdata-tables");
        let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-userdata")
            .await
            .unwrap();
        let mut session = open_session(&store, 31).await;

        let initial_updates = {
            let mut dir_guard = session.directory().lock_directory();
            let db = dir_guard.db_mut();
            db.upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "editor:template-docs".into(),
                    value: json!({"enable": true, "page": "tpl-page-1", "journal": "tpl-j-1"}),
                },
            )
            .unwrap();
            db.upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "workspace:prefs".into(),
                    value: json!({"compact": true}),
                },
            )
            .unwrap();
            db.upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-1".into(),
                    integration_type: "readwise".into(),
                    integration_id: "int-1".into(),
                    ref_meta: json!({"sync": true}),
                },
            )
            .unwrap();
            db.drain_pending_updates()
        };
        session.enqueue_pending_persist_updates(initial_updates);
        store
            .flush_session_mutations(&mut session, None, 1_100)
            .await
            .unwrap();
        store.close().await;

        // Cold reopen must restore both Settings and DocIntegrationRef tables.
        let reopened_store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-userdata")
            .await
            .unwrap();
        let reopened = open_session(&reopened_store, 32).await;
        {
            let dir_guard = reopened.directory().lock_directory();
            let settings = dir_guard
                .db()
                .userdata_table(UserdataTableName::Settings)
                .expect("Settings table must reload from SQLite");
            assert_eq!(
                settings
                    .get_row::<SettingsRow>("editor:template-docs")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"enable": true, "page": "tpl-page-1", "journal": "tpl-j-1"})
            );
            assert_eq!(
                settings
                    .get_row::<SettingsRow>("workspace:prefs")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"compact": true})
            );
            let refs = dir_guard
                .db()
                .userdata_table(UserdataTableName::DocIntegrationRef)
                .expect("DocIntegrationRef table must reload from SQLite");
            assert_eq!(
                refs.get_row::<DocIntegrationRefRow>("ref-1")
                    .unwrap()
                    .unwrap()
                    .integration_id,
                "int-1"
            );
        }

        // Move persisted tables under LOCAL_USER_ID to simulate adopting a 0.27.5 local workspace.
        let own_settings = UserdataTableName::Settings.local_doc_id("u-1");
        let own_refs = UserdataTableName::DocIntegrationRef.local_doc_id("u-1");
        let local_settings = UserdataTableName::Settings.local_doc_id(affine_store::LOCAL_USER_ID);
        let local_refs =
            UserdataTableName::DocIntegrationRef.local_doc_id(affine_store::LOCAL_USER_ID);
        let settings_bin = reopened_store
            .storage()
            .get_doc(&own_settings)
            .await
            .unwrap()
            .unwrap()
            .bin;
        let refs_bin = reopened_store
            .storage()
            .get_doc(&own_refs)
            .await
            .unwrap()
            .unwrap()
            .bin;
        reopened_store
            .storage()
            .delete_doc(&own_settings)
            .await
            .unwrap();
        reopened_store
            .storage()
            .delete_doc(&own_refs)
            .await
            .unwrap();
        reopened_store
            .storage()
            .push_update(&local_settings, settings_bin, 1_200)
            .await
            .unwrap();
        reopened_store
            .storage()
            .push_update(&local_refs, refs_bin, 1_200)
            .await
            .unwrap();

        // Borrow from LOCAL_USER_ID, modify one key per table, flush, and cold reopen.
        let mut adopted = open_session(&reopened_store, 33).await;
        let migration_updates = {
            let mut dir_guard = adopted.directory().lock_directory();
            let db = dir_guard.db_mut();
            assert_eq!(
                db.userdata_table(UserdataTableName::Settings)
                    .unwrap()
                    .get_row::<SettingsRow>("workspace:prefs")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"compact": true})
            );
            db.upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "editor:template-docs".into(),
                    value: json!({"enable": false, "page": "tpl-page-2"}),
                },
            )
            .unwrap();
            db.upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-2".into(),
                    integration_type: "calendar".into(),
                    integration_id: "int-2".into(),
                    ref_meta: json!({"sync": false}),
                },
            )
            .unwrap();
            db.drain_pending_updates()
        };
        adopted.enqueue_pending_persist_updates(migration_updates);
        reopened_store
            .flush_session_mutations(&mut adopted, None, 1_300)
            .await
            .unwrap();
        reopened_store.close().await;

        let cold_store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-userdata")
            .await
            .unwrap();
        assert!(
            cold_store
                .storage()
                .get_doc(&own_settings)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            cold_store
                .storage()
                .get_doc(&own_refs)
                .await
                .unwrap()
                .is_some()
        );
        let cold = open_session(&cold_store, 34).await;
        {
            let dir_guard = cold.directory().lock_directory();
            let settings = dir_guard
                .db()
                .userdata_table(UserdataTableName::Settings)
                .unwrap();
            assert_eq!(
                settings
                    .get_row::<SettingsRow>("editor:template-docs")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"enable": false, "page": "tpl-page-2"})
            );
            assert_eq!(
                settings
                    .get_row::<SettingsRow>("workspace:prefs")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"compact": true}),
                "migrating Settings on first edit must preserve untouched sibling keys"
            );
            let refs = dir_guard
                .db()
                .userdata_table(UserdataTableName::DocIntegrationRef)
                .unwrap();
            let ref_ids: Vec<String> = refs
                .list_rows::<DocIntegrationRefRow>()
                .unwrap()
                .into_iter()
                .map(|r| r.id)
                .collect();
            assert_eq!(ref_ids, ["ref-1", "ref-2"]);
        }

        // Remote update arriving before any local edit after borrowing from LOCAL_USER_ID
        // must also persist a full merged snapshot preserving both borrowed and remote rows.
        cold_store
            .storage()
            .delete_doc(&own_settings)
            .await
            .unwrap();
        cold_store.storage().delete_doc(&own_refs).await.unwrap();
        let mut remote_first = open_session(&cold_store, 35).await;
        let mut remote_db = WorkspaceDb::new("ws-userdata", "u-1", 36);
        let remote_settings_update = remote_db
            .upsert_userdata_row(
                UserdataTableName::Settings,
                &SettingsRow {
                    key: "remote:setting".into(),
                    value: json!({"enabled": true}),
                },
            )
            .unwrap();
        let remote_refs_update = remote_db
            .upsert_userdata_row(
                UserdataTableName::DocIntegrationRef,
                &DocIntegrationRefRow {
                    id: "ref-remote".into(),
                    integration_type: "notion".into(),
                    integration_id: "int-remote".into(),
                    ref_meta: json!({"remote": true}),
                },
            )
            .unwrap();
        assert!(
            remote_first
                .apply_remote_update_bytes(&own_settings, &remote_settings_update, 1_400)
                .unwrap()
        );
        assert!(
            remote_first
                .apply_remote_update_bytes(&own_refs, &remote_refs_update, 1_400)
                .unwrap()
        );
        cold_store
            .flush_session_mutations(&mut remote_first, None, 1_500)
            .await
            .unwrap();
        cold_store.close().await;

        let remote_cold_store =
            SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-userdata")
                .await
                .unwrap();
        assert!(
            remote_cold_store
                .storage()
                .get_doc(&own_settings)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            remote_cold_store
                .storage()
                .get_doc(&own_refs)
                .await
                .unwrap()
                .is_some()
        );
        let remote_cold = open_session(&remote_cold_store, 37).await;
        {
            let dir_guard = remote_cold.directory().lock_directory();
            let settings = dir_guard
                .db()
                .userdata_table(UserdataTableName::Settings)
                .unwrap();
            assert_eq!(
                settings
                    .get_row::<SettingsRow>("editor:template-docs")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"enable": true, "page": "tpl-page-1", "journal": "tpl-j-1"})
            );
            assert_eq!(
                settings
                    .get_row::<SettingsRow>("workspace:prefs")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"compact": true})
            );
            assert_eq!(
                settings
                    .get_row::<SettingsRow>("remote:setting")
                    .unwrap()
                    .unwrap()
                    .value,
                json!({"enabled": true})
            );
            let refs = dir_guard
                .db()
                .userdata_table(UserdataTableName::DocIntegrationRef)
                .unwrap();
            let ref_ids: Vec<String> = refs
                .list_rows::<DocIntegrationRefRow>()
                .unwrap()
                .into_iter()
                .map(|r| r.id)
                .collect();
            assert_eq!(ref_ids, ["ref-1", "ref-remote"]);
        }
        remote_cold_store.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn check_held_states_restores_all_docs_when_the_first_check_fails() {
        let store = SqliteWorkspaceStore::open_in_memory("ws").await.unwrap();
        let mut session = open_session(&store, 11).await;
        for doc_id in ["doc-a", "doc-b", "doc-c"] {
            session.register_loaded_doc(doc_id, PageDocSession::new(doc_id, 11).unwrap());
            session.doc_sync.entry_mut(doc_id).server_has_state = true;
            assert!(session.local_doc_state_v1(doc_id).is_some());
        }
        let doc_ids = session.doc_sync.drain_server_held_docs();
        assert_eq!(doc_ids, ["doc-a", "doc-b", "doc-c"]);

        store.close().await;
        assert!(
            store
                .check_held_states(&mut session, SERVER, doc_ids.clone())
                .await
                .is_err()
        );
        assert_eq!(session.doc_sync.drain_server_held_docs(), doc_ids);
    }

    #[tokio::test]
    async fn persist_ingested_blob_heals_equal_len_corruption_and_tracks_soft_delete_upload_state()
    {
        let store = SqliteWorkspaceStore::open_in_memory("ws-blob-reg")
            .await
            .unwrap();
        let good_bytes = b"correct-blob-payload-bytes".to_vec();
        let input = PickedMediaInput {
            filename: "photo.bin".into(),
            mime_type: "application/octet-stream".into(),
            bytes: good_bytes.clone(),
            dimensions: None,
            caption: String::new(),
        };
        let record = prepare_ingested_blob(&input, 1_000).unwrap();

        // Seed corrupted equal-length bytes under the same key and mark already uploaded.
        store
            .storage()
            .set_blob(SetBlob {
                key: record.key.clone(),
                data: vec![0u8; good_bytes.len()],
                mime: record.mime_type.clone(),
            })
            .await
            .unwrap();
        store
            .mark_blob_uploaded("cloud", &record.key, 1_500)
            .await
            .unwrap();

        // Re-ingesting while active must overwrite the corrupted bytes AND keep uploaded_at.
        store
            .persist_ingested_blob("cloud", &record, &good_bytes)
            .await
            .unwrap();
        assert_eq!(
            store.get_blob(&record.key).await.unwrap().unwrap().data,
            good_bytes
        );
        assert!(
            store
                .pending_blob_uploads("cloud")
                .await
                .unwrap()
                .is_empty(),
            "active re-ingest must preserve uploaded_at receipt"
        );

        // Soft-deleting then re-ingesting must clear uploaded_at so the revived blob uploads again.
        store
            .storage()
            .delete_blob(&record.key, false, 2_000)
            .await
            .unwrap();
        store
            .persist_ingested_blob("cloud", &record, &good_bytes)
            .await
            .unwrap();
        let pending = store.pending_blob_uploads("cloud").await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].key, record.key);
        store.close().await;
    }

    #[tokio::test]
    async fn broadcast_for_doc_of_another_writer_persists_and_unknown_doc_broadcasts_stay_bounded()
    {
        let dir = std::env::temp_dir().join(format!(
            "affine-client-second-writer-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store_a = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-writers")
            .await
            .unwrap();
        let mut session = store_a
            .load_workspace_session(
                "u-1",
                21,
                HostKind::Native,
                "",
                "https://app.affine.pro",
                1_000,
            )
            .await
            .unwrap();

        // A Share Extension commits page `P` to the same SQLite file after the session opened.
        let db_path = resolve_workspace_db_path(&dir, "workspace", "local", "ws-writers").unwrap();
        let share = ShareIngestRequest {
            share_id: "share-p".into(),
            import_attempt_id: "attempt-p".into(),
            doc_id: "P".into(),
            kind: SharePayloadKind::Text,
            title: "Shared".into(),
            text_or_url: "v1".into(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 31,
            now_ms: 2_000,
        };
        ingest_share_item_into_sqlite(&db_path, "ws-writers", &share, &[])
            .await
            .unwrap();

        // Passive broadcasts for documents that SQLite does not have stay bounded, for many small
        // updates (document limit) and for large updates (byte limit).
        for (payload_len, base_ms) in [(16usize, 10_000i64), (20_000, 20_000)] {
            let payload = vec![0xab_u8; payload_len];
            for i in 0..1_000usize {
                let doc_id = format!("unknown-doc-{}", i % 200);
                session
                    .apply_remote_update_bytes(&doc_id, &payload, base_ms + i as i64)
                    .unwrap();
            }
            assert!(
                session.unhydrated_pending_delta_doc_count() <= MAX_UNVERIFIED_REMOTE_DOCS,
                "payload {payload_len}"
            );
            assert!(
                session.unhydrated_pending_delta_bytes() <= MAX_UNVERIFIED_REMOTE_BYTES,
                "payload {payload_len}"
            );
            assert!(session.evicted_remote_doc_count() <= MAX_EVICTED_REMOTE_DOCS);
        }

        // A peer appends `v2` to `P`, and the session gets the broadcast without opening `P`.
        let mut peer = store_a.load_doc_session("P", 41).await.unwrap().unwrap();
        let sv = peer.encode_state_vector_v1().unwrap();
        peer.insert_text("share-attempt-p-page", "prop:title", 0, "v2", 30_000)
            .unwrap();
        let delta = peer.encode_diff_v1(&sv).unwrap();
        session
            .apply_remote_update_bytes("P", &delta, 30_000)
            .unwrap();
        assert!(!session.is_doc_loaded("P"));

        store_a
            .flush_session_mutations(&mut session, None, 31_000)
            .await
            .unwrap();
        assert_eq!(session.unhydrated_pending_delta_doc_count(), 0);
        assert_eq!(session.unhydrated_pending_delta_bytes(), 0);
        assert_eq!(session.evicted_remote_doc_count(), 0);
        for i in 0..200 {
            let doc_id = format!("unknown-doc-{i}");
            assert!(
                store_a
                    .storage()
                    .get_doc_clock(&doc_id)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        store_a.close().await;

        let store_c = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-writers")
            .await
            .unwrap();
        let page = store_c.load_doc_session("P", 51).await.unwrap().unwrap();
        let snapshot = format!("{:?}", page.read_page_snapshot().unwrap());
        assert!(snapshot.contains("v1"), "{snapshot}");
        assert!(snapshot.contains("v2Shared"), "{snapshot}");
        store_c.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod local_tests {
    use super::*;
    use crate::{EditorDocMode, WorkspaceSyncStatus};

    #[tokio::test]
    async fn sqlite_session_persists_and_hydrates_a_local_document() {
        let store = SqliteWorkspaceStore::open_in_memory("local").await.unwrap();
        let mut session = store
            .load_workspace_session("user", 1, HostKind::Native, "", "", 1_000)
            .await
            .unwrap();
        let (doc, updates) = session
            .create_document("Local document", EditorDocMode::Page, None, 1_001)
            .unwrap();
        session.enqueue_pending_persist_updates(updates);
        store
            .flush_session_mutations(&mut session, None, 1_002)
            .await
            .unwrap();

        let mut reopened = store
            .load_workspace_session("user", 2, HostKind::Native, "", "", 1_003)
            .await
            .unwrap();
        assert_eq!(reopened.sync_status(), WorkspaceSyncStatus::Offline);
        assert!(!reopened.is_doc_loaded(doc.id.as_str()));
        store
            .open_or_hydrate_document(&mut reopened, doc.id.as_str(), 1_004)
            .await
            .unwrap();
        assert!(reopened.is_doc_loaded(doc.id.as_str()));
    }
}

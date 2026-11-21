//! Native SQLite WAL persistence adapter for [`WorkspaceSession`].
//!
//! Opens `<base_dir>/<spaceId>.db` in place using `affine_store::sqlite::SqliteDocStorage`
//! (5-step frozen `0.27.5` schema, WAL mode, `synchronous = FULL`, `foreign_keys = ON`).

use std::path::Path;

#[cfg(feature = "cloud-sync")]
use crate::host::HostBridge;
#[cfg(feature = "cloud-sync")]
use affine_store::sync::SpaceSyncEvent;
use affine_store::{
    sqlite::{
        BlobRecord, CheckedAdvance, PeerProof, PendingBlobUpload, SetBlob, SqliteDocStorage,
        UpdateStamp, millis_to_naive_utc, naive_utc_to_millis, resolve_workspace_db_path,
    },
    workspace_db::{
        PendingDocUpdate, UserdataTableName, WORKSPACE_DB_TABLE_NAMES, WorkspaceDb,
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

    /// Open an existing `.db` / `.affine` SQLite workspace file in read-only mode
    /// (`read_only(true)`, `immutable(false)`): zero migrations and zero compaction writeback
    /// while preserving SHM/WAL visibility for concurrent writers.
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

    /// Load or initialize a [`WorkspaceSession`] from the persisted root document, the `db$*`
    /// metadata tables, and the favorite table of the user. Subdocs hydrate lazily on demand via [`Self::open_or_hydrate_document`].
    /// When `server_id` is not empty, the session records the IDs and clocks of the documents
    /// whose local changes are not yet pushed to that server, and loads no subdoc for them:
    /// [`Self::flush_session_mutations`] loads them in small batches once connected.
    pub async fn load_workspace_session(
        &self,
        user_id: &str,
        client_id: u64,
        host_kind: HostKind,
        server_id: &str,
        base_url: &str,
        now_ms: i64,
    ) -> ClientResult<WorkspaceSession> {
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
            let favorite = UserdataTableName::Favorite;
            for doc_id in db.userdata_load_ids(favorite) {
                if let Some(rec) = self.storage.get_doc(&doc_id).await? {
                    db.load_favorite_table(&doc_id, &rec.bin)?;
                    break;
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
                if let Some((_, ts)) = committed.iter().find(|(id, _)| id == &self.space_id) {
                    self.storage
                        .set_peer_pushed_clock(server_id, &self.space_id, *ts)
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
            let pending_remote_deletes =
                self.storage.list_pending_remote_delete_tombstones().await?;
            let unpushed: Vec<(String, i64)> = if server_id.trim().is_empty() {
                Vec::new()
            } else {
                self.storage.list_unpushed_doc_clocks(server_id).await?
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

    /// Lazily open `doc_id` from local SQLite WAL (`updates` + `snapshots`): returns immediately
    /// if already hydrated in `session`, verifies that a complete root page baseline is present,
    /// and registers it in `session`. When connected, initiates a deduplicated incremental or
    /// full `space:load-doc`. Returns [`ClientError::DocNotFound`] if tombstoned, confirmed
    /// absent on the server, or absent in a strictly read-only backup, and
    /// [`ClientError::DocumentLoading`] while waiting for remote hydration.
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
                    let server_id = session.auth().server_id().to_string();
                    if let Some(clock_ms) = clock_ms
                        && !server_id.trim().is_empty()
                        && !self.storage.is_read_only()
                        && !session.doc_sync().needs_reconcile_push(doc_id)
                        && self
                            .storage
                            .get_peer_pushed_clock(&server_id, doc_id)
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

    /// Atomically flush all pending CRDT updates, permanent document deletions, durable
    /// remote-delete tombstones, server-acknowledged tombstone removals, and `pushed_clock`
    /// advances from `session` inside one `BEGIN IMMEDIATE` SQLite transaction.
    /// `pushed_clock` moves along the rows that the server holds (remote content and
    /// acknowledged local pushes) from row metadata alone. When a row of another writer stops
    /// it, a document whose whole in-memory state the server holds gets a content check after
    /// the commit, in a separate deferred transaction.
    ///
    /// Host contract: while the session is connected, or while it has unsettled sync work or
    /// unpushed subdocs, the host must call this method periodically even when no new local edit
    /// waits. Only this call pushes the documents that changed offline and were never opened, and
    /// only this call releases the subdocs that the server acknowledged. A host that flushes only
    /// after local edits leaves those documents unpushed. `on_sync_tick` runs this flush on
    /// each sync timer tick.
    ///
    /// After the commit, unopened subdocs with no change left to push leave memory, and while
    /// the session is connected the flush loads the next batch of unopened subdocs with unpushed
    /// local changes and starts their reconciliation, so the periodic flush of a host drives them
    /// to the server.
    /// Cancellation-safe: if the returned future is dropped before commit or fails, an RAII guard
    /// restores all drained queues in `session` so a subsequent retry commits without loss.
    /// Returns the number of committed update rows.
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

    /// Run one periodic sync tick of a host: flush `session` with
    /// [`Self::flush_session_mutations`], then advance its sync timers and send the frames that
    /// the flush and the timers queued to `host`. Hosts call this on every sync timer tick and
    /// give each returned event to the shell.
    #[cfg(feature = "cloud-sync")]
    pub async fn on_sync_tick(
        &self,
        session: &mut WorkspaceSession,
        host: &mut dyn HostBridge,
        ws_url: &str,
        now_ms: i64,
    ) -> ClientResult<Vec<SpaceSyncEvent>> {
        self.flush_session_mutations(session, None, now_ms).await?;
        session.on_tick(host, ws_url, now_ms)
    }

    pub(crate) async fn commit_session_mutations(
        &self,
        session: &mut WorkspaceSession,
        peer: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<usize> {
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
        let sync_peer = peer
            .map(str::to_string)
            .unwrap_or_else(|| session.auth().server_id().to_string());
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
                UpdateStamp {
                    event_ms: stamp.event_ms,
                    held_by_peer: has_peer
                        && match stamp.proof {
                            RowProof::Remote => true,
                            #[cfg(feature = "cloud-sync")]
                            RowProof::Pushed(seq) => doc_sync.is_push_acked(&entry.0.doc_id, seq),
                            RowProof::Unproven => false,
                        },
                }
            })
            .collect();
        let proof = has_peer.then_some(PeerProof {
            peer: sync_peer.as_str(),
            held_rows: &held_rows,
            held_doc_ids: &rollback.server_held_docs,
        });
        let commit = self
            .storage
            .apply_session_mutations_atomic(
                &rollback.deleted,
                &tombstone_remote_deletes,
                &rollback.acked_remote_deletes,
                &updates,
                &update_stamps,
                peer,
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

    /// Move `pushed_clock` of documents that rows of another writer left behind, by checking
    /// their rows against the in-memory state that the server holds. Runs after the flush
    /// commit, without the write lock. A document whose check meets a concurrent write stays
    /// server-held for the next flush.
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
            let outcome = self
                .storage
                .advance_pushed_clock_with_state(peer, &doc_id, &state)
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

    /// Load the next batch of unopened subdocs whose local changes the server has not
    /// acknowledged, and start their reconciliation. Loads nothing while the session is offline,
    /// and holds at most 16 such subdocs in memory.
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

    /// Atomically persist a batch of pending CRDT updates in one `BEGIN IMMEDIATE` WAL transaction.
    pub async fn persist_pending_updates(
        &self,
        updates: &[PendingDocUpdate],
        peer: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<usize> {
        let committed = self
            .storage
            .push_updates_batch(updates, peer, now_ms)
            .await?;
        Ok(committed.len())
    }

    /// Persist a single incremental CRDT update for `doc_id` into `updates` + `clocks`.
    pub async fn persist_doc_update(
        &self,
        doc_id: &str,
        update_v1: &[u8],
        now_ms: i64,
    ) -> ClientResult<()> {
        self.storage.push_update(doc_id, update_v1, now_ms).await?;
        Ok(())
    }

    /// Load a single document's CRDT state into a live [`PageDocSession`] (using `get_doc_readonly`
    /// without compaction writeback when the store is read-only).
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

    /// Load `doc_id` like [`Self::load_doc_session`], with the `clocks.timestamp` (Unix ms) of
    /// the loaded state.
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

    /// Persist an ingested blob into `blobs` and register an un-uploaded queue row in
    /// `peer_blob_sync` (preserving any existing `uploaded_at` receipt when re-ingesting an
    /// already-active identical content-addressed blob).
    pub async fn persist_ingested_blob(
        &self,
        peer: &str,
        record: &IngestedBlobRecord,
        bytes: &[u8],
    ) -> ClientResult<()> {
        let already_active = self.storage.has_active_blob(&record.key).await?;
        self.storage
            .set_blob(SetBlob {
                key: record.key.clone(),
                data: bytes.to_vec(),
                mime: record.mime_type.clone(),
            })
            .await?;
        let preserve_uploaded = already_active
            && self
                .storage
                .get_blob_uploaded_at(peer, &record.key)
                .await?
                .is_some();
        if !preserve_uploaded {
            self.storage
                .set_blob_uploaded_at(peer, &record.key, None)
                .await?;
        }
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

    use blocksuite_playground_doc::schema::BlockSpec;

    use super::*;
    use crate::{
        blob_ingest::{PickedMediaInput, prepare_ingested_blob},
        host::{MemoryHostBridge, WsHandle},
        session::{
            MAX_EVICTED_REMOTE_DOCS, MAX_UNVERIFIED_REMOTE_BYTES, MAX_UNVERIFIED_REMOTE_DOCS,
        },
    };

    const WS_URL: &str = "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket";
    const SERVER: &str = "affine-cloud";
    const DOC: &str = "page-p";

    fn encode_base64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
            for i in 0..4 {
                out.push(if i <= chunk.len() {
                    TABLE[((n >> (18 - 6 * i)) & 0x3F) as usize] as char
                } else {
                    '='
                });
            }
        }
        out
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "affine-sqlite-session-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn sent_frames(host: &MemoryHostBridge) -> Vec<String> {
        (0..16u64)
            .filter_map(|h| host.ws_sent(WsHandle(h)))
            .flatten()
            .cloned()
            .collect()
    }

    /// Ack ID of the newest frame sent after `from` that contains every needle.
    fn ack_id_after(host: &MemoryHostBridge, from: usize, needles: &[&str]) -> Option<u64> {
        sent_frames(host)[from..].iter().rev().find_map(|f| {
            let digits: String = f
                .strip_prefix("42")?
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            needles
                .iter()
                .all(|n| f.contains(n))
                .then(|| digits.parse().ok())
                .flatten()
        })
    }

    fn reply(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, frame: &str, t: i64) {
        session.on_ws_text(host, WS_URL, frame, t).unwrap();
    }

    fn join(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, id: u64, t: i64) {
        let ok = format!(
            r#"43{id}[{{"data":{{"clientId":"c-1","success":true,"protocolVersion":1}}}}]"#
        );
        reply(session, host, &ok, t);
    }

    fn connect(session: &mut WorkspaceSession, host: &mut MemoryHostBridge, t: i64) {
        let from = sent_frames(host).len();
        session.connect_sync(host, WS_URL, t).unwrap();
        session.on_ws_open(host, WS_URL, t).unwrap();
        let open = r#"0{"sid":"e-1","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;
        reply(session, host, open, t);
        reply(session, host, r#"40{"sid":"s-1"}"#, t);
        let id = ack_id_after(host, from, &["space:join-batch"]).unwrap();
        join(session, host, id, t);
    }

    /// Tick until `event` for `doc_id` goes out, answering a `space:join-batch` for it on the
    /// way, and return the ack ID of the request.
    fn next_request(
        session: &mut WorkspaceSession,
        host: &mut MemoryHostBridge,
        event: &str,
        doc_id: &str,
        t: i64,
    ) -> u64 {
        let from = sent_frames(host).len();
        session.on_tick(host, WS_URL, t).unwrap();
        if let Some(id) = ack_id_after(host, from, &["space:join-batch", doc_id]) {
            join(session, host, id, t);
            session.on_tick(host, WS_URL, t).unwrap();
        }
        ack_id_after(host, from, &[event, doc_id]).unwrap()
    }

    fn loaded(id: u64, missing: &[u8], state: &[u8], timestamp: i64) -> String {
        format!(
            r#"43{id}[{{"data":{{"missing":"{}","state":"{}","timestamp":{timestamp}}}}}]"#,
            encode_base64(missing),
            encode_base64(state)
        )
    }

    fn broadcast(doc_id: &str, update: &[u8], timestamp: i64) -> String {
        format!(
            r#"42["space:broadcast-doc-updates",{{"spaceType":"workspace","spaceId":"ws","docId":"{doc_id}","updates":["{}"],"timestamp":{timestamp},"editor":"peer"}}]"#,
            encode_base64(update)
        )
    }

    async fn pushed_and_doc_clock(store: &SqliteWorkspaceStore, doc_id: &str) -> (i64, i64) {
        let pushed = store
            .storage()
            .get_peer_pushed_clock(SERVER, doc_id)
            .await
            .unwrap()
            .map_or(0, |c| naive_utc_to_millis(c.timestamp));
        let clock = store
            .storage()
            .get_doc_clock(doc_id)
            .await
            .unwrap()
            .unwrap();
        (pushed, naive_utc_to_millis(clock.timestamp))
    }

    /// Write a page baseline of `DOC` that the server already holds.
    async fn seed_pushed_page(store: &SqliteWorkspaceStore) -> PageDocSession {
        let mut page = PageDocSession::new(DOC, 7).unwrap();
        let spec = BlockSpec::Page { title: "P".into() };
        page.add_block("root", spec, None, None, 1).unwrap();
        let ts = store
            .storage()
            .push_update(DOC, page.encode_update_v1().unwrap(), 1_000)
            .await
            .unwrap();
        store
            .storage()
            .set_peer_pushed_clock(SERVER, DOC, ts)
            .await
            .unwrap();
        page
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
        let local = UserdataTableName::Favorite.local_doc_id("__local__");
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

    #[tokio::test]
    async fn evicted_broadcast_for_a_doc_of_another_writer_reloads_it_from_the_server() {
        // (case, caption bytes of the peer edit, broadcasts for other documents after it)
        let cases = [
            ("over-byte-limit", 1_048_600usize, 0usize),
            ("over-doc-limit", 9, MAX_UNVERIFIED_REMOTE_DOCS),
        ];
        for (case, caption_len, other_docs) in cases {
            let dir = temp_dir(case);
            let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws")
                .await
                .unwrap();
            let mut session = open_session(&store, 11).await;
            let mut host = MemoryHostBridge::new(HostKind::Native, "inst");
            connect(&mut session, &mut host, 10);

            // The page is not on the server yet: the first load ends missing.
            assert!(
                store
                    .open_or_hydrate_document(&mut session, DOC, 300)
                    .await
                    .is_err()
            );
            let load = next_request(&mut session, &mut host, "space:load-doc", DOC, 310);
            let not_found = format!(
                r#"43{load}[{{"error":{{"status":404,"code":"DOC_NOT_FOUND","name":"DOC_NOT_FOUND","message":"doc not found"}}}}]"#
            );
            reply(&mut session, &mut host, &not_found, 340);
            assert!(session.is_remote_doc_missing(DOC), "{case}");

            // A Share Extension writes the page into the same SQLite file, and a peer edits it.
            let db = resolve_workspace_db_path(&dir, "workspace", "local", "ws").unwrap();
            let share = ShareIngestRequest {
                share_id: "share-p".into(),
                import_attempt_id: "attempt-p".into(),
                doc_id: DOC.into(),
                kind: SharePayloadKind::Text,
                title: "Shared".into(),
                text_or_url: "baseline".into(),
                secondary_text: String::new(),
                tag_ids: Vec::new(),
                collection_id: None,
                attachments: Vec::new(),
                client_id: 22,
                now_ms: 1_000,
            };
            ingest_share_item_into_sqlite(&db, "ws", &share, &[])
                .await
                .unwrap();
            let mut peer = store.load_doc_session(DOC, 33).await.unwrap().unwrap();
            let root_id = peer.read_page_snapshot().unwrap().root.unwrap().id;
            let caption = "p".repeat(caption_len);
            let delta = peer
                .set_block_caption(&root_id, &caption, 1_002)
                .unwrap()
                .unwrap()
                .update;
            reply(
                &mut session,
                &mut host,
                &broadcast(DOC, &delta, 1_004),
                1_004,
            );
            for i in 0..other_docs {
                let frame = broadcast(&format!("other-{i}"), &delta, 1_005);
                reply(&mut session, &mut host, &frame, 1_005);
            }
            assert_eq!(session.evicted_remote_doc_count(), 1, "{case}");
            assert!(session.unhydrated_pending_delta_doc_count() <= MAX_UNVERIFIED_REMOTE_DOCS);
            assert!(session.unhydrated_pending_delta_bytes() <= MAX_UNVERIFIED_REMOTE_BYTES);

            // The flush finds the page in SQLite, and the session loads it from the server.
            store
                .flush_session_mutations(&mut session, None, 1_100)
                .await
                .unwrap();
            assert_eq!(session.evicted_remote_doc_count(), 0, "{case}");
            let reload = next_request(&mut session, &mut host, "space:load-doc", DOC, 1_200);
            let server_state = peer.encode_update_v1().unwrap();
            let server_sv = peer.encode_state_vector_v1().unwrap();
            let frame = loaded(reload, &server_state, &server_sv, 1_300);
            reply(&mut session, &mut host, &frame, 1_300);
            store
                .flush_session_mutations(&mut session, None, 1_400)
                .await
                .unwrap();

            let page = store.load_doc_session(DOC, 55).await.unwrap().unwrap();
            let root = page.read_page_snapshot().unwrap().root.unwrap();
            let read = root.props.get("prop:caption").and_then(|v| v.as_str());
            assert_eq!(read, Some(caption.as_str()), "{case}");
            for i in 0..other_docs {
                let doc_id = format!("other-{i}");
                assert!(
                    store
                        .storage()
                        .get_doc_clock(&doc_id)
                        .await
                        .unwrap()
                        .is_none()
                );
            }
            store.close().await;
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn remote_update_on_a_pushed_unopened_doc_moves_pushed_clock_without_a_load() {
        let dir = temp_dir("pushed-unopened");
        let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws")
            .await
            .unwrap();
        let mut peer = seed_pushed_page(&store).await;
        let mut session = open_session(&store, 11).await;
        assert!(!session.has_pending_push(DOC));
        let mut host = MemoryHostBridge::new(HostKind::Native, "inst");
        connect(&mut session, &mut host, 10);

        let delta = peer
            .set_block_caption("root", "remote", 2_000)
            .unwrap()
            .unwrap()
            .update;
        reply(
            &mut session,
            &mut host,
            &broadcast(DOC, &delta, 2_000),
            2_000,
        );
        assert!(!session.is_doc_loaded(DOC));
        store
            .flush_session_mutations(&mut session, None, 2_100)
            .await
            .unwrap();
        let (pushed, clock) = pushed_and_doc_clock(&store, DOC).await;
        assert_eq!(pushed, clock);

        // A cold start has nothing to load or push for the page.
        let mut restarted = open_session(&store, 12).await;
        assert!(!restarted.has_pending_push(DOC));
        connect(&mut restarted, &mut host, 3_000);
        store
            .flush_session_mutations(&mut restarted, None, 3_100)
            .await
            .unwrap();
        assert_eq!(restarted.unopened_loaded_doc_count(), 0);
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn acked_local_rows_move_pushed_clock_until_a_row_of_another_writer() {
        let dir = temp_dir("acked-local");
        let store = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws")
            .await
            .unwrap();
        let mut editor = seed_pushed_page(&store).await;
        let mut other = store.load_doc_session(DOC, 99).await.unwrap().unwrap();
        let mut session = open_session(&store, 11).await;
        let mut host = MemoryHostBridge::new(HostKind::Native, "inst");
        connect(&mut session, &mut host, 10);
        assert!(
            store
                .open_or_hydrate_document(&mut session, DOC, 100)
                .await
                .is_ok()
        );
        let load = next_request(&mut session, &mut host, "space:load-doc", DOC, 110);
        let sv = editor.encode_state_vector_v1().unwrap();
        reply(
            &mut session,
            &mut host,
            &loaded(load, &[0, 0], &sv, 120),
            120,
        );

        // Each local edit is pushed, flushed, and acknowledged. The ack can come before or after
        // the flush that writes its row.
        let mut acked_row_clock = 0;
        for (i, ack_before_flush) in [(0i64, false), (1, true)] {
            let t = 1_000 + i * 1_000;
            let edit = editor.set_block_caption("root", &format!("v{i}"), t as u64);
            let update = edit.unwrap().unwrap().update;
            assert!(session.merge_local_doc_update(DOC, &update, t).unwrap());
            let push = next_request(&mut session, &mut host, "space:push-doc-update", DOC, t);
            let ack = format!(r#"43{push}[{{"data":{{"accepted":true,"timestamp":{t}}}}}]"#);
            if ack_before_flush {
                reply(&mut session, &mut host, &ack, t + 10);
            }
            store
                .flush_session_mutations(&mut session, None, t + 20)
                .await
                .unwrap();
            if !ack_before_flush {
                reply(&mut session, &mut host, &ack, t + 30);
                store
                    .flush_session_mutations(&mut session, None, t + 40)
                    .await
                    .unwrap();
            }
            let (pushed, clock) = pushed_and_doc_clock(&store, DOC).await;
            assert_eq!(pushed, clock, "edit {i}");
            acked_row_clock = clock;
        }

        // Another writer adds a row, then a local edit lands after it. The server holds the
        // whole in-memory state, but the content check finds the other row outside it.
        let foreign = other
            .set_block_caption("root", "other", 5_000)
            .unwrap()
            .unwrap()
            .update;
        store
            .storage()
            .push_update(DOC, &foreign, 5_000)
            .await
            .unwrap();
        let update = editor
            .set_block_caption("root", "v2", 6_000)
            .unwrap()
            .unwrap()
            .update;
        assert!(session.merge_local_doc_update(DOC, &update, 6_000).unwrap());
        let push = next_request(&mut session, &mut host, "space:push-doc-update", DOC, 6_000);
        let ack = format!(r#"43{push}[{{"data":{{"accepted":true,"timestamp":6000}}}}]"#);
        reply(&mut session, &mut host, &ack, 6_010);
        store
            .flush_session_mutations(&mut session, None, 6_020)
            .await
            .unwrap();
        let (pushed, clock) = pushed_and_doc_clock(&store, DOC).await;
        assert_eq!(pushed, acked_row_clock);
        assert!(pushed < clock);

        // Once the server sends the other row back, the in-memory state holds every row.
        reply(
            &mut session,
            &mut host,
            &broadcast(DOC, &foreign, 7_000),
            7_000,
        );
        store
            .flush_session_mutations(&mut session, None, 7_100)
            .await
            .unwrap();
        let (pushed, clock) = pushed_and_doc_clock(&store, DOC).await;
        assert_eq!(pushed, clock);
        store.close().await;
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

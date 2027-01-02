use chrono::NaiveDateTime;
use std::collections::HashMap;

use sqlx::{QueryBuilder, Row, Sqlite};
use y_octo::{
    diff_update_v1, encode_state_vector_from_update_v1, merge_updates_v1, validate_update_v1,
};

use super::{
    DocClock, DocDiff, DocRecord, DocUpdate, SqliteDocStorage, decode_sqlite_timestamp,
    delete_updates_matching_timestamps, live_read::is_tombstoned_on_tx, millis_to_naive_utc,
    next_monotonic_clock, pushed_clock::CommittedRow,
};
use crate::error::{StoreError, StoreResult};

pub(super) fn is_empty_update(bin: &[u8]) -> bool {
    bin.is_empty() || bin == [0, 0]
}

/// Merge a slice of encoded v1 CRDT updates into a single v1 update.
pub fn merge_updates(updates: &[&[u8]]) -> StoreResult<Vec<u8>> {
    let non_empty: Vec<&[u8]> = updates
        .iter()
        .copied()
        .filter(|u| !is_empty_update(u))
        .collect();
    match non_empty.as_slice() {
        [] => Ok(vec![0, 0]),
        [single] => {
            validate_update_v1(single).map_err(|err| StoreError::InvalidBinary(err.to_string()))?;
            Ok((*single).to_vec())
        }
        many => merge_updates_v1(many.iter().copied())
            .and_then(|merged| merged.encode_v1())
            .map_err(|err| StoreError::InvalidBinary(err.to_string())),
    }
}

/// Merge `snapshot` and then `updates`. The time is the latest time of the merged parts.
pub(super) fn merge_record(
    snapshot: Option<&DocRecord>,
    updates: &[DocUpdate],
) -> StoreResult<(Vec<u8>, NaiveDateTime)> {
    let latest = updates.iter().map(|u| u.timestamp).max();
    let timestamp = latest.max(snapshot.map(|r| r.timestamp));
    let parts = snapshot.map(|r| r.bin.as_slice());
    let parts: Vec<&[u8]> = parts
        .into_iter()
        .chain(updates.iter().map(|u| u.bin.as_slice()))
        .collect();
    Ok((
        merge_updates(&parts)?,
        timestamp.ok_or(StoreError::ConcurrentModification)?,
    ))
}

fn row_to_doc_record(row: &sqlx::sqlite::SqliteRow) -> StoreResult<DocRecord> {
    Ok(DocRecord {
        doc_id: row.try_get("doc_id")?,
        bin: row.try_get("bin")?,
        timestamp: decode_sqlite_timestamp(row, "timestamp")?,
    })
}

fn sorted_updates(rows: &[sqlx::sqlite::SqliteRow]) -> StoreResult<(Vec<DocUpdate>, Vec<i64>)> {
    let mut keyed: Vec<(DocUpdate, i64)> = rows
        .iter()
        .map(|row| Ok((row_to_doc_update(row)?, row.try_get(0)?)))
        .collect::<StoreResult<_>>()?;
    keyed.sort_by_key(|(u, rowid)| (u.timestamp, *rowid));
    Ok(keyed.into_iter().unzip())
}

fn row_to_doc_update(row: &sqlx::sqlite::SqliteRow) -> StoreResult<DocUpdate> {
    Ok(DocUpdate {
        doc_id: row.try_get("doc_id")?,
        timestamp: decode_sqlite_timestamp(row, "timestamp")?,
        bin: row.try_get("bin")?,
    })
}

/// Append ` IN (...)` with one bound value for each of `ids`.
fn push_in(mut qb: QueryBuilder<Sqlite>, ids: &[&str]) -> QueryBuilder<Sqlite> {
    qb.push(" IN (");
    let mut list = qb.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    qb.push(")");
    qb
}

pub(super) const PENDING_REMOTE_DELETE_PEER: &str = "__pending_remote_delete__";
pub(super) const LOCAL_DELETED_DOC_PEER: &str = "__deleted_doc__";

impl SqliteDocStorage {
    /// Read the workspace `space_id` from `meta` without mutating the database.
    pub async fn get_space_id(&self) -> StoreResult<Option<String>> {
        let existing = sqlx::query("SELECT space_id FROM meta LIMIT 1;")
            .fetch_optional(&self.pool)
            .await?;
        match existing {
            Some(row) => Ok(Some(row.try_get("space_id")?)),
            None => Ok(None),
        }
    }

    /// Set or rename the workspace `space_id` in `meta`, migrating root doc rows if renamed.
    pub async fn set_space_id(&self, space_id: &str) -> StoreResult<()> {
        let existing = sqlx::query("SELECT space_id FROM meta LIMIT 1;")
            .fetch_optional(&self.pool)
            .await?;

        match existing {
            Some(row) => {
                let current_id: String = row.try_get("space_id")?;
                if current_id != space_id {
                    let mut tx = self.pool.begin().await?;
                    sqlx::query("UPDATE meta SET space_id = $1;")
                        .bind(space_id)
                        .execute(&mut *tx)
                        .await?;
                    for sql in [
                        "UPDATE updates SET doc_id = $1 WHERE doc_id = $2;",
                        "UPDATE snapshots SET doc_id = $1 WHERE doc_id = $2;",
                        "UPDATE clocks SET doc_id = $1 WHERE doc_id = $2;",
                        "UPDATE indexer_sync SET doc_id = $1 WHERE doc_id = $2;",
                        "UPDATE peer_clocks SET doc_id = $1 WHERE doc_id = $2;",
                    ] {
                        sqlx::query(sql)
                            .bind(space_id)
                            .bind(&current_id)
                            .execute(&mut *tx)
                            .await?;
                    }
                    tx.commit().await?;
                }
            }
            None => {
                sqlx::query("INSERT INTO meta (space_id) VALUES ($1);")
                    .bind(space_id)
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    /// Push a document update using an explicit deterministic timestamp in milliseconds.
    pub async fn push_update<U: AsRef<[u8]>>(
        &self,
        doc_id: &str,
        update: U,
        now_ms: i64,
    ) -> StoreResult<NaiveDateTime> {
        self.push_update_with_peer(doc_id, update, None, now_ms)
            .await
    }

    /// Push a document update, optionally marking `pending_create` for `create_for_peer`.
    ///
    /// Preserves single-row empty-update (`[0, 0]`) registration in `updates`/`clocks`/`peer_clocks`.
    pub async fn push_update_with_peer<U: AsRef<[u8]>>(
        &self,
        doc_id: &str,
        update: U,
        create_for_peer: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<NaiveDateTime> {
        let committed = self
            .push_updates_in_immediate_tx(&[(doc_id, update.as_ref())], create_for_peer, now_ms)
            .await?;
        Ok(committed
            .into_iter()
            .next()
            .map(|(_, ts)| ts)
            .unwrap_or_else(|| millis_to_naive_utc(now_ms)))
    }

    /// Atomically persist a batch of [`crate::workspace_db::PendingDocUpdate`] entries inside a
    /// single `BEGIN IMMEDIATE` SQLite transaction.
    ///
    /// Guarantees multi-document logical mutations (such as root `meta.pages` + `db$docProperties`
    /// during Edgeless document creation) commit all-or-nothing on disk without WAL read-to-write
    /// snapshot upgrade failures (`SQLITE_BUSY_SNAPSHOT`). Pass `create_for_peer = None` when
    /// persisting root/`db$` metadata updates for an already-created workspace; `Some(peer)` marks
    /// every document in `updates` with `pending_create = TRUE` for `peer`.
    pub async fn push_updates_batch(
        &self,
        updates: &[crate::workspace_db::PendingDocUpdate],
        create_for_peer: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<Vec<(String, NaiveDateTime)>> {
        let non_empty: Vec<(&str, &[u8])> = updates
            .iter()
            .filter(|u| !is_empty_update(&u.update))
            .map(|u| (u.doc_id.as_str(), u.update.as_slice()))
            .collect();
        if non_empty.is_empty() {
            return Ok(Vec::new());
        }
        self.push_updates_in_immediate_tx(&non_empty, create_for_peer, now_ms)
            .await
    }

    /// Atomically delete `deleted_doc_ids` and persist `updates` inside a single
    /// `BEGIN IMMEDIATE` SQLite transaction so permanent document deletions and root directory
    /// updates commit all-or-nothing on disk.
    pub async fn apply_updates_and_deletes_atomic(
        &self,
        deleted_doc_ids: &[String],
        updates: &[crate::workspace_db::PendingDocUpdate],
        create_for_peer: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<usize> {
        self.apply_session_mutations_atomic(
            deleted_doc_ids,
            &[],
            &[],
            updates,
            &[],
            create_for_peer,
            None,
            now_ms,
        )
        .await
        .map(|commit| commit.committed_row_count())
    }

    /// List durable remote-delete tombstones persisted in `peer_clocks` that have not yet been
    /// acknowledged by the remote server.
    ///
    /// On strictly read-only connections (`open_read_only` / `open_backup_immutable`) opened
    /// against pre-migration-5 `.affine` backups that predate `peer_clocks.lifecycle`, returns
    /// `Ok(Vec::new())` while propagating genuine SQLite I/O or corruption errors.
    pub async fn list_pending_remote_delete_tombstones(&self) -> StoreResult<Vec<String>> {
        if self.read_only {
            let has_lifecycle_col: i64 = sqlx::query(
                "SELECT COUNT(*) FROM pragma_table_info('peer_clocks') WHERE name = 'lifecycle'",
            )
            .fetch_one(&self.pool)
            .await?
            .try_get(0)?;
            if has_lifecycle_col == 0 {
                return Ok(Vec::new());
            }
        }
        let rows = sqlx::query(
            "SELECT doc_id FROM peer_clocks WHERE peer = $1 AND lifecycle = 'deleted' ORDER BY doc_id ASC",
        )
        .bind(PENDING_REMOTE_DELETE_PEER)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(|r| Ok(r.try_get("doc_id")?)).collect()
    }

    /// List all permanently deleted document IDs persisted in `peer_clocks`, covering both
    /// unacknowledged remote deletes and server-acknowledged local tombstones across schema v2..=v5.
    pub async fn list_permanently_deleted_doc_ids(&self) -> StoreResult<Vec<String>> {
        let rows = sqlx::query(
            "SELECT DISTINCT doc_id FROM peer_clocks WHERE peer IN ($1, $2) ORDER BY doc_id ASC",
        )
        .bind(PENDING_REMOTE_DELETE_PEER)
        .bind(LOCAL_DELETED_DOC_PEER)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(|r| Ok(r.try_get("doc_id")?)).collect()
    }

    async fn push_updates_in_immediate_tx(
        &self,
        items: &[(&str, &[u8])],
        create_for_peer: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<Vec<(String, NaiveDateTime)>> {
        let stamped: Vec<(&str, &[u8], i64)> = items
            .iter()
            .map(|&(doc_id, update)| (doc_id, update, now_ms))
            .collect();
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let committed = Self::apply_updates_on_tx(&mut tx, &stamped, create_for_peer).await?;
        tx.commit().await?;
        Ok(committed
            .into_iter()
            .flatten()
            .map(|row| (row.doc_id, row.timestamp))
            .collect())
    }

    /// Write each `(doc_id, update, event_ms)` item as an update row. SQLite is the only clock
    /// writer: a row takes `event_ms` or 1 ms after the document clock, whichever is later.
    /// Returns the slot of each item, or `None` for an item of a deleted document. A batch uses
    /// statements of at most 900 bound values. One document or one row uses static statements.
    pub(super) async fn apply_updates_on_tx(
        tx: &mut sqlx::Transaction<'_, Sqlite>,
        items: &[(&str, &[u8], i64)],
        create_for_peer: Option<&str>,
    ) -> StoreResult<Vec<Option<CommittedRow>>> {
        // `None` is a deleted document. `Some(clock)` is a live document and its clock.
        let mut states: HashMap<&str, Option<Option<NaiveDateTime>>> = HashMap::new();
        let mut doc_ids = Vec::new();
        for &(doc_id, ..) in items {
            if states.insert(doc_id, Some(None)).is_none() {
                doc_ids.push(doc_id);
            }
        }
        if let [doc_id] = doc_ids[..] {
            if is_tombstoned_on_tx(tx, doc_id).await? {
                states.insert(doc_id, None);
            } else if let Some(row) = sqlx::query("SELECT timestamp FROM clocks WHERE doc_id = $1")
                .bind(doc_id)
                .fetch_optional(&mut **tx)
                .await?
            {
                states.insert(doc_id, Some(Some(decode_sqlite_timestamp(&row, 0)?)));
            }
        }
        for chunk in doc_ids.chunks(450).filter(|_| doc_ids.len() > 1) {
            let mut qb = QueryBuilder::new("SELECT doc_id FROM peer_clocks WHERE peer IN (");
            qb.push_bind(PENDING_REMOTE_DELETE_PEER).push(", ");
            qb.push_bind(LOCAL_DELETED_DOC_PEER).push(") AND doc_id");
            for row in push_in(qb, chunk).build().fetch_all(&mut **tx).await? {
                if let Some(state) = states.get_mut(row.try_get::<&str, _>(0)?) {
                    *state = None;
                }
            }
            let qb = QueryBuilder::new("SELECT doc_id, timestamp FROM clocks WHERE doc_id");
            for row in push_in(qb, chunk).build().fetch_all(&mut **tx).await? {
                if let Some(Some(clock)) = states.get_mut(row.try_get::<&str, _>(0)?) {
                    *clock = Some(decode_sqlite_timestamp(&row, 1)?);
                }
            }
        }

        let mut rows = Vec::with_capacity(items.len());
        let mut committed = Vec::with_capacity(items.len());
        for &(doc_id, update, item_ms) in items {
            let Some(Some(clock)) = states.get_mut(doc_id) else {
                committed.push(None);
                continue;
            };
            let (prev_clock, base_ts) = (*clock, millis_to_naive_utc(item_ms));
            let timestamp = next_monotonic_clock(prev_clock, base_ts)?;
            *clock = Some(timestamp);
            rows.push((doc_id, update, timestamp));
            committed.push(Some(CommittedRow {
                doc_id: doc_id.to_string(),
                prev_clock,
                timestamp,
            }));
        }

        if let [(doc_id, update, timestamp)] = rows[..] {
            sqlx::query("INSERT INTO updates (doc_id, data, created_at) VALUES ($1, $2, $3)")
                .bind(doc_id)
                .bind(update)
                .bind(timestamp)
                .execute(&mut **tx)
                .await?;
            sqlx::query(
                "INSERT INTO clocks (doc_id, timestamp) VALUES ($1, $2) \
                 ON CONFLICT(doc_id) DO UPDATE SET timestamp = excluded.timestamp;",
            )
            .bind(doc_id)
            .bind(timestamp)
            .execute(&mut **tx)
            .await?;
            if let Some(peer) = create_for_peer {
                sqlx::query(
                    "INSERT INTO peer_clocks (peer, doc_id, pending_create) VALUES ($1, $2, TRUE) \
                     ON CONFLICT(peer, doc_id) DO UPDATE SET pending_create = TRUE",
                )
                .bind(peer)
                .bind(doc_id)
                .execute(&mut **tx)
                .await?;
            }
        } else if !rows.is_empty() {
            for chunk in rows.chunks(300) {
                let mut qb = QueryBuilder::new("INSERT INTO updates (doc_id, data, created_at) ");
                qb.push_values(chunk, |mut row, &(doc_id, update, timestamp)| {
                    row.push_bind(doc_id).push_bind(update).push_bind(timestamp);
                });
                qb.build().execute(&mut **tx).await?;
            }
            let clocks: Vec<(&str, NaiveDateTime)> = doc_ids
                .iter()
                .filter_map(|&id| Some((id, (*states.get(id)?)??)))
                .collect();
            for chunk in clocks.chunks(450) {
                let mut qb = QueryBuilder::new("INSERT INTO clocks (doc_id, timestamp) ");
                qb.push_values(chunk, |mut row, &(doc_id, timestamp)| {
                    row.push_bind(doc_id).push_bind(timestamp);
                });
                qb.push(" ON CONFLICT(doc_id) DO UPDATE SET timestamp = excluded.timestamp");
                qb.build().execute(&mut **tx).await?;
                let Some(peer) = create_for_peer else {
                    continue;
                };
                let mut qb =
                    QueryBuilder::new("INSERT INTO peer_clocks (peer, doc_id, pending_create) ");
                qb.push_values(chunk, |mut row, &(doc_id, _)| {
                    row.push_bind(peer).push_bind(doc_id).push("TRUE");
                });
                qb.push(" ON CONFLICT(peer, doc_id) DO UPDATE SET pending_create = TRUE");
                qb.build().execute(&mut **tx).await?;
            }
        }
        // Run after the `pending_create` upserts: the root document can be in the same batch.
        if let Some(peer) = create_for_peer.filter(|_| !rows.is_empty()) {
            sqlx::query(
                "INSERT INTO peer_clocks (peer, doc_id, cache_token) \
                 SELECT $1, space_id, $2 FROM meta WHERE TRUE \
                 ON CONFLICT(peer, doc_id) DO UPDATE \
                 SET cache_token = peer_clocks.cache_token + excluded.cache_token",
            )
            .bind(peer)
            .bind(i64::try_from(rows.len()).unwrap_or(i64::MAX))
            .execute(&mut **tx)
            .await?;
        }
        Ok(committed)
    }

    pub(super) async fn delete_doc_on_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        doc_id: &str,
    ) -> StoreResult<()> {
        for sql in [
            "DELETE FROM updates WHERE doc_id = ?;",
            "DELETE FROM snapshots WHERE doc_id = ?;",
            "DELETE FROM clocks WHERE doc_id = ?;",
            "DELETE FROM indexer_sync WHERE doc_id = ?;",
        ] {
            sqlx::query(sql).bind(doc_id).execute(&mut **tx).await?;
        }
        sqlx::query(
            "INSERT INTO peer_clocks (peer, doc_id, cache_token) \
             SELECT peer, meta.space_id, 1 FROM peer_clocks CROSS JOIN meta \
             WHERE doc_id = $1 AND pending_create = TRUE \
             ON CONFLICT(peer, doc_id) DO UPDATE SET cache_token = cache_token + 1",
        )
        .bind(doc_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE peer_clocks SET pending_create = FALSE \
             WHERE doc_id = $1 AND pending_create = TRUE",
        )
        .bind(doc_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "DELETE FROM peer_clocks WHERE doc_id = $1 AND inventory_kind = 'receipt_watermark'",
        )
        .bind(doc_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Read the stored snapshot row for `doc_id` without compacting pending updates.
    pub async fn get_doc_snapshot(&self, doc_id: &str) -> StoreResult<Option<DocRecord>> {
        let row = sqlx::query(
            "SELECT doc_id, data AS bin, updated_at AS timestamp FROM snapshots WHERE doc_id = ?",
        )
        .bind(doc_id)
        .fetch_optional(&self.pool)
        .await?;

        row.as_ref().map(row_to_doc_record).transpose()
    }

    async fn read_snapshot_and_updates(
        &self,
        doc_id: &str,
    ) -> StoreResult<(Option<DocRecord>, Vec<DocUpdate>, Vec<i64>)> {
        let mut read_tx = self.pool.begin().await?;
        let parts = Self::read_doc_parts_on_tx(&mut read_tx, doc_id).await?;
        read_tx.commit().await?;
        Ok(parts)
    }

    pub(super) async fn read_doc_parts_on_tx(
        read_tx: &mut sqlx::Transaction<'_, Sqlite>,
        doc_id: &str,
    ) -> StoreResult<(Option<DocRecord>, Vec<DocUpdate>, Vec<i64>)> {
        let snapshot_row = sqlx::query(
            "SELECT doc_id, data AS bin, updated_at AS timestamp FROM snapshots WHERE doc_id = ?",
        )
        .bind(doc_id)
        .fetch_optional(&mut **read_tx)
        .await?;
        let snapshot = snapshot_row.as_ref().map(row_to_doc_record).transpose()?;
        let update_rows = sqlx::query(
            "SELECT rowid, doc_id, created_at AS timestamp, data AS bin \
             FROM updates WHERE doc_id = ?",
        )
        .bind(doc_id)
        .fetch_all(&mut **read_tx)
        .await?;
        let (updates, rowids) = sorted_updates(&update_rows)?;
        Ok((snapshot, updates, rowids))
    }

    /// Read and merge `snapshots` + `updates` for `doc_id` in memory without writing back.
    ///
    /// Safe on strictly read-only SQLite connections even when uncompacted `updates` rows exist.
    pub async fn get_doc_readonly(&self, doc_id: &str) -> StoreResult<Option<DocRecord>> {
        let (snapshot, updates, _) = self.read_snapshot_and_updates(doc_id).await?;
        Self::merged_record(doc_id, snapshot, updates)
    }

    pub(super) fn merged_record(
        doc_id: &str,
        snapshot: Option<DocRecord>,
        updates: Vec<DocUpdate>,
    ) -> StoreResult<Option<DocRecord>> {
        if updates.is_empty() {
            return Ok(snapshot);
        }
        let (bin, timestamp) = merge_record(snapshot.as_ref(), &updates)?;
        Ok(Some(DocRecord {
            doc_id: doc_id.to_string(),
            bin,
            timestamp,
        }))
    }

    /// Read and atomically compact `snapshots` + `updates` for `doc_id`.
    ///
    /// When opened via [`SqliteDocStorage::open_read_only`], delegates to [`Self::get_doc_readonly`]
    /// so no compaction writeback is ever attempted.
    pub async fn get_doc(&self, doc_id: &str) -> StoreResult<Option<DocRecord>> {
        if self.read_only {
            return self.get_doc_readonly(doc_id).await;
        }
        for _ in 0..8 {
            let (snapshot, updates, rowids) = self.read_snapshot_and_updates(doc_id).await?;
            if updates.is_empty() {
                return Ok(snapshot);
            }
            let (bin, timestamp) = merge_record(snapshot.as_ref(), &updates)?;
            let record = DocRecord {
                doc_id: doc_id.to_string(),
                bin,
                timestamp,
            };
            if self
                .install_compaction(snapshot.as_ref(), &updates, &rowids, &record)
                .await?
            {
                return Ok(Some(record));
            }
        }
        Err(StoreError::ConcurrentModification)
    }

    /// Replace `previous` with `record` and delete the merged `updates` rows in one transaction.
    /// Returns `false` and writes nothing when a writer changed the snapshot or the rows.
    async fn install_compaction(
        &self,
        previous: Option<&DocRecord>,
        updates: &[DocUpdate],
        rowids: &[i64],
        record: &DocRecord,
    ) -> StoreResult<bool> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let installed = if let Some(previous) = previous {
            let matched =
                sqlx::query("SELECT updated_at FROM snapshots WHERE doc_id = ? AND data = ?")
                    .bind(&record.doc_id)
                    .bind(&previous.bin)
                    .fetch_optional(&mut *tx)
                    .await?
                    .map(|row| decode_sqlite_timestamp(&row, 0))
                    .transpose()?
                    == Some(previous.timestamp);
            if matched {
                sqlx::query("UPDATE snapshots SET data = ?, updated_at = ? WHERE doc_id = ?")
                    .bind(&record.bin)
                    .bind(record.timestamp)
                    .bind(&record.doc_id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected()
            } else {
                0
            }
        } else {
            sqlx::query(
                "INSERT INTO snapshots (doc_id, data, updated_at) VALUES (?, ?, ?) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(&record.doc_id)
            .bind(&record.bin)
            .bind(record.timestamp)
            .execute(&mut *tx)
            .await?
            .rows_affected()
        };
        // A writer can delete a row and write a new row with the same rowid, time and length.
        // Thus also compare the first and last 64 bytes (all bytes of a row up to 128 bytes).
        let raw_current = sqlx::query(
            "SELECT rowid, created_at, length(data), substr(data, 1, 64), substr(data, -64) \
             FROM updates WHERE doc_id = ?",
        )
        .bind(&record.doc_id)
        .fetch_all(&mut *tx)
        .await?;
        if installed != 1 || raw_current.len() != updates.len() {
            return Ok(false);
        }
        let mut current: Vec<(NaiveDateTime, i64, &sqlx::sqlite::SqliteRow)> = raw_current
            .iter()
            .map(|row| Ok((decode_sqlite_timestamp(row, 1)?, row.try_get(0)?, row)))
            .collect::<Result<_, sqlx::Error>>()?;
        current.sort_by_key(|&(ts, rowid, _)| (ts, rowid));
        for (((cur_ts, cur_rowid, row), update), &rowid) in current.iter().zip(updates).zip(rowids)
        {
            let bin = update.bin.as_slice();
            let head = row.try_get::<Option<Vec<u8>>, _>(3)?.unwrap_or_default();
            let tail = row.try_get::<Option<Vec<u8>>, _>(4)?.unwrap_or_default();
            if *cur_rowid != rowid
                || *cur_ts != update.timestamp
                || i64::try_from(bin.len()).ok() != Some(row.try_get(2)?)
                || head != bin[..bin.len().min(64)]
                || tail != bin[bin.len().saturating_sub(64)..]
            {
                return Ok(false);
            }
        }
        sqlx::query("DELETE FROM updates WHERE doc_id = ?")
            .bind(&record.doc_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Compute the merged diff and state vector against an optional `remote_state_vector`.
    pub async fn get_doc_diff(
        &self,
        doc_id: &str,
        remote_state_vector: Option<&[u8]>,
    ) -> StoreResult<Option<DocDiff>> {
        let (snapshot, updates, _) = self.read_snapshot_and_updates(doc_id).await?;
        if snapshot.is_none() && updates.is_empty() {
            return Ok(None);
        }

        let (merged_bin, timestamp) = match snapshot {
            Some(record) if updates.is_empty() => (record.bin, record.timestamp),
            snapshot => merge_record(snapshot.as_ref(), &updates)?,
        };

        let state = encode_state_vector_from_update_v1(&merged_bin)
            .map_err(|err| StoreError::InvalidBinary(err.to_string()))?;
        let missing = match remote_state_vector {
            Some(sv) if !sv.is_empty() => diff_update_v1(&merged_bin, sv)
                .map_err(|err| StoreError::InvalidBinary(err.to_string()))?,
            _ => merged_bin,
        };

        Ok(Some(DocDiff {
            doc_id: doc_id.to_string(),
            missing,
            state,
            timestamp,
        }))
    }

    /// Fetch all pending updates for `doc_id` ordered chronologically by `created_at`.
    pub async fn get_doc_updates(&self, doc_id: &str) -> StoreResult<Vec<DocUpdate>> {
        let rows = sqlx::query(
            "SELECT rowid, doc_id, created_at AS timestamp, data AS bin \
             FROM updates WHERE doc_id = ?",
        )
        .bind(doc_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(sorted_updates(&rows)?.0)
    }

    /// Delete updates whose `created_at` timestamps have been merged into a snapshot.
    pub async fn mark_updates_merged(
        &self,
        doc_id: &str,
        timestamps: &[NaiveDateTime],
    ) -> StoreResult<u32> {
        delete_updates_matching_timestamps(&self.pool, doc_id, timestamps).await
    }

    /// Delete a document across `updates`, `snapshots`, `clocks`, `indexer_sync`,
    /// and clear any `pending_create` flags in `peer_clocks`.
    pub async fn delete_doc(&self, doc_id: &str) -> StoreResult<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Self::delete_doc_on_tx(&mut tx, doc_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Fetch all document clocks, optionally filtered to those strictly after `after`.
    pub async fn get_doc_clocks(&self, after: Option<NaiveDateTime>) -> StoreResult<Vec<DocClock>> {
        let rows = sqlx::query("SELECT doc_id, timestamp FROM clocks")
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let timestamp = decode_sqlite_timestamp(row, "timestamp")?;
            if after.is_none_or(|ts| timestamp > ts) {
                out.push(DocClock {
                    doc_id: row.try_get("doc_id")?,
                    timestamp,
                });
            }
        }
        Ok(out)
    }

    /// List every document ID present in `snapshots`, `updates`, or `clocks`.
    pub async fn list_doc_ids(&self) -> StoreResult<Vec<String>> {
        let rows = sqlx::query(
            "SELECT doc_id FROM snapshots UNION SELECT doc_id FROM updates UNION SELECT doc_id FROM clocks ORDER BY doc_id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(|r| Ok(r.try_get("doc_id")?)).collect()
    }

    /// Fetch the clock row for a single document.
    pub async fn get_doc_clock(&self, doc_id: &str) -> StoreResult<Option<DocClock>> {
        let row = sqlx::query("SELECT doc_id, timestamp FROM clocks WHERE doc_id = ?")
            .bind(doc_id)
            .fetch_optional(&self.pool)
            .await?;

        row.map(|r| {
            Ok(DocClock {
                doc_id: r.try_get("doc_id")?,
                timestamp: decode_sqlite_timestamp(&r, "timestamp")?,
            })
        })
        .transpose()
    }

    /// The IDs of `doc_ids` that have a clock row, in chunks of 500 bound parameters.
    pub async fn existing_doc_ids(
        &self,
        doc_ids: &[String],
    ) -> StoreResult<std::collections::HashSet<String>> {
        let mut found = std::collections::HashSet::new();
        for chunk in doc_ids.chunks(500) {
            let mut qb = QueryBuilder::new("SELECT doc_id FROM clocks WHERE doc_id IN (");
            let mut separated = qb.separated(", ");
            for doc_id in chunk {
                separated.push_bind(doc_id);
            }
            qb.push(")");
            for row in qb.build().fetch_all(&self.pool).await? {
                found.insert(row.try_get("doc_id")?);
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use y_octo::DocOptions;

    use super::*;

    async fn open_memory() -> SqliteDocStorage {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        storage
    }

    fn make_text_updates() -> (Vec<u8>, Vec<u8>) {
        let doc = DocOptions::from_identity(1, "doc".into()).build();
        let mut text = doc.get_or_create_text("content").unwrap();
        text.insert(0, "hello").unwrap();
        let first = doc.encode_update_v1().unwrap();
        let sv = doc.get_state_vector();
        text.insert(5, " world").unwrap();
        let second = doc.encode_state_as_update_v1(&sv).unwrap();
        (first, second)
    }

    #[tokio::test]
    async fn doc_lifecycle_compaction_diff_and_delete() {
        let storage = open_memory().await;
        storage.set_space_id("ws-1").await.unwrap();

        let (first, second) = make_text_updates();
        let t1 = storage.push_update("doc-1", &first, 10_000).await.unwrap();
        let t2 = storage.push_update("doc-1", &second, 10_000).await.unwrap();
        assert!(t2 > t1);

        let updates = storage.get_doc_updates("doc-1").await.unwrap();
        assert_eq!(updates.len(), 2);

        let diff = storage.get_doc_diff("doc-1", None).await.unwrap().unwrap();
        assert!(!diff.state.is_empty());

        let compacted = storage.get_doc("doc-1").await.unwrap().unwrap();
        assert_eq!(compacted.timestamp, t2);
        assert!(storage.get_doc_updates("doc-1").await.unwrap().is_empty());

        let mut verify = DocOptions::from_identity(2, "doc-1".into()).build();
        verify.apply_update_from_binary_v1(&compacted.bin).unwrap();
        assert_eq!(
            verify.get_or_create_text("content").unwrap().to_string(),
            "hello world"
        );

        let t3 = storage
            .push_update("doc-1", [0u8, 0u8], 20_000)
            .await
            .unwrap();
        let removed = storage.mark_updates_merged("doc-1", &[t3]).await.unwrap();
        assert_eq!(removed, 1);

        storage.delete_doc("doc-1").await.unwrap();
        assert!(storage.get_doc("doc-1").await.unwrap().is_none());
        assert!(storage.get_doc_clock("doc-1").await.unwrap().is_none());

        storage
            .apply_session_mutations_atomic(
                &["doc-1".to_string()],
                &[],
                &[],
                &[],
                &[],
                None,
                None,
                30_000,
            )
            .await
            .unwrap();
        let tomb_ts = storage
            .push_update("doc-1", &first, 31_000)
            .await
            .expect("push_update on tombstoned doc must not panic on empty committed vec");
        assert_eq!(tomb_ts, millis_to_naive_utc(31_000));
        assert!(storage.get_doc("doc-1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn apply_updates_on_tx_reuses_tombstone_and_clock_cache_across_scenarios() {
        let storage = open_memory().await;
        storage.set_space_id("ws-tx").await.unwrap();
        let (u1, u2) = make_text_updates();

        // Tombstone `doc-dead` (pending remote delete) and `doc-acked-dead` (local deleted).
        sqlx::query("INSERT INTO peer_clocks (peer, doc_id, lifecycle) VALUES ($1, $2, 'deleted')")
            .bind(PENDING_REMOTE_DELETE_PEER)
            .bind("doc-dead")
            .execute(&storage.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO peer_clocks (peer, doc_id) VALUES ($1, $2)")
            .bind(LOCAL_DELETED_DOC_PEER)
            .bind("doc-acked-dead")
            .execute(&storage.pool)
            .await
            .unwrap();

        // Single transaction covering: same-doc multi-update, interleaved multi-doc,
        // tombstoned docs, reverse-ordered timestamps, and peer pending_create + cache_token.
        let mut tx = storage.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
        let items: Vec<(&str, &[u8], i64)> = vec![
            ("doc-a", u1.as_slice(), 50_000),
            ("doc-dead", u1.as_slice(), 50_000),
            ("doc-b", u1.as_slice(), 45_000),
            ("doc-a", u2.as_slice(), 40_000),
            ("doc-acked-dead", u2.as_slice(), 40_000),
            ("doc-a", u1.as_slice(), 30_000),
            ("doc-b", u2.as_slice(), 45_000),
            ("doc-dead", u2.as_slice(), 60_000),
        ];
        let committed = SqliteDocStorage::apply_updates_on_tx(&mut tx, &items, Some("peer-1"))
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let committed: Vec<(String, NaiveDateTime)> = committed
            .into_iter()
            .flatten()
            .map(|row| (row.doc_id, row.timestamp))
            .collect();
        assert_eq!(
            committed,
            vec![
                ("doc-a".to_string(), millis_to_naive_utc(50_000)),
                ("doc-b".to_string(), millis_to_naive_utc(45_000)),
                ("doc-a".to_string(), millis_to_naive_utc(50_001)),
                ("doc-a".to_string(), millis_to_naive_utc(50_002)),
                ("doc-b".to_string(), millis_to_naive_utc(45_001)),
            ]
        );
        assert_eq!(storage.get_doc_updates("doc-a").await.unwrap().len(), 3);
        assert_eq!(storage.get_doc_updates("doc-b").await.unwrap().len(), 2);
        assert!(
            storage
                .get_doc_updates("doc-dead")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            storage
                .get_doc_updates("doc-acked-dead")
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            storage
                .get_doc_clock("doc-a")
                .await
                .unwrap()
                .unwrap()
                .timestamp,
            millis_to_naive_utc(50_002)
        );
        assert_eq!(
            storage
                .get_doc_clock("doc-b")
                .await
                .unwrap()
                .unwrap()
                .timestamp,
            millis_to_naive_utc(45_001)
        );

        let peer_state = storage
            .get_peer_workspace_state("peer-1", "ws-tx")
            .await
            .unwrap();
        // 5 active writes => cache_token incremented exactly 5 times, both docs pending_create.
        assert_eq!(peer_state.cache_token, 5);
        assert_eq!(peer_state.docs.len(), 2);
        assert!(peer_state.docs.iter().all(|d| d.pending_create));
    }

    async fn dump_tables(storage: &SqliteDocStorage) -> Vec<String> {
        let mut dump = Vec::new();
        for sql in [
            "SELECT doc_id || '|' || hex(data) || '|' || created_at FROM updates \
             ORDER BY doc_id, created_at",
            "SELECT doc_id || '|' || timestamp FROM clocks ORDER BY doc_id",
            "SELECT peer || '|' || doc_id || '|' || pending_create || '|' || cache_token \
             FROM peer_clocks ORDER BY peer, doc_id",
        ] {
            for row in sqlx::query(sql).fetch_all(&storage.pool).await.unwrap() {
                dump.push(row.try_get::<String, _>(0).unwrap());
            }
        }
        dump
    }

    #[tokio::test]
    async fn apply_updates_on_tx_batch_matches_one_item_calls() {
        let docs: Vec<String> = (0..520).map(|i| format!("doc-{i:03}")).collect();
        let payload: Vec<Vec<u8>> = (0..4u8).map(|i| vec![i; 3 + usize::from(i)]).collect();
        let mixed: Vec<(&str, usize, i64)> = vec![
            ("doc-000", 0, 50_000),
            ("doc-dead", 1, 50_000),
            ("ws-eq", 2, 45_000),
            ("doc-000", 3, 40_000),
            ("doc-clock", 0, 10_000),
            ("doc-acked-dead", 1, 40_000),
            ("ws-eq", 0, 46_000),
            ("doc-clock", 2, 90_000),
        ];
        let wide: Vec<(&str, usize, i64)> = docs
            .iter()
            .enumerate()
            .map(|(i, d)| (d.as_str(), i % 4, 1_000 + i as i64 % 7))
            .chain(docs.iter().take(40).map(|d| (d.as_str(), 1, 1_000)))
            .collect();
        let all_dead: Vec<(&str, usize, i64)> = vec![("doc-dead", 0, 1), ("doc-acked-dead", 1, 2)];
        let cases: [(&str, &[(&str, usize, i64)]); 5] = [
            ("empty", &[]),
            ("one item", &mixed[..1]),
            ("mixed docs, root, tombstones", &mixed),
            ("over one chunk", &wide),
            ("only tombstones", &all_dead),
        ];
        for (name, case) in cases {
            for peer in [None, Some("peer-1")] {
                let items: Vec<(&str, &[u8], i64)> = case
                    .iter()
                    .map(|&(d, p, ms)| (d, payload[p].as_slice(), ms))
                    .collect();
                let mut dumps = Vec::new();
                let mut results = Vec::new();
                for batch in [true, false] {
                    let storage = open_memory().await;
                    storage.set_space_id("ws-eq").await.unwrap();
                    for (peer_key, doc) in [
                        (PENDING_REMOTE_DELETE_PEER, "doc-dead"),
                        (LOCAL_DELETED_DOC_PEER, "doc-acked-dead"),
                        ("peer-1", "ws-eq"),
                    ] {
                        sqlx::query("INSERT INTO peer_clocks (peer, doc_id, cache_token) VALUES ($1, $2, 7)")
                            .bind(peer_key)
                            .bind(doc)
                            .execute(&storage.pool)
                            .await
                            .unwrap();
                    }
                    storage
                        .push_update("doc-clock", [9u8], 80_000)
                        .await
                        .unwrap();
                    let mut tx = storage.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
                    let mut committed = Vec::new();
                    if batch {
                        committed = SqliteDocStorage::apply_updates_on_tx(&mut tx, &items, peer)
                            .await
                            .unwrap();
                    } else {
                        for item in &items {
                            let one = [*item];
                            let one = SqliteDocStorage::apply_updates_on_tx(&mut tx, &one, peer);
                            committed.extend(one.await.unwrap());
                        }
                    }
                    tx.commit().await.unwrap();
                    let rows: Vec<_> = committed
                        .into_iter()
                        .map(|r| r.map(|r| (r.doc_id, r.prev_clock, r.timestamp)))
                        .collect();
                    assert_eq!(rows.len(), items.len(), "{name}");
                    results.push(rows);
                    dumps.push(dump_tables(&storage).await);
                }
                assert_eq!(results[0], results[1], "{name} {peer:?}");
                assert_eq!(dumps[0], dumps[1], "{name} {peer:?}");
            }
        }
    }

    #[tokio::test]
    async fn install_compaction_rejects_rows_written_again_with_same_rowid_time_and_length() {
        let small: Vec<u8> = (0..100u8).collect();
        let large: Vec<u8> = (0..=255u8).collect();
        let edit = |bin: &[u8], at: usize| {
            let mut bin = bin.to_vec();
            bin[at] ^= 0xff;
            bin
        };
        let cases: [(&str, &[u8], Vec<u8>, bool); 6] = [
            ("same bytes", &small, small.clone(), true),
            ("empty row", &[], Vec::new(), true),
            ("small row, middle byte", &small, edit(&small, 50), false),
            ("large row, first byte", &large, edit(&large, 0), false),
            ("large row, last byte", &large, edit(&large, 255), false),
            ("large row, byte 63", &large, edit(&large, 63), false),
        ];
        for (name, original, written_again, installs) in cases {
            let storage = open_memory().await;
            storage.push_update("d", original, 1_500).await.unwrap();
            let (snapshot, updates, rowids) = storage.read_snapshot_and_updates("d").await.unwrap();
            // A writer deletes the row and writes a row with the same rowid, time and length.
            sqlx::query("DELETE FROM updates WHERE doc_id = 'd'")
                .execute(&storage.pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO updates (rowid, doc_id, data, created_at) VALUES ($1, 'd', $2, $3)",
            )
            .bind(rowids[0])
            .bind(&written_again)
            .bind(updates[0].timestamp)
            .execute(&storage.pool)
            .await
            .unwrap();
            let record = DocRecord {
                doc_id: "d".into(),
                bin: b"merged".to_vec(),
                timestamp: updates[0].timestamp,
            };
            let installed = storage
                .install_compaction(snapshot.as_ref(), &updates, &rowids, &record)
                .await
                .unwrap();
            assert_eq!(installed, installs, "{name}");
            let rows = storage.get_doc_updates("d").await.unwrap();
            let snapshot = storage.get_doc_snapshot("d").await.unwrap();
            if installs {
                assert!(rows.is_empty(), "{name}");
                assert_eq!(snapshot, Some(record), "{name}");
            } else {
                assert_eq!(rows.len(), 1, "{name}");
                assert_eq!(rows[0].bin, written_again, "{name}");
                assert_eq!(snapshot, None, "{name}");
            }
        }
    }

    #[tokio::test]
    async fn doc_clocks_snapshots_and_updates_compare_rfc3339_and_space_timestamps_chronologically()
    {
        let base = chrono::NaiveDate::from_ymd_opt(2026, 12, 10)
            .unwrap()
            .and_hms_milli_opt(2, 0, 0, 500)
            .unwrap();
        let base_ms = crate::sqlite::naive_utc_to_millis(base);
        // (case, stored SQL text, incoming timestamp, snapshot should overwrite)
        let cases: [(&str, &str, NaiveDateTime, bool); 4] = [
            (
                "older rfc3339 T vs newer space",
                "2026-12-10T01:00:00.000Z",
                base,
                true,
            ),
            (
                "same second older subsec rfc3339 T vs newer subsec space",
                "2026-12-10T02:00:00.123Z",
                base,
                true,
            ),
            (
                "same second exact equal rfc3339 T vs space",
                "2026-12-10T02:00:00.500Z",
                base,
                true,
            ),
            (
                "newer rfc3339 T kept over older space",
                "2026-12-10T03:00:00.000Z",
                base,
                false,
            ),
        ];

        for (name, stored, incoming, should_overwrite) in cases {
            let storage = open_memory().await;
            sqlx::query("INSERT INTO clocks (doc_id, timestamp) VALUES ('doc-1', $1)")
                .bind(stored)
                .execute(&storage.pool)
                .await
                .unwrap();
            let committed_ts = storage
                .push_update("doc-1", [0u8, 0u8], base_ms)
                .await
                .unwrap();
            let clock = storage.get_doc_clock("doc-1").await.unwrap().unwrap();
            assert_eq!(clock.timestamp, committed_ts, "push_update clock: {name}");
            assert!(clock.timestamp >= incoming, "clock monotonic: {name}");

            // Snapshot upsert with legacy RFC 3339 updated_at.
            sqlx::query(
                "INSERT INTO snapshots (doc_id, data, updated_at) VALUES ('snap-1', $1, $2)",
            )
            .bind(&[0u8, 0u8][..])
            .bind(stored)
            .execute(&storage.pool)
            .await
            .unwrap();
            let updated = storage
                .set_doc_snapshot(&DocRecord {
                    doc_id: "snap-1".into(),
                    bin: vec![1, 2, 3],
                    timestamp: incoming,
                })
                .await
                .unwrap();
            assert_eq!(updated, should_overwrite, "set_doc_snapshot: {name}");
            let snap = storage.get_doc_snapshot("snap-1").await.unwrap().unwrap();
            if should_overwrite {
                assert_eq!(snap.bin, vec![1, 2, 3], "snapshot bin: {name}");
                assert_eq!(snap.timestamp, incoming, "snapshot ts: {name}");
            } else {
                assert_eq!(snap.bin, vec![0, 0], "snapshot kept: {name}");
            }
        }

        // get_doc_clocks(after) and get_doc_updates chronological ordering across ' ' vs 'T'.
        let storage = open_memory().await;
        sqlx::query(
            "INSERT INTO clocks (doc_id, timestamp) VALUES \
             ('old-rfc', '2026-12-10T01:00:00.000Z'), \
             ('new-space', '2026-12-10 03:00:00')",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        let after_clocks = storage.get_doc_clocks(Some(base)).await.unwrap();
        assert_eq!(after_clocks.len(), 1);
        assert_eq!(after_clocks[0].doc_id, "new-space");

        sqlx::query(
            "INSERT INTO updates (doc_id, created_at, data) VALUES \
             ('u-1', '2026-12-10T01:00:00.000Z', X'0000'), \
             ('u-1', '2026-12-10 02:00:00.500', X'0000')",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        let updates = storage.get_doc_updates("u-1").await.unwrap();
        assert_eq!(updates.len(), 2);
        assert!(updates[0].timestamp < updates[1].timestamp);
        let merged = storage.get_doc_readonly("u-1").await.unwrap().unwrap();
        assert_eq!(merged.timestamp, base);

        // Legacy RFC 3339 / offset / integer-0 snapshots + updates must compact via get_doc()
        // without ConcurrentModification, and mark_updates_merged must delete legacy rows.
        for (case, snap_ts, update_ts) in [
            (
                "rfc3339 z",
                "2026-12-10T01:00:00.000Z",
                "2026-12-10T01:30:00.000Z",
            ),
            (
                "rfc3339 offset",
                "2026-12-10T03:00:00+02:00",
                "2026-12-10T03:30:00+02:00",
            ),
            ("integer zero", "0", "2026-12-10T01:30:00.000Z"),
        ] {
            let s = open_memory().await;
            let doc_a = DocOptions::from_identity(1, "c-1".into()).build();
            doc_a
                .get_or_create_text("t")
                .unwrap()
                .insert(0, "a")
                .unwrap();
            let bin_a = doc_a.encode_update_v1().unwrap();
            let doc_b = DocOptions::from_identity(2, "c-1".into()).build();
            doc_b
                .get_or_create_text("t")
                .unwrap()
                .insert(0, "b")
                .unwrap();
            let bin_b = doc_b.encode_update_v1().unwrap();

            sqlx::query(
                "INSERT INTO snapshots (doc_id, data, updated_at) \
                 VALUES ('c-1', $1, CASE WHEN $2 = '0' THEN 0 ELSE $2 END)",
            )
            .bind(&bin_a)
            .bind(snap_ts)
            .execute(&s.pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO updates (doc_id, created_at, data) VALUES ('c-1', $1, $2)")
                .bind(update_ts)
                .bind(&bin_b)
                .execute(&s.pool)
                .await
                .unwrap();

            let compacted = s.get_doc("c-1").await.expect(case).expect(case);
            assert!(s.get_doc_updates("c-1").await.unwrap().is_empty(), "{case}");
            assert_eq!(
                s.get_doc_snapshot("c-1").await.unwrap(),
                Some(compacted),
                "{case}"
            );

            // Also verify mark_updates_merged deletes legacy RFC 3339 / offset rows.
            sqlx::query("INSERT INTO updates (doc_id, created_at, data) VALUES ('m-1', $1, $2)")
                .bind(update_ts)
                .bind(&bin_b)
                .execute(&s.pool)
                .await
                .unwrap();
            let pending = s.get_doc_updates("m-1").await.unwrap();
            assert_eq!(pending.len(), 1, "{case}");
            let removed = s
                .mark_updates_merged("m-1", &[pending[0].timestamp])
                .await
                .unwrap();
            assert_eq!(removed, 1, "{case}");
            assert!(s.get_doc_updates("m-1").await.unwrap().is_empty(), "{case}");
        }

        // Same-instant dual-encoded rows: passing 1 timestamp must fail closed with
        // ConcurrentModification and delete 0 rows; passing 2 timestamps deletes both.
        for (case, enc_a, enc_b) in [
            ("space vs Z", "2026-12-10 01:00:00", "2026-12-10T01:00:00Z"),
            (
                "offset vs Z",
                "2026-12-10T03:00:00+02:00",
                "2026-12-10T01:00:00Z",
            ),
            ("zero vs epoch Z", "0", "1970-01-01T00:00:00Z"),
        ] {
            let s = open_memory().await;
            sqlx::query(
                "INSERT INTO updates (doc_id, created_at, data) VALUES \
                 ('dual-1', CASE WHEN $1 = '0' THEN 0 ELSE $1 END, X'0102'), \
                 ('dual-1', $2, X'0304')",
            )
            .bind(enc_a)
            .bind(enc_b)
            .execute(&s.pool)
            .await
            .unwrap();
            let pending = s.get_doc_updates("dual-1").await.unwrap();
            assert_eq!(pending.len(), 2, "{case}");
            assert_eq!(pending[0].timestamp, pending[1].timestamp, "{case}");

            let err = s
                .mark_updates_merged("dual-1", &[pending[0].timestamp])
                .await
                .unwrap_err();
            assert!(matches!(err, StoreError::ConcurrentModification), "{case}");
            assert_eq!(
                s.get_doc_updates("dual-1").await.unwrap().len(),
                2,
                "{case}"
            );

            let deleted = s
                .mark_updates_merged("dual-1", &[pending[0].timestamp, pending[1].timestamp])
                .await
                .unwrap();
            assert_eq!(deleted, 2, "{case}");
            assert!(
                s.get_doc_updates("dual-1").await.unwrap().is_empty(),
                "{case}"
            );
        }
    }
}

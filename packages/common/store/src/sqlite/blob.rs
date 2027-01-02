use std::collections::{BTreeMap, BTreeSet};
use std::future::poll_fn;

use chrono::NaiveDateTime;
use sqlx::{QueryBuilder, Row, Sqlite, SqliteConnection};

use super::{
    BlobRecord, ListedBlob, PendingBlobUpload, SetBlob, SqliteDocStorage, millis_to_naive_utc,
    storage::{KEY_LOOKUP_CHUNK, push_key_list},
};
use crate::error::{StoreError, StoreResult};

/// Rows in one multi-row blob upsert (4 bound values each, below the 999 limit).
const BLOB_UPSERT_CHUNK: usize = 200;

/// The count and total size of non-deleted blobs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobStats {
    pub count: u64,
    pub total_bytes: u64,
}

/// Upsert `blobs` in input order and clear their soft-delete timestamps.
///
/// Each chunk moves its owned fields into the query arguments, so it copies no payload.
async fn upsert_blobs_on_conn(
    conn: &mut SqliteConnection,
    mut blobs: Vec<SetBlob>,
) -> StoreResult<()> {
    while !blobs.is_empty() {
        let take = blobs.len().min(BLOB_UPSERT_CHUNK);
        let mut qb = QueryBuilder::<Sqlite>::new("INSERT INTO blobs (key, data, mime, size) ");
        qb.push_values(blobs.drain(..take), |mut b, SetBlob { key, data, mime }| {
            let size = data.len() as i64;
            b.push_bind(key)
                .push_bind(data)
                .push_bind(mime)
                .push_bind(size);
        });
        qb.push(
            " ON CONFLICT(key) DO UPDATE SET \
               data = excluded.data, mime = excluded.mime, size = excluded.size, \
               deleted_at = NULL",
        );
        qb.build().execute(&mut *conn).await?;
    }
    Ok(())
}

fn row_to_blob_record(r: &sqlx::sqlite::SqliteRow) -> StoreResult<BlobRecord> {
    Ok(BlobRecord {
        key: r.try_get("key")?,
        data: r.try_get("data")?,
        mime: r.try_get("mime")?,
        size: r.try_get("size")?,
        created_at: super::decode_sqlite_timestamp(r, "created_at")?,
    })
}

impl SqliteDocStorage {
    /// Return whether a non-deleted blob exists for `key` without reading the `data` payload.
    pub async fn has_active_blob(&self, key: &str) -> StoreResult<bool> {
        let row = sqlx::query(
            "SELECT EXISTS(SELECT 1 FROM blobs WHERE key = ?1 AND deleted_at IS NULL) AS present",
        )
        .bind(key)
        .fetch_one(&self.pool)
        .await?;
        let present: i64 = row.try_get("present")?;
        Ok(present != 0)
    }

    /// Read a non-deleted blob by key.
    pub async fn get_blob(&self, key: &str) -> StoreResult<Option<BlobRecord>> {
        let row = sqlx::query(
            "SELECT key, data, size, mime, created_at FROM blobs \
             WHERE key = ? AND deleted_at IS NULL",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;

        row.as_ref().map(row_to_blob_record).transpose()
    }

    /// Read many non-deleted blobs in one deferred transaction, keyed by blob key.
    ///
    /// Missing and soft-deleted keys are not in the map. The call is safe on read-only
    /// connections.
    pub async fn get_blobs_batch(
        &self,
        keys: &[String],
    ) -> StoreResult<BTreeMap<String, BlobRecord>> {
        let mut blobs = BTreeMap::new();
        match keys {
            [] => return Ok(blobs),
            [single] => {
                if let Some(blob) = self.get_blob(single).await? {
                    blobs.insert(blob.key.clone(), blob);
                }
                return Ok(blobs);
            }
            _ => {}
        }
        let unique: Vec<&str> = keys
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut tx = self.pool.begin().await?;
        for chunk in unique.chunks(KEY_LOOKUP_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "SELECT key, data, size, mime, created_at FROM blobs \
                 WHERE deleted_at IS NULL AND key",
            );
            push_key_list(&mut qb, chunk);
            for row in qb.build().fetch_all(&mut *tx).await? {
                let blob = row_to_blob_record(&row)?;
                blobs.insert(blob.key.clone(), blob);
            }
        }
        tx.commit().await?;
        Ok(blobs)
    }

    /// Read non-deleted blobs within `max_single_bytes` and `max_total_bytes` in one deferred
    /// transaction. Filters by `LENGTH(data) <= ?` in SQL so oversized payloads stay unread and
    /// stops accumulating once the total byte cap is reached.
    pub async fn get_blobs_batch_bounded(
        &self,
        keys: &[String],
        max_single_bytes: usize,
        max_total_bytes: usize,
    ) -> StoreResult<BTreeMap<String, BlobRecord>> {
        let mut blobs = BTreeMap::new();
        if keys.is_empty() || max_single_bytes == 0 || max_total_bytes == 0 {
            return Ok(blobs);
        }
        let max_single_i64 = i64::try_from(max_single_bytes).unwrap_or(i64::MAX);
        // Preserve caller priority order while deduplicating keys.
        let mut seen = BTreeSet::new();
        let mut ordered = Vec::new();
        for key in keys {
            if !key.is_empty() && seen.insert(key.as_str()) {
                ordered.push(key.as_str());
            }
        }
        if ordered.is_empty() {
            return Ok(blobs);
        }
        let mut tx = self.pool.begin().await?;
        let mut lengths: BTreeMap<String, usize> = BTreeMap::new();
        for chunk in ordered.chunks(KEY_LOOKUP_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "SELECT key, LENGTH(data) AS byte_len FROM blobs \
                 WHERE deleted_at IS NULL AND LENGTH(data) <= ",
            );
            qb.push_bind(max_single_i64);
            qb.push(" AND key");
            push_key_list(&mut qb, chunk);
            for row in qb.build().fetch_all(&mut *tx).await? {
                let key: String = row.try_get("key")?;
                let len: i64 = row.try_get("byte_len")?;
                if let Ok(len) = usize::try_from(len)
                    && len <= max_single_bytes
                {
                    lengths.insert(key, len);
                }
            }
        }
        let mut selected = Vec::new();
        let mut planned_total = 0usize;
        for key in ordered {
            let Some(&len) = lengths.get(key) else {
                continue;
            };
            if planned_total.saturating_add(len) > max_total_bytes {
                break;
            }
            planned_total = planned_total.saturating_add(len);
            selected.push(key);
        }
        let mut fetched_total = 0usize;
        for chunk in selected.chunks(KEY_LOOKUP_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "SELECT key, data, size, mime, created_at FROM blobs \
                 WHERE deleted_at IS NULL AND LENGTH(data) <= ",
            );
            qb.push_bind(max_single_i64);
            qb.push(" AND key");
            push_key_list(&mut qb, chunk);
            for row in qb.build().fetch_all(&mut *tx).await? {
                let blob = row_to_blob_record(&row)?;
                if blob.data.len() > max_single_bytes
                    || fetched_total.saturating_add(blob.data.len()) > max_total_bytes
                {
                    continue;
                }
                fetched_total = fetched_total.saturating_add(blob.data.len());
                blobs.insert(blob.key.clone(), blob);
            }
        }
        tx.commit().await?;
        Ok(blobs)
    }

    /// Insert or replace a blob and clear any previous soft-delete timestamp.
    ///
    /// The owned fields move into the query arguments. A borrowed bind would copy the payload.
    pub async fn set_blob(&self, blob: SetBlob) -> StoreResult<()> {
        let SetBlob { key, data, mime } = blob;
        let size = data.len() as i64;
        sqlx::query(
            "INSERT INTO blobs (key, data, mime, size) VALUES ($1, $2, $3, $4) \
             ON CONFLICT(key) DO UPDATE SET data = $2, mime = $3, size = $4, deleted_at = NULL;",
        )
        .bind(key)
        .bind(data)
        .bind(mime)
        .bind(size)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Insert or replace a blob and update `peer_blob_sync` in one SQLite transaction.
    ///
    /// Reviving a missing or soft-deleted blob clears `uploaded_at` for `peer`, while an already
    /// active blob preserves its existing `uploaded_at` receipt. If any step fails, the entire
    /// transaction rolls back so a subsequent retry still sees the prior active state.
    pub async fn set_blob_for_peer(&self, peer: &str, blob: SetBlob) -> StoreResult<()> {
        let SetBlob { key, data, mime } = blob;
        let size = data.len() as i64;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let active_row = sqlx::query(
            "SELECT EXISTS(SELECT 1 FROM blobs WHERE key = ?1 AND deleted_at IS NULL) AS present",
        )
        .bind(&key)
        .fetch_one(&mut *tx)
        .await?;
        let already_active: i64 = active_row.try_get("present")?;
        let already_active = already_active != 0;

        sqlx::query(
            "INSERT INTO blobs (key, data, mime, size) VALUES ($1, $2, $3, $4) \
             ON CONFLICT(key) DO UPDATE SET data = $2, mime = $3, size = $4, deleted_at = NULL;",
        )
        .bind(&key)
        .bind(data)
        .bind(mime)
        .bind(size)
        .execute(&mut *tx)
        .await?;

        if !peer.trim().is_empty() {
            let preserve_uploaded = if already_active {
                let row = sqlx::query(
                    "SELECT uploaded_at FROM peer_blob_sync WHERE peer = ?1 AND blob_id = ?2",
                )
                .bind(peer)
                .bind(&key)
                .fetch_optional(&mut *tx)
                .await?;
                match row {
                    Some(r) => super::decode_opt_sqlite_timestamp(&r, "uploaded_at")?.is_some(),
                    None => false,
                }
            } else {
                false
            };
            if !preserve_uploaded {
                sqlx::query(
                    "INSERT INTO peer_blob_sync (peer, blob_id, uploaded_at) VALUES ($1, $2, NULL) \
                     ON CONFLICT(peer, blob_id) DO UPDATE SET uploaded_at = NULL;",
                )
                .bind(peer)
                .bind(&key)
                .execute(&mut *tx)
                .await?;
            }
        }

        tx.commit().await?;
        Ok(())
    }

    /// Insert or replace many blobs in one `BEGIN IMMEDIATE` transaction.
    ///
    /// The result is equal to one [`Self::set_blob`] call for each item in input order. The owned
    /// fields move into the query arguments, so the call copies no payload.
    pub async fn set_blobs_batch(&self, mut blobs: Vec<SetBlob>) -> StoreResult<()> {
        if blobs.len() <= 1 {
            return match blobs.pop() {
                Some(blob) => self.set_blob(blob).await,
                None => Ok(()),
            };
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        upsert_blobs_on_conn(&mut tx, blobs).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Insert or replace many blobs and update `peer_blob_sync` in one `BEGIN IMMEDIATE`
    /// transaction.
    ///
    /// The result is equal to one [`Self::set_blob_for_peer`] call for each item in input order.
    /// A key that is active and uploaded to `peer` before the call keeps its `uploaded_at`. All
    /// other keys get `uploaded_at = NULL`. If any step fails, the transaction rolls back.
    pub async fn set_blobs_for_peer_batch(
        &self,
        peer: &str,
        mut blobs: Vec<SetBlob>,
    ) -> StoreResult<()> {
        if blobs.len() <= 1 {
            return match blobs.pop() {
                Some(blob) => self.set_blob_for_peer(peer, blob).await,
                None => Ok(()),
            };
        }
        if peer.trim().is_empty() {
            return self.set_blobs_batch(blobs).await;
        }
        let mut seen = BTreeSet::new();
        let keys: Vec<String> = blobs
            .iter()
            .filter(|blob| seen.insert(blob.key.as_str()))
            .map(|blob| blob.key.clone())
            .collect();
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut preserve = BTreeSet::new();
        let lookup: Vec<&str> = keys.iter().map(String::as_str).collect();
        for chunk in lookup.chunks(KEY_LOOKUP_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "SELECT b.key FROM blobs b \
                 JOIN peer_blob_sync s ON s.peer = ",
            );
            qb.push_bind(peer);
            qb.push(
                " AND s.blob_id = b.key \
                 WHERE b.deleted_at IS NULL AND s.uploaded_at IS NOT NULL AND b.key",
            );
            push_key_list(&mut qb, chunk);
            for row in qb.build().fetch_all(&mut *tx).await? {
                preserve.insert(row.try_get::<String, _>("key")?);
            }
        }
        upsert_blobs_on_conn(&mut tx, blobs).await?;
        let reset: Vec<&str> = lookup
            .into_iter()
            .filter(|key| !preserve.contains(*key))
            .collect();
        for chunk in reset.chunks(KEY_LOOKUP_CHUNK) {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "INSERT INTO peer_blob_sync (peer, blob_id, uploaded_at) ",
            );
            qb.push_values(chunk, |mut b, key| {
                b.push_bind(peer).push_bind(*key).push("NULL");
            });
            qb.push(" ON CONFLICT(peer, blob_id) DO UPDATE SET uploaded_at = NULL");
            qb.build().execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Atomically upsert remote-fetched/prefetched blobs and their `uploaded_at` receipts for
    /// `peer` in a single `BEGIN IMMEDIATE` transaction (including single-item batches).
    ///
    /// Rejects an empty `peer` so cloud-fetched blobs are never written without an upload receipt.
    pub async fn set_uploaded_blobs_for_peer_batch(
        &self,
        peer: &str,
        blobs: Vec<SetBlob>,
        receipts: &[(String, i64)],
    ) -> StoreResult<()> {
        if blobs.is_empty() && receipts.is_empty() {
            return Ok(());
        }
        if peer.trim().is_empty() {
            return Err(StoreError::InvalidBinary(
                "cloud blob write requires a non-empty peer".into(),
            ));
        }
        let uploaded_keys: Vec<(String, i64)> = blobs
            .iter()
            .map(|b| (b.key.clone(), 0i64))
            .chain(receipts.iter().cloned())
            .collect();
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        if !blobs.is_empty() {
            upsert_blobs_on_conn(&mut tx, blobs).await?;
        }
        for (key, at_ms) in uploaded_keys {
            sqlx::query(
                "INSERT INTO peer_blob_sync (peer, blob_id, uploaded_at) VALUES ($1, $2, $3) \
                 ON CONFLICT(peer, blob_id) DO UPDATE SET uploaded_at = $3;",
            )
            .bind(peer)
            .bind(key)
            .bind(millis_to_naive_utc(at_ms))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Soft-delete or permanently delete a blob using an explicit deterministic timestamp.
    pub async fn delete_blob(&self, key: &str, permanently: bool, now_ms: i64) -> StoreResult<()> {
        if permanently {
            sqlx::query("DELETE FROM blobs WHERE key = ?")
                .bind(key)
                .execute(&self.pool)
                .await?;
        } else {
            let deleted_at = millis_to_naive_utc(now_ms);
            sqlx::query("UPDATE blobs SET deleted_at = ? WHERE key = ?")
                .bind(deleted_at)
                .bind(key)
                .execute(&self.pool)
                .await?;
        }

        Ok(())
    }

    /// Permanently purge all soft-deleted blobs.
    pub async fn release_blobs(&self) -> StoreResult<()> {
        sqlx::query("DELETE FROM blobs WHERE deleted_at IS NOT NULL;")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// List all non-deleted blobs ordered by `created_at DESC, key ASC`.
    pub async fn list_blobs(&self) -> StoreResult<Vec<ListedBlob>> {
        let rows =
            sqlx::query("SELECT key, size, mime, created_at FROM blobs WHERE deleted_at IS NULL;")
                .fetch_all(&self.pool)
                .await?;

        let mut blobs: Vec<ListedBlob> = rows
            .iter()
            .map(|r| {
                Ok(ListedBlob {
                    key: r.try_get("key")?,
                    size: r.try_get("size")?,
                    mime: r.try_get("mime")?,
                    created_at: super::decode_sqlite_timestamp(r, "created_at")?,
                })
            })
            .collect::<StoreResult<_>>()?;
        blobs.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.key.cmp(&b.key))
        });
        Ok(blobs)
    }

    /// List `(key, byte_size)` for all non-deleted blobs in one pass for initial catalog seeding.
    pub async fn list_active_blob_sizes(&self) -> StoreResult<Vec<(String, u64)>> {
        let rows = sqlx::query(
            "SELECT key, CASE WHEN size > 0 THEN size ELSE 0 END AS byte_len \
             FROM blobs WHERE deleted_at IS NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let key: String = row.try_get("key")?;
            let size: i64 = row.try_get("byte_len")?;
            out.push((key, u64::try_from(size).unwrap_or(0)));
        }
        Ok(out)
    }

    /// Count non-deleted blobs.
    pub async fn count_blobs(&self) -> StoreResult<u64> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM blobs WHERE deleted_at IS NULL")
            .fetch_one(&self.pool)
            .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Get the blob count and the sum of positive sizes.
    pub async fn get_blob_stats(&self) -> StoreResult<BlobStats> {
        let stats = sqlx::query_as::<_, (i64, i64)>(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN size > 0 THEN size ELSE 0 END), 0) \
             FROM blobs WHERE deleted_at IS NULL",
        )
        .fetch_one(&self.pool)
        .await;
        match stats {
            Ok((count, total_bytes)) => Ok(BlobStats {
                count: u64::try_from(count).unwrap_or(0),
                total_bytes: u64::try_from(total_bytes).unwrap_or(0),
            }),
            Err(sqlx::Error::Database(err)) if err.message().contains("integer overflow") => {
                let mut sizes = sqlx::query_scalar::<_, i64>(
                    "SELECT CASE WHEN size > 0 THEN size ELSE 0 END \
                     FROM blobs WHERE deleted_at IS NULL",
                )
                .fetch(&self.pool);
                let mut count = 0u64;
                let mut total_bytes = 0u64;
                while let Some(size) = poll_fn(|cx| sizes.as_mut().poll_next(cx)).await {
                    count += 1;
                    total_bytes = total_bytes
                        .checked_add(u64::try_from(size?).unwrap_or(0))
                        .ok_or_else(|| {
                            sqlx::Error::InvalidArgument("total blob size exceeds u64::MAX".into())
                        })?;
                }
                Ok(BlobStats { count, total_bytes })
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Record or clear the `uploaded_at` timestamp for `(peer, blob_id)` in `peer_blob_sync`.
    pub async fn set_blob_uploaded_at(
        &self,
        peer: &str,
        blob_id: &str,
        uploaded_at: Option<NaiveDateTime>,
    ) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO peer_blob_sync (peer, blob_id, uploaded_at) VALUES ($1, $2, $3) \
             ON CONFLICT(peer, blob_id) DO UPDATE SET uploaded_at = $3;",
        )
        .bind(peer)
        .bind(blob_id)
        .bind(uploaded_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Read the `uploaded_at` timestamp for `(peer, blob_id)` from `peer_blob_sync`.
    pub async fn get_blob_uploaded_at(
        &self,
        peer: &str,
        blob_id: &str,
    ) -> StoreResult<Option<NaiveDateTime>> {
        let row =
            sqlx::query("SELECT uploaded_at FROM peer_blob_sync WHERE peer = ? AND blob_id = ?")
                .bind(peer)
                .bind(blob_id)
                .fetch_optional(&self.pool)
                .await?;

        match row {
            Some(r) => Ok(super::decode_opt_sqlite_timestamp(&r, "uploaded_at")?),
            None => Ok(None),
        }
    }

    /// List all non-deleted blobs that have not yet been uploaded to `peer` without reading
    /// trailing columns after `blobs.data` (`SELECT b.key, length(b.data)`).
    pub async fn list_pending_blob_uploads(
        &self,
        peer: &str,
    ) -> StoreResult<Vec<PendingBlobUpload>> {
        let rows = sqlx::query(
            "SELECT b.key, length(b.data) AS size \
             FROM blobs b \
             LEFT JOIN peer_blob_sync s ON s.peer = ? AND s.blob_id = b.key \
             WHERE b.deleted_at IS NULL AND s.uploaded_at IS NULL \
             ORDER BY b.key ASC;",
        )
        .bind(peer)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| {
                let key: String = r.try_get("key")?;
                let size: i64 = r.try_get("size")?;
                let size = usize::try_from(size).map_err(|_| {
                    StoreError::InvalidBinary(format!("blob `{key}` has invalid length {size}"))
                })?;
                Ok(PendingBlobUpload { key, size })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blob_count_and_stats_on_read_only_handles() {
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!("affine-store-blob-stats-{nonce:x}"));
        std::fs::create_dir(&dir).unwrap();
        let timestamp = "2000-01-01 00:00:00";
        let cases = [
            ("empty", &[][..], 0, Some(0), false),
            (
                "positive",
                &[(7i64, timestamp, None)][..],
                1,
                Some(7),
                false,
            ),
            (
                "deleted",
                &[(7, timestamp, None), (21, timestamp, Some(timestamp))][..],
                1,
                Some(7),
                false,
            ),
            (
                "non-positive",
                &[
                    (7, timestamp, None),
                    (-4, timestamp, None),
                    (0, timestamp, None),
                ][..],
                3,
                Some(7),
                false,
            ),
            (
                "invalid-timestamp",
                &[(7, "invalid timestamp", None)][..],
                1,
                Some(7),
                true,
            ),
            (
                "sum-above-i64-max",
                &[
                    (i64::MAX, timestamp, None),
                    (1, timestamp, None),
                    (-4, timestamp, None),
                    (0, timestamp, None),
                    (9, timestamp, Some(timestamp)),
                ][..],
                4,
                Some((i64::MAX as u64) + 1),
                false,
            ),
            (
                "sum-above-u64-max",
                &[
                    (i64::MAX, timestamp, None),
                    (i64::MAX, timestamp, None),
                    (2, timestamp, None),
                ][..],
                3,
                None,
                false,
            ),
        ];
        for (name, rows, count, total_bytes, invalid_timestamp) in cases {
            let path = dir.join(format!("{name}.db"));
            let writer = SqliteDocStorage::open_single_file(&path).await.unwrap();
            for (key, &(size, created_at, deleted_at)) in rows.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO blobs (key, data, mime, size, created_at, deleted_at) \
                     VALUES (?, x'', 'image/png', ?, ?, ?)",
                )
                .bind(key.to_string())
                .bind(size)
                .bind(created_at)
                .bind(deleted_at)
                .execute(&writer.pool)
                .await
                .unwrap();
            }
            writer.close().await;

            let path = path.to_string_lossy();
            let readers = [
                SqliteDocStorage::open_read_only(path.as_ref()),
                SqliteDocStorage::open_backup_immutable(path.as_ref()).unwrap(),
            ];
            for reader in readers {
                assert_eq!(reader.count_blobs().await.unwrap(), count, "{name}");
                let stats = reader.get_blob_stats().await;
                if let Some(total_bytes) = total_bytes {
                    assert_eq!(stats.unwrap(), BlobStats { count, total_bytes }, "{name}");
                } else {
                    assert!(matches!(
                        stats,
                        Err(StoreError::Sqlx(sqlx::Error::InvalidArgument(message)))
                            if message == "total blob size exceeds u64::MAX"
                    ));
                }
                if invalid_timestamp {
                    assert!(matches!(
                        reader.list_blobs().await,
                        Err(StoreError::Sqlx(sqlx::Error::ColumnDecode { index, .. }))
                            if index.contains("created_at")
                    ));
                }
                reader.close().await;
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn blob_crud_soft_delete_release_and_peer_sync_clock() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();

        storage
            .set_blob(SetBlob {
                key: "k1".into(),
                data: vec![10, 20, 30],
                mime: "image/png".into(),
            })
            .await
            .unwrap();
        storage
            .set_blob(SetBlob {
                key: "k2".into(),
                data: vec![40, 50],
                mime: "text/plain".into(),
            })
            .await
            .unwrap();

        assert_eq!(storage.list_blobs().await.unwrap().len(), 2);
        let mut active_sizes = storage.list_active_blob_sizes().await.unwrap();
        active_sizes.sort();
        assert_eq!(
            active_sizes,
            vec![("k1".to_string(), 3), ("k2".to_string(), 2)]
        );
        storage.delete_blob("k1", false, 1_000).await.unwrap();
        assert!(storage.get_blob("k1").await.unwrap().is_none());
        assert_eq!(storage.list_blobs().await.unwrap().len(), 1);
        assert_eq!(
            storage.list_active_blob_sizes().await.unwrap(),
            vec![("k2".to_string(), 2)]
        );
        storage.release_blobs().await.unwrap();

        let ts = millis_to_naive_utc(5_000);
        storage
            .set_blob_uploaded_at("cloud", "k2", Some(ts))
            .await
            .unwrap();
        assert_eq!(
            storage.get_blob_uploaded_at("cloud", "k2").await.unwrap(),
            Some(ts)
        );
        storage
            .set_blob_uploaded_at("cloud", "k2", None)
            .await
            .unwrap();
        assert_eq!(
            storage.get_blob_uploaded_at("cloud", "k2").await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn has_active_blob_tracks_missing_active_soft_deleted_and_revived_states() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();

        assert!(!storage.has_active_blob("missing").await.unwrap());

        let payload = vec![0x5au8; 2 * 1024 * 1024];
        storage
            .set_blob(SetBlob {
                key: "k-large".into(),
                data: payload,
                mime: "application/octet-stream".into(),
            })
            .await
            .unwrap();
        assert!(storage.has_active_blob("k-large").await.unwrap());

        storage.delete_blob("k-large", false, 1_000).await.unwrap();
        assert!(!storage.has_active_blob("k-large").await.unwrap());

        storage
            .set_blob(SetBlob {
                key: "k-large".into(),
                data: vec![1, 2, 3],
                mime: "application/octet-stream".into(),
            })
            .await
            .unwrap();
        assert!(storage.has_active_blob("k-large").await.unwrap());

        storage.delete_blob("k-large", true, 2_000).await.unwrap();
        assert!(!storage.has_active_blob("k-large").await.unwrap());
    }

    #[tokio::test]
    async fn set_blob_for_peer_rolls_back_revival_when_peer_sync_write_fails() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();

        let payload = vec![0x3cu8; 64 * 1024];
        storage
            .set_blob_for_peer(
                "cloud",
                SetBlob {
                    key: "k-revive".into(),
                    data: payload.clone(),
                    mime: "application/octet-stream".into(),
                },
            )
            .await
            .unwrap();
        storage
            .set_blob_uploaded_at("cloud", "k-revive", Some(millis_to_naive_utc(1_000)))
            .await
            .unwrap();
        storage.delete_blob("k-revive", false, 1_100).await.unwrap();

        sqlx::query(
            "CREATE TRIGGER fail_peer_sync_insert BEFORE INSERT ON peer_blob_sync \
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER fail_peer_sync_update BEFORE UPDATE ON peer_blob_sync \
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .execute(&storage.pool)
        .await
        .unwrap();

        assert!(
            storage
                .set_blob_for_peer(
                    "cloud",
                    SetBlob {
                        key: "k-revive".into(),
                        data: payload.clone(),
                        mime: "application/octet-stream".into(),
                    },
                )
                .await
                .is_err()
        );
        // The rollback must leave the blob soft-deleted so the retry still resets uploaded_at.
        assert!(!storage.has_active_blob("k-revive").await.unwrap());

        sqlx::query("DROP TRIGGER fail_peer_sync_insert;")
            .execute(&storage.pool)
            .await
            .unwrap();
        sqlx::query("DROP TRIGGER fail_peer_sync_update;")
            .execute(&storage.pool)
            .await
            .unwrap();

        storage
            .set_blob_for_peer(
                "cloud",
                SetBlob {
                    key: "k-revive".into(),
                    data: payload.clone(),
                    mime: "application/octet-stream".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            storage.get_blob("k-revive").await.unwrap().unwrap().data,
            payload
        );
        let pending = storage.list_pending_blob_uploads("cloud").await.unwrap();
        assert_eq!(
            pending.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            ["k-revive"]
        );
    }

    async fn dump_blob_tables(storage: &SqliteDocStorage) -> Vec<String> {
        let mut dump: Vec<String> = sqlx::query_scalar(
            "SELECT quote(key) || '|' || quote(data) || '|' || quote(mime) || '|' || \
               quote(size) || '|' || quote(deleted_at) || '|' || \
               CASE WHEN created_at < '2001' THEN quote(created_at) ELSE 'default' END \
             FROM blobs ORDER BY rowid",
        )
        .fetch_all(&storage.pool)
        .await
        .unwrap();
        dump.extend(
            sqlx::query_scalar::<_, String>(
                "SELECT quote(peer) || '|' || quote(blob_id) || '|' || quote(uploaded_at) \
                 FROM peer_blob_sync ORDER BY rowid",
            )
            .fetch_all(&storage.pool)
            .await
            .unwrap(),
        );
        dump
    }

    fn blob(key: &str, payload: u8) -> SetBlob {
        SetBlob {
            key: key.to_string(),
            data: vec![payload; 1 + payload as usize % 5],
            mime: format!("mime/{payload}"),
        }
    }

    /// Seed active, pending, unsynced and soft-deleted blobs with fixed `created_at` values.
    async fn seed_blob_states(storage: &SqliteDocStorage, peer: &str) {
        for (key, payload) in [
            ("uploaded", 1),
            ("pending", 2),
            ("unsynced", 3),
            ("deleted", 4),
        ] {
            storage.set_blob(blob(key, payload)).await.unwrap();
        }
        let uploaded = Some(millis_to_naive_utc(5_000));
        for (sync_peer, key, at) in [
            (peer, "uploaded", uploaded),
            (peer, "pending", None),
            (peer, "deleted", uploaded),
            ("other", "pending", uploaded),
        ] {
            storage
                .set_blob_uploaded_at(sync_peer, key, at)
                .await
                .unwrap();
        }
        storage.delete_blob("deleted", false, 6_000).await.unwrap();
        sqlx::query("UPDATE blobs SET created_at = '2000-01-01 00:00:00'")
            .execute(&storage.pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn set_blobs_batches_match_one_call_per_item_for_all_blob_states() {
        let mut full: Vec<SetBlob> = [
            ("fresh", 10),
            ("uploaded", 11),
            ("pending", 12),
            ("unsynced", 13),
            ("deleted", 14),
            ("fresh", 15),
            ("uploaded", 16),
            ("deleted", 17),
            ("pending", 18),
        ]
        .into_iter()
        .map(|(key, payload)| blob(key, payload))
        .collect();
        full.extend((0..501).map(|i| blob(&format!("bulk-{i:03}"), i as u8)));
        full.extend([
            blob("bulk-000", 200),
            blob("uploaded", 201),
            blob("bulk-450", 202),
        ]);
        let batches = [Vec::new(), full[..1].to_vec(), full[1..2].to_vec(), full];
        for peer in [None, Some("cloud"), Some(" cloud "), Some("  "), Some("")] {
            for batch in &batches {
                let mut dumps = Vec::new();
                for batched in [false, true] {
                    let storage = SqliteDocStorage::new(":memory:");
                    storage.connect().await.unwrap();
                    seed_blob_states(&storage, peer.unwrap_or("cloud")).await;
                    let blobs = batch.clone();
                    match (peer, batched) {
                        (None, true) => storage.set_blobs_batch(blobs).await.unwrap(),
                        (Some(peer), true) => {
                            storage.set_blobs_for_peer_batch(peer, blobs).await.unwrap()
                        }
                        (None, false) => {
                            for blob in blobs {
                                storage.set_blob(blob).await.unwrap();
                            }
                        }
                        (Some(peer), false) => {
                            for blob in blobs {
                                storage.set_blob_for_peer(peer, blob).await.unwrap();
                            }
                        }
                    }
                    dumps.push(dump_blob_tables(&storage).await);
                    storage.close().await;
                }
                assert_eq!(dumps[0], dumps[1], "{peer:?} with {} blobs", batch.len());
            }
        }
    }

    #[tokio::test]
    async fn get_blobs_batch_matches_one_call_per_item_on_read_only_handles() {
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!("affine-store-blobs-batch-{nonce:x}"));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("storage.db");
        let writer = SqliteDocStorage::open_single_file(&path).await.unwrap();
        let mut blobs: Vec<SetBlob> = (0..501)
            .map(|i| blob(&format!("bulk-{i:03}"), i as u8))
            .collect();
        blobs.push(blob("deleted", 1));
        writer.set_blobs_batch(blobs).await.unwrap();
        writer.delete_blob("deleted", false, 1_000).await.unwrap();
        writer.close().await;

        let mut keys: Vec<String> = ["bulk-007", "missing", "deleted", "bulk-007"]
            .map(String::from)
            .to_vec();
        keys.extend((0..501).rev().map(|i| format!("bulk-{i:03}")));
        let readers = [
            SqliteDocStorage::open_read_only(path.to_string_lossy().into_owned()),
            SqliteDocStorage::open_backup_immutable(path.to_string_lossy().into_owned()).unwrap(),
        ];
        for reader in &readers {
            for keys in [&keys[..0], &keys[..1], &keys[1..2], &keys[..4], &keys[..]] {
                let mut expected = BTreeMap::new();
                for key in keys {
                    if let Some(blob) = reader.get_blob(key).await.unwrap() {
                        expected.insert(key.clone(), blob);
                    }
                }
                let batch = reader.get_blobs_batch(keys).await.unwrap();
                assert_eq!(batch, expected, "{} keys", keys.len());
            }
            assert_eq!(reader.get_blobs_batch(&keys).await.unwrap().len(), 501);
            reader.close().await;
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn get_blobs_batch_bounded_filters_oversized_in_sql_and_respects_total_cap() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        storage
            .set_blobs_batch(vec![
                SetBlob {
                    key: "small-1".into(),
                    data: vec![1u8; 40],
                    mime: "application/octet-stream".into(),
                },
                SetBlob {
                    key: "huge".into(),
                    data: vec![2u8; 200],
                    mime: "application/octet-stream".into(),
                },
                SetBlob {
                    key: "small-2".into(),
                    data: vec![3u8; 50],
                    mime: "application/octet-stream".into(),
                },
                SetBlob {
                    key: "small-3".into(),
                    data: vec![4u8; 50],
                    mime: "application/octet-stream".into(),
                },
            ])
            .await
            .unwrap();

        let keys = vec![
            "small-1".into(),
            "huge".into(),
            "small-2".into(),
            "small-3".into(),
            "small-1".into(),
        ];
        // Single cap 100 excludes `huge` in SQL; total cap 100 fits small-1 (40) + small-2 (50).
        let bounded = storage
            .get_blobs_batch_bounded(&keys, 100, 100)
            .await
            .unwrap();
        assert_eq!(bounded.len(), 2);
        assert!(bounded.contains_key("small-1"));
        assert!(bounded.contains_key("small-2"));
        assert!(!bounded.contains_key("huge"));
        assert!(!bounded.contains_key("small-3"));
        storage.close().await;
    }

    #[tokio::test]
    async fn list_blobs_orders_by_created_at_desc_then_key_asc() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        storage
            .set_blobs_batch(vec![
                blob("c", 1),
                blob("b", 2),
                blob("a", 3),
                blob("newer", 4),
            ])
            .await
            .unwrap();
        sqlx::query(
            "UPDATE blobs SET created_at = '2026-01-01 00:00:01' WHERE key IN ('c', 'b', 'a')",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE blobs SET created_at = '2026-01-01 00:00:02' WHERE key = 'newer'")
            .execute(&storage.pool)
            .await
            .unwrap();

        let keys: Vec<String> = storage
            .list_blobs()
            .await
            .unwrap()
            .into_iter()
            .map(|b| b.key)
            .collect();
        assert_eq!(keys, vec!["newer", "a", "b", "c"]);
        storage.close().await;
    }
}

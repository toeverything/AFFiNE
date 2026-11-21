use chrono::NaiveDateTime;
use sqlx::Row;

use super::{
    BlobRecord, ListedBlob, PendingBlobUpload, SetBlob, SqliteDocStorage, millis_to_naive_utc,
};
use crate::error::{StoreError, StoreResult};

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

        row.map(|r| {
            Ok(BlobRecord {
                key: r.try_get("key")?,
                data: r.try_get("data")?,
                mime: r.try_get("mime")?,
                size: r.try_get("size")?,
                created_at: r.try_get("created_at")?,
            })
        })
        .transpose()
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
                    Some(r) => r
                        .try_get::<Option<NaiveDateTime>, _>("uploaded_at")?
                        .is_some(),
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

    /// List all non-deleted blobs ordered by `created_at DESC`.
    pub async fn list_blobs(&self) -> StoreResult<Vec<ListedBlob>> {
        let rows = sqlx::query(
            "SELECT key, size, mime, created_at FROM blobs \
             WHERE deleted_at IS NULL ORDER BY created_at DESC;",
        )
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| {
                Ok(ListedBlob {
                    key: r.try_get("key")?,
                    size: r.try_get("size")?,
                    mime: r.try_get("mime")?,
                    created_at: r.try_get("created_at")?,
                })
            })
            .collect()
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
            Some(r) => Ok(r.try_get("uploaded_at")?),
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
        storage.delete_blob("k1", false, 1_000).await.unwrap();
        assert!(storage.get_blob("k1").await.unwrap().is_none());
        assert_eq!(storage.list_blobs().await.unwrap().len(), 1);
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
}

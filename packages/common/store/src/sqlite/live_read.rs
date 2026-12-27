//! Reads of one page beside the writer of a live database.

use sqlx::{
    Row as _, Sqlite,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};

use super::{
    DocRecord,
    doc::{LOCAL_DELETED_DOC_PEER, PENDING_REMOTE_DELETE_PEER},
    storage::SqliteDocStorage,
};
use crate::error::StoreResult;

pub(super) async fn is_tombstoned_on_tx(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    doc_id: &str,
) -> StoreResult<bool> {
    Ok(sqlx::query(
        "SELECT EXISTS(SELECT 1 FROM peer_clocks WHERE doc_id = $1 AND peer IN ($2, $3))",
    )
    .bind(doc_id)
    .bind(PENDING_REMOTE_DELETE_PEER)
    .bind(LOCAL_DELETED_DOC_PEER)
    .fetch_one(&mut **tx)
    .await?
    .try_get(0)?)
}

impl SqliteDocStorage {
    /// Open one long-lived read-only connection for page opens beside the writer of a live
    /// database. `PRAGMA query_only` rejects every write, and the page cache holds at most
    /// `cache_kib` KiB. The caller closes the storage before it closes, replaces, or copies the
    /// database file.
    pub fn open_live_reader(
        path: impl Into<String>,
        busy_timeout: std::time::Duration,
        cache_kib: u32,
    ) -> Self {
        let path = path.into();
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .immutable(false)
            .create_if_missing(false)
            .busy_timeout(busy_timeout)
            .pragma("query_only", "ON")
            .pragma("cache_size", format!("-{cache_kib}"));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_lazy_with(options);
        Self {
            pool,
            path,
            read_only: true,
        }
    }

    /// Read `doc_id` as [`Self::get_doc_readonly`] does, or `None` when the same read
    /// transaction holds a delete tombstone of the document.
    pub async fn get_live_doc_readonly(&self, doc_id: &str) -> StoreResult<Option<DocRecord>> {
        let mut read_tx = self.pool.begin().await?;
        if is_tombstoned_on_tx(&mut read_tx, doc_id).await? {
            return Ok(None);
        }
        let (snapshot, updates, _) = Self::read_doc_parts_on_tx(&mut read_tx, doc_id).await?;
        read_tx.commit().await?;
        Self::merged_record(doc_id, snapshot, updates)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use y_octo::DocOptions;

    use super::*;

    fn text_updates() -> (Vec<u8>, Vec<u8>) {
        let doc = DocOptions::from_identity(1, "doc".into()).build();
        let mut text = doc.get_or_create_text("content").unwrap();
        text.insert(0, "hello").unwrap();
        let first = doc.encode_update_v1().unwrap();
        let state = doc.get_state_vector();
        text.insert(5, " world").unwrap();
        (first, doc.encode_state_as_update_v1(&state).unwrap())
    }

    async fn text(reader: &SqliteDocStorage, doc_id: &str) -> Option<String> {
        let record = reader.get_live_doc_readonly(doc_id).await.unwrap()?;
        let mut doc = DocOptions::from_identity(2, "doc".into()).build();
        doc.apply_update_from_binary_v1(&record.bin).unwrap();
        Some(doc.get_or_create_text("content").unwrap().to_string())
    }

    #[tokio::test]
    async fn live_reader_sees_whole_commits_across_locks_compaction_and_checkpoints() {
        let dir = std::env::temp_dir().join(format!("affine-live-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ws.db").to_string_lossy().into_owned();
        let writer = SqliteDocStorage::new(&path);
        writer.connect().await.unwrap();
        let (first, second) = text_updates();
        writer.push_update("doc", &first, 1_000).await.unwrap();

        let reader = SqliteDocStorage::open_live_reader(&path, Duration::from_millis(500), 1_000);
        assert_eq!(text(&reader, "doc").await.as_deref(), Some("hello"));
        assert!(
            sqlx::query("DELETE FROM updates")
                .execute(&reader.pool)
                .await
                .is_err(),
            "the reader never writes"
        );

        let mut open_write = writer.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
        sqlx::query("DELETE FROM updates")
            .execute(&mut *open_write)
            .await
            .unwrap();
        assert_eq!(
            text(&reader, "doc").await.as_deref(),
            Some("hello"),
            "an open write changes no read"
        );
        open_write.rollback().await.unwrap();

        writer.push_update("doc", &second, 2_000).await.unwrap();
        let mut snapshot = reader.pool.begin().await.unwrap();
        assert!(!is_tombstoned_on_tx(&mut snapshot, "doc").await.unwrap());
        writer.get_doc("doc").await.unwrap();
        assert!(writer.get_doc_updates("doc").await.unwrap().is_empty());
        let (stored, updates, _) = SqliteDocStorage::read_doc_parts_on_tx(&mut snapshot, "doc")
            .await
            .unwrap();
        assert!(stored.is_none(), "the compaction came after the snapshot");
        assert_eq!(updates.len(), 2);
        snapshot.commit().await.unwrap();
        assert_eq!(text(&reader, "doc").await.as_deref(), Some("hello world"));

        writer.checkpoint().await.unwrap();
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&writer.pool)
            .await
            .unwrap();
        let wal = std::fs::metadata(format!("{path}-wal")).map_or(0, |meta| meta.len());
        assert_eq!(wal, 0, "an idle reader does not keep the WAL");
        assert_eq!(text(&reader, "doc").await.as_deref(), Some("hello world"));

        writer
            .apply_session_mutations_atomic(
                &["doc".to_owned()],
                &[],
                &[],
                &[],
                &[],
                None,
                None,
                3_000,
            )
            .await
            .unwrap();
        writer.push_update("doc", &first, 4_000).await.unwrap();
        assert_eq!(text(&reader, "doc").await, None);
        assert_eq!(text(&reader, "absent").await, None);
        reader.close().await;
        writer.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }
}

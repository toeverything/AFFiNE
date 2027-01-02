//! Schema checks for SQLite files selected for workspace import.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::NaiveDateTime;
use sqlx::Row;

use super::{DocRecord, SqliteDocStorage, merge_updates};
use crate::error::{StoreError, StoreResult};

const V2_REQUIRED: &[(&str, &[&str])] = &[
    ("meta", &["space_id"]),
    ("snapshots", &["doc_id", "data", "created_at", "updated_at"]),
    ("updates", &["doc_id", "created_at", "data"]),
    ("clocks", &["doc_id", "timestamp"]),
    (
        "blobs",
        &["key", "data", "mime", "size", "created_at", "deleted_at"],
    ),
    (
        "peer_clocks",
        &[
            "peer",
            "doc_id",
            "remote_clock",
            "pulled_remote_clock",
            "pushed_clock",
        ],
    ),
];

const V2_OPTIONAL: &[(&str, &[&str])] = &[
    ("peer_blob_sync", &["peer", "blob_id", "uploaded_at"]),
    ("idx_snapshots", &["index_name", "data", "created_at"]),
    (
        "indexer_sync",
        &["doc_id", "indexed_clock", "indexer_version"],
    ),
    (
        "_sqlx_migrations",
        &[
            "version",
            "description",
            "installed_on",
            "success",
            "checksum",
            "execution_time",
        ],
    ),
];

const INVENTORY_COLUMNS: &[&str] = &[
    "inventory_kind",
    "lifecycle",
    "lifecycle_changed_at",
    "pending_create",
    "inventory_ready",
    "cache_token",
];

const V1_REQUIRED: &[(&str, &[&str])] = &[
    ("updates", &["id", "timestamp", "data", "doc_id"]),
    ("blobs", &["key", "data", "timestamp"]),
    ("version_info", &["version", "timestamp"]),
    ("server_clock", &["key", "data", "timestamp"]),
    ("sync_metadata", &["key", "data", "timestamp"]),
];

impl SqliteDocStorage {
    /// Verify that a workspace file has the frozen v2 schema and only allowed objects.
    pub async fn validate_workspace_import_v2(&self) -> StoreResult<bool> {
        self.matches_import_schema(
            V2_REQUIRED,
            V2_OPTIONAL,
            &[
                ("peer_clocks_doc_id", "peer_clocks", "doc_id"),
                ("peer_blob_sync_peer", "peer_blob_sync", "peer"),
            ],
            Some("peer_clocks_doc_id"),
        )
        .await
    }

    /// Verify that a workspace file has the original v1 schema and only allowed objects.
    pub async fn validate_workspace_import_v1(&self) -> StoreResult<bool> {
        self.matches_import_schema(
            V1_REQUIRED,
            &[],
            &[("idx_doc_id", "updates", "doc_id")],
            None,
        )
        .await
    }

    async fn matches_import_schema(
        &self,
        required: &[(&str, &[&str])],
        optional: &[(&str, &[&str])],
        indexes: &[(&str, &str, &str)],
        required_index: Option<&str>,
    ) -> StoreResult<bool> {
        let mut conn = self.pool.acquire().await?;
        let objects: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT type, name, tbl_name FROM sqlite_schema
             WHERE NOT (type = 'index' AND sql IS NULL)
               AND name NOT IN ('sqlite_sequence', 'sqlite_stat1', 'sqlite_stat4')",
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut tables = BTreeSet::new();
        let mut seen_indexes = BTreeSet::new();
        for (kind, name, table) in objects {
            match kind.as_str() {
                "table" => {
                    let Some((_, expected)) =
                        required.iter().chain(optional).find(|(t, _)| *t == name)
                    else {
                        return Ok(false);
                    };
                    let normal: Option<String> = sqlx::query_scalar(
                        "SELECT type FROM pragma_table_list WHERE schema = 'main' AND name = ?",
                    )
                    .bind(&name)
                    .fetch_optional(&mut *conn)
                    .await?;
                    if normal.as_deref() != Some("table") {
                        return Ok(false);
                    }
                    let columns: Vec<(String, i64)> =
                        sqlx::query_as("SELECT name, hidden FROM pragma_table_xinfo(?)")
                            .bind(&name)
                            .fetch_all(&mut *conn)
                            .await?;
                    if columns.iter().any(|(_, hidden)| *hidden != 0) {
                        return Ok(false);
                    }
                    let columns: BTreeSet<_> =
                        columns.iter().map(|(name, _)| name.as_str()).collect();
                    let expected: BTreeSet<_> = expected.iter().copied().collect();
                    if columns != expected
                        && !(name == "peer_clocks"
                            && columns
                                == expected
                                    .union(&INVENTORY_COLUMNS.iter().copied().collect())
                                    .copied()
                                    .collect())
                    {
                        return Ok(false);
                    }
                    tables.insert(name);
                }
                "index" => {
                    let Some((_, _, expected)) =
                        indexes.iter().find(|(i, t, _)| *i == name && *t == table)
                    else {
                        return Ok(false);
                    };
                    let flags: Option<(i64, i64)> = sqlx::query_as(
                        "SELECT \"unique\", partial FROM pragma_index_list(?) WHERE name = ?",
                    )
                    .bind(&table)
                    .bind(&name)
                    .fetch_optional(&mut *conn)
                    .await?;
                    if flags != Some((0, 0)) {
                        return Ok(false);
                    }
                    let columns: Vec<Option<String>> =
                        sqlx::query_scalar("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                            .bind(&name)
                            .fetch_all(&mut *conn)
                            .await?;
                    if columns.len() != 1 || columns[0].as_deref() != Some(*expected) {
                        return Ok(false);
                    }
                    seen_indexes.insert(name);
                }
                _ => return Ok(false),
            }
        }
        Ok(required.iter().all(|(table, _)| tables.contains(*table))
            && required_index.is_none_or(|index| seen_indexes.contains(index)))
    }

    /// Write a validated v1 workspace to a new v2 file. The v1 root has a NULL document ID.
    pub async fn convert_workspace_import_v1(&self, path: &Path, root: &str) -> StoreResult<()> {
        let mut source = self.pool.begin().await?;
        let raw_rows = sqlx::query("SELECT doc_id, data, timestamp FROM updates ORDER BY id")
            .fetch_all(&mut *source)
            .await?;
        let mut updates = BTreeMap::<Option<String>, (NaiveDateTime, Vec<Vec<u8>>)>::new();
        for row in raw_rows {
            let id: Option<String> = row.try_get(0)?;
            let bytes: Vec<u8> = row.try_get(1)?;
            let timestamp = super::decode_opt_sqlite_timestamp(&row, 2)?.unwrap_or_default();
            let (latest, frames) = updates.entry(id).or_insert_with(|| (timestamp, Vec::new()));
            *latest = (*latest).max(timestamp);
            frames.push(bytes);
        }
        if !updates.contains_key(&None) || updates.contains_key(&Some(root.to_owned())) {
            return Err(StoreError::RootMetaNotInitialized);
        }
        std::fs::File::create_new(path).map_err(sqlx::Error::Io)?;
        let result = async {
            let dest = Self::open_single_file(path).await?;
            let written = async {
                dest.set_space_id(root).await?;
                for (id, (timestamp, frames)) in updates {
                    let refs: Vec<_> = frames.iter().map(Vec::as_slice).collect();
                    dest.set_doc_snapshot(&DocRecord {
                        doc_id: id.unwrap_or_else(|| root.to_owned()),
                        bin: merge_updates(&refs)?,
                        timestamp,
                    })
                    .await?;
                }
                let blob_rows = sqlx::query("SELECT key, data, timestamp FROM blobs")
                    .fetch_all(&mut *source)
                    .await?;
                let mut txn = dest.pool.begin().await?;
                for row in blob_rows {
                    let key: String = row.try_get(0)?;
                    let data: Vec<u8> = row.try_get(1)?;
                    let timestamp =
                        super::decode_opt_sqlite_timestamp(&row, 2)?.unwrap_or_default();
                    sqlx::query(
                        "INSERT INTO blobs (key, size, data, mime, created_at)
                         VALUES (?, ?, ?, 'application/octet-stream', ?)",
                    )
                    .bind(key)
                    .bind(data.len() as i64)
                    .bind(data)
                    .bind(timestamp)
                    .execute(&mut *txn)
                    .await?;
                }
                txn.commit().await?;
                Ok(())
            }
            .await;
            dest.close().await;
            written
        }
        .await;
        if result.is_err() {
            let _ = std::fs::remove_file(path);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn workspace_import_rejects_modified_indexes() {
        for clause in [
            "CREATE UNIQUE INDEX peer_clocks_doc_id ON peer_clocks (doc_id)",
            "CREATE INDEX peer_clocks_doc_id ON peer_clocks (doc_id) WHERE doc_id <> ''",
        ] {
            let db = SqliteDocStorage::new(":memory:");
            db.connect().await.unwrap();
            assert!(db.validate_workspace_import_v2().await.unwrap());
            sqlx::query("DROP INDEX peer_clocks_doc_id")
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(clause))
                .execute(&db.pool)
                .await
                .unwrap();
            assert!(
                !db.validate_workspace_import_v2().await.unwrap(),
                "{clause}"
            );
            db.close().await;
        }
    }
}

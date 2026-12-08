use std::{collections::BTreeSet, path::Path};

use sqlx::{
    Pool, Row,
    migrate::MigrateDatabase,
    sqlite::{
        Sqlite, SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous,
    },
};

use super::migrations::{get_migrator, try_repair_migration_3_checksum};
use crate::error::StoreResult;

/// Independent SQLite connection holding an active `BEGIN IMMEDIATE` write lock on a file-backed
/// workspace database (used for deterministic write-contention and cancellation verification).
pub struct SqliteImmediateWriteLock {
    conn: Option<sqlx::SqliteConnection>,
}

impl SqliteImmediateWriteLock {
    /// Roll back and close the write-locked connection.
    pub async fn release(mut self) -> StoreResult<()> {
        if let Some(mut conn) = self.conn.take() {
            use sqlx::Connection as _;
            let _ = sqlx::query("ROLLBACK;").execute(&mut conn).await;
            let _ = conn.close().await;
        }
        Ok(())
    }
}

/// Macro-free SQLite workspace storage engine compatible with 0.27.4 / 0.27.5 in-place databases.
pub struct SqliteDocStorage {
    pub(super) pool: Pool<Sqlite>,
    path: String,
    pub(super) read_only: bool,
}

impl SqliteDocStorage {
    fn writable_options(path: &str) -> SqliteConnectOptions {
        SqliteConnectOptions::new()
            .filename(path)
            .foreign_keys(true)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(std::time::Duration::from_millis(5_000))
    }

    /// Prepare a lazy SQLite connection pool configured with WAL, `synchronous = FULL`,
    /// and `foreign_keys = ON`.
    pub fn new(path: impl Into<String>) -> Self {
        let path = path.into();
        let base_options = Self::writable_options(&path);

        if path == ":memory:" {
            let pool = SqlitePoolOptions::new()
                .min_connections(1)
                .max_connections(1)
                .idle_timeout(None)
                .max_lifetime(None)
                .connect_lazy_with(base_options);
            Self {
                pool,
                path,
                read_only: false,
            }
        } else {
            let pool = SqlitePoolOptions::new()
                .max_connections(4)
                .connect_lazy_with(base_options.journal_mode(SqliteJournalMode::Wal));
            Self {
                pool,
                path,
                read_only: false,
            }
        }
    }

    /// Open a database with one connection and a rollback journal for archive staging.
    pub async fn open_single_file(path: &Path) -> StoreResult<Self> {
        let path = path.to_string_lossy().into_owned();
        let options = Self::writable_options(&path)
            .journal_mode(SqliteJournalMode::Delete)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let storage = Self {
            pool,
            path,
            read_only: false,
        };
        if let Err(err) = storage.initialize().await {
            storage.close().await;
            return Err(err);
        }
        Ok(storage)
    }

    /// Open an existing SQLite database in read-only mode (`read_only(true)`, `immutable(false)`,
    /// `create_if_missing(false)`): performs zero migrations and zero compaction writeback while
    /// preserving standard SHM/WAL visibility so subsequent commits from concurrent writers remain
    /// immediately observable. For standalone static `.affine` backup archives where zero `-wal` /
    /// `-shm` sidecar creation is required, call [`Self::open_backup_immutable`] explicitly.
    pub fn open_read_only(path: impl Into<String>) -> Self {
        Self::open_read_only_with_busy_timeout(path, std::time::Duration::from_millis(5_000))
    }

    /// Open an existing SQLite database in read-only mode with an explicit `busy_timeout`.
    pub fn open_read_only_with_busy_timeout(
        path: impl Into<String>,
        busy_timeout: std::time::Duration,
    ) -> Self {
        let raw_path = path.into();
        let path = if raw_path == ":memory:" {
            raw_path
        } else {
            std::fs::canonicalize(&raw_path)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(raw_path)
        };
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .immutable(false)
            .create_if_missing(false)
            .busy_timeout(busy_timeout);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(options);
        Self {
            pool,
            path,
            read_only: true,
        }
    }

    /// Open a standalone static `.affine` / `.db` backup archive with `immutable(true)` and zero
    /// `-wal` / `-shm` sidecar creation. Rejects active databases that currently have a `-wal` or
    /// `-shm` sidecar on disk so live writers are never bypassed.
    pub fn open_backup_immutable(path: impl Into<String>) -> StoreResult<Self> {
        let raw_path = path.into();
        if raw_path == ":memory:" {
            return Err(crate::error::StoreError::InvalidPath(
                "cannot open :memory: as immutable backup".into(),
            ));
        }
        let path = std::fs::canonicalize(&raw_path)
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|e| crate::error::StoreError::InvalidPath(format!("{raw_path}: {e}")))?;
        let wal_absent = matches!(
            std::fs::metadata(format!("{path}-wal")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        );
        let shm_absent = matches!(
            std::fs::metadata(format!("{path}-shm")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        );
        if !wal_absent || !shm_absent {
            return Err(crate::error::StoreError::InvalidPath(format!(
                "refusing immutable open while WAL/SHM sidecar exists for {path}"
            )));
        }
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .immutable(true)
            .create_if_missing(false)
            .busy_timeout(std::time::Duration::from_millis(5_000));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(options);
        Ok(Self {
            pool,
            path,
            read_only: true,
        })
    }

    /// Return whether this storage handle was opened in strict read-only mode.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Return the underlying database path string.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Create the database if missing and apply the frozen 5-step migrations,
    /// repairing the historical migration #3 trailing-space checksum if needed.
    pub async fn connect(&self) -> StoreResult<()> {
        if self.path != ":memory:" && !Sqlite::database_exists(&self.path).await? {
            Sqlite::create_database(&self.path).await?;
        }
        self.initialize().await
    }

    async fn initialize(&self) -> StoreResult<()> {
        self.migrate().await?;
        if !self.is_read_only() {
            self.cleanup_retired_search_objects().await?;
        }
        Ok(())
    }

    async fn cleanup_retired_search_objects(&self) -> StoreResult<()> {
        if self.is_read_only() {
            return Ok(());
        }
        let has_retired: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name GLOB 'affine_search_*')",
        )
        .fetch_one(&self.pool)
        .await?;
        if !has_retired {
            return Ok(());
        }

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::raw_sql(
            "DROP TRIGGER IF EXISTS affine_search_insert;
             DROP TRIGGER IF EXISTS affine_search_delete;
             DROP INDEX IF EXISTS affine_search_blocks_doc;
             DROP TABLE IF EXISTS affine_search_fts;
             DROP TABLE IF EXISTS affine_search_blocks;
             DROP TABLE IF EXISTS affine_search_clock;",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn migrate(&self) -> StoreResult<()> {
        let migrator = get_migrator();
        if let Err(err) = migrator.run(&self.pool).await {
            if matches!(err, sqlx::migrate::MigrateError::VersionMismatch(3))
                && try_repair_migration_3_checksum(&self.pool, &migrator).await?
            {
                migrator.run(&self.pool).await?;
            } else {
                return Err(err.into());
            }
        }
        Ok(())
    }

    /// Close the connection pool cleanly.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Return whether the connection pool has been closed.
    pub fn is_closed(&self) -> bool {
        self.pool.is_closed()
    }

    /// Flush the WAL journal into the main database file (`FULL` mode).
    pub async fn checkpoint(&self) -> StoreResult<()> {
        sqlx::query("PRAGMA wal_checkpoint(FULL);")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Perform a non-blocking `PASSIVE` WAL checkpoint, returning `(busy, log, checkpointed)`.
    pub async fn checkpoint_passive(&self) -> StoreResult<(i64, i64, i64)> {
        let row = sqlx::query("PRAGMA wal_checkpoint(PASSIVE);")
            .fetch_one(&self.pool)
            .await?;
        Ok((row.try_get(0)?, row.try_get(1)?, row.try_get(2)?))
    }

    /// Export a compacted copy of the database to `target_path`.
    pub async fn vacuum_into(&self, target_path: &str) -> StoreResult<()> {
        sqlx::query("VACUUM INTO ?;")
            .bind(target_path)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Verify that all required v2/v5 tables exist on the connected database.
    pub async fn validate_required_tables(&self) -> StoreResult<bool> {
        let rows = sqlx::query("SELECT name FROM sqlite_schema WHERE type = 'table'")
            .fetch_all(&self.pool)
            .await?;
        let mut names = BTreeSet::new();
        for row in rows {
            let name: String = row.try_get("name")?;
            names.insert(name);
        }
        let required = [
            "meta",
            "snapshots",
            "updates",
            "clocks",
            "blobs",
            "peer_clocks",
            "peer_blob_sync",
            "idx_snapshots",
            "indexer_sync",
        ];
        Ok(required.iter().all(|table| names.contains(*table)))
    }

    /// Open an independent SQLite connection to [`Self::path`] and acquire a `BEGIN IMMEDIATE`
    /// write lock so concurrent writers block until [`SqliteImmediateWriteLock::release`] runs.
    pub async fn acquire_immediate_write_lock(&self) -> StoreResult<SqliteImmediateWriteLock> {
        use sqlx::Connection as _;
        if self.path == ":memory:" {
            return Err(crate::error::StoreError::InvalidPath(
                "cannot acquire external file write lock on :memory: database".into(),
            ));
        }
        let opts = SqliteConnectOptions::new()
            .filename(&self.path)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(std::time::Duration::from_millis(5_000));
        let mut conn = sqlx::SqliteConnection::connect_with(&opts).await?;
        sqlx::query("BEGIN IMMEDIATE;").execute(&mut conn).await?;
        Ok(SqliteImmediateWriteLock { conn: Some(conn) })
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use sqlx::{
        AssertSqlSafe, SqlSafeStr,
        migrate::{Migration, Migrator},
    };

    use super::*;
    use crate::{
        directory::{CreateDocId, CreateDocRequest, DocMode, WorkspaceDirectory},
        sqlite::{SetBlob, millis_to_naive_utc},
        workspace_db::{PageIdSource, WorkspaceDb, WorkspaceDbTableName},
    };

    #[tokio::test]
    async fn single_file_storage_closes_without_wal_or_shm_and_preserves_writes() {
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!("affine-store-single-file-{nonce:x}"));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("storage.db");
        let storage = SqliteDocStorage::open_single_file(&path).await.unwrap();
        storage.set_space_id("archived-workspace").await.unwrap();

        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&storage.pool)
            .await
            .unwrap();
        assert_eq!(journal_mode, "delete");
        storage.close().await;
        assert_eq!(storage.pool.size(), 0);
        for name in ["storage.db-wal", "storage.db-shm"] {
            assert!(!dir.join(name).try_exists().unwrap(), "{name}");
        }

        let archive = SqliteDocStorage::open_backup_immutable(storage.path()).unwrap();
        assert_eq!(
            archive.get_space_id().await.unwrap().as_deref(),
            Some("archived-workspace")
        );
        archive.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn upgrades_0274_db_with_legacy_migration_3_checksum_and_preserves_data() {
        let temp_path = std::env::temp_dir().join(format!(
            "affine-store-upgrade-test-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(format!("{}-wal", temp_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", temp_path.display()));

        let path_str = temp_path.to_string_lossy().to_string();
        let storage = SqliteDocStorage::new(&path_str);
        Sqlite::create_database(&path_str).await.unwrap();

        // Simulate 0.27.4: only 4 migrations applied, and migration #3 had a trailing space.
        let full_migrator = get_migrator();
        let mut legacy_migrations = full_migrator.migrations.to_vec();
        let mig3 = legacy_migrations[2].clone();
        legacy_migrations[2] = Migration::new(
            mig3.version,
            mig3.description.clone(),
            mig3.migration_type,
            AssertSqlSafe(format!("{} ", mig3.sql.as_str())).into_sql_str(),
            mig3.no_tx,
        );
        legacy_migrations.truncate(4);
        let legacy_migrator = Migrator {
            migrations: Cow::Owned(legacy_migrations),
            ..Migrator::DEFAULT
        };
        legacy_migrator.run(&storage.pool).await.unwrap();

        storage.set_space_id("ws-0274").await.unwrap();
        let doc_ts = storage
            .push_update("doc-legacy", [0u8, 0u8], 1_700_000_000_000)
            .await
            .unwrap();
        storage
            .set_blob(SetBlob {
                key: "blob-1".to_string(),
                data: vec![1, 2, 3, 4],
                mime: "application/octet-stream".to_string(),
            })
            .await
            .unwrap();
        storage
            .set_peer_remote_clock(
                "cloud",
                "doc-legacy",
                millis_to_naive_utc(1_700_000_000_500),
            )
            .await
            .unwrap();
        storage.close().await;

        let ro_legacy = SqliteDocStorage::open_read_only(&path_str);
        assert!(
            ro_legacy
                .list_pending_remote_delete_tombstones()
                .await
                .unwrap()
                .is_empty(),
            "read-only open of pre-v5 0.27.4 database must return empty tombstones without error"
        );
        ro_legacy.close().await;

        let upgraded = SqliteDocStorage::new(&path_str);
        upgraded.connect().await.unwrap();
        assert!(upgraded.validate_required_tables().await.unwrap());

        let journal: String = sqlx::query("PRAGMA journal_mode;")
            .fetch_one(&upgraded.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(journal.to_ascii_lowercase(), "wal");
        let fk: i64 = sqlx::query("PRAGMA foreign_keys;")
            .fetch_one(&upgraded.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(fk, 1);
        let sync_mode: i64 = sqlx::query("PRAGMA synchronous;")
            .fetch_one(&upgraded.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(sync_mode, 2);

        let max_version: i64 = sqlx::query("SELECT MAX(version) FROM _sqlx_migrations")
            .fetch_one(&upgraded.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(max_version, 5);

        let rec = upgraded.get_doc("doc-legacy").await.unwrap().unwrap();
        assert_eq!(rec.timestamp, doc_ts);
        let blob = upgraded.get_blob("blob-1").await.unwrap().unwrap();
        assert_eq!(blob.data, vec![1, 2, 3, 4]);
        let clock = upgraded
            .get_peer_remote_clock("cloud", "doc-legacy")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(clock.timestamp, millis_to_naive_utc(1_700_000_000_500));

        upgraded.checkpoint().await.unwrap();
        upgraded.close().await;

        let reopened = SqliteDocStorage::new(&path_str);
        reopened.connect().await.unwrap();
        assert!(reopened.get_doc("doc-legacy").await.unwrap().is_some());
        reopened.close().await;

        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(format!("{}-wal", temp_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", temp_path.display()));
    }

    #[tokio::test]
    async fn deterministic_op_id_and_atomic_batch_persist_edgeless_across_restart() {
        let storage = SqliteDocStorage::new(":memory:");
        storage.connect().await.unwrap();
        storage.set_space_id("ws-idem").await.unwrap();

        let mut db = WorkspaceDb::new("ws-idem", "u1", 1);
        db.initialize_meta().unwrap();
        let mut dir = WorkspaceDirectory::new(db);
        let created = dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-1").unwrap(),
                title: "Spec".into(),
                mode: DocMode::Edgeless,
                now_ms: 1_000,
            })
            .unwrap();
        assert!(created.created_new);
        let original_page_id = created.doc_id.clone();

        // Atomically commit ws-idem initialize_meta, ws-idem create_page, and db$docProperties in one SQLite tx.
        let batch = dir.drain_pending_updates();
        let committed = storage
            .push_updates_batch(&batch, Some("cloud"), 1_000)
            .await
            .unwrap();
        assert_eq!(committed.len(), 3);

        // Reload fresh WorkspaceDb + db$docProperties from SQLite: Edgeless mode & idempotency hold.
        let loaded_rec = storage.get_doc("ws-idem").await.unwrap().unwrap();
        let loaded_props = storage.get_doc("db$docProperties").await.unwrap().unwrap();
        let reloaded_db = WorkspaceDb::from_root_update_v1(
            "ws-idem",
            "u1",
            2,
            &loaded_rec.bin,
            &[(WorkspaceDbTableName::DocProperties, &loaded_props.bin)],
        )
        .unwrap();
        let sv_before = reloaded_db.root().encode_state_vector_v1().unwrap();
        let mut reloaded_dir = WorkspaceDirectory::new(reloaded_db);
        assert_eq!(
            reloaded_dir
                .get_doc(&original_page_id)
                .unwrap()
                .unwrap()
                .mode,
            DocMode::Edgeless
        );

        let retry = reloaded_dir
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-1").unwrap(),
                title: "Spec".into(),
                mode: DocMode::Edgeless,
                now_ms: 2_000,
            })
            .unwrap();
        assert!(!retry.created_new);
        assert_eq!(retry.doc_id, original_page_id);
        assert!(reloaded_dir.drain_pending_updates().is_empty());
        assert_eq!(reloaded_dir.db().root().list_pages().unwrap().len(), 1);
        assert_eq!(
            reloaded_dir.db().root().encode_state_vector_v1().unwrap(),
            sv_before
        );

        // Even after trashing the page and reloading, retrying op-1 must still be idempotent.
        reloaded_dir.trash_doc(&original_page_id, 2_500).unwrap();
        let trashed_bytes = reloaded_dir.db().root().encode_update_v1().unwrap();
        let mut after_trash =
            WorkspaceDb::from_root_update_v1("ws-idem", "u1", 3, &trashed_bytes, &[]).unwrap();
        let retry_trashed = after_trash
            .create_page(PageIdSource::DerivedFromOp("op-1"), "Spec", 3_000)
            .unwrap();
        assert!(!retry_trashed.created_new);
        assert_eq!(retry_trashed.page_id, original_page_id.as_str());
        assert!(retry_trashed.update.is_none());
        assert!(after_trash.drain_pending_updates().is_empty());
        assert_eq!(after_trash.root().list_pages().unwrap().len(), 1);

        // Ensure raw encoded Yjs bytes never contain "createOpId" and idx_snapshots stayed untouched.
        assert!(
            !loaded_rec
                .bin
                .windows("createOpId".len())
                .any(|w| w == b"createOpId"),
            "shared Yjs root bytes must not contain createOpId"
        );
        let idx_count: i64 = sqlx::query("SELECT COUNT(*) FROM idx_snapshots")
            .fetch_one(&storage.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(idx_count, 0);
    }

    #[tokio::test]
    async fn interleaved_connections_and_uncheckpointed_wal_recovery() {
        let temp_path = std::env::temp_dir().join(format!(
            "affine-store-wal-recovery-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(format!("{}-wal", temp_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", temp_path.display()));

        let path_str = temp_path.to_string_lossy().to_string();
        let writer_a = SqliteDocStorage::new(&path_str);
        writer_a.connect().await.unwrap();
        let writer_b = SqliteDocStorage::new(&path_str);
        writer_b.connect().await.unwrap();

        writer_a
            .push_update("shared-doc", [0u8, 0u8], 1_000)
            .await
            .unwrap();
        writer_b
            .set_blob(SetBlob {
                key: "shared-blob".into(),
                data: vec![7, 8, 9],
                mime: "application/octet-stream".into(),
            })
            .await
            .unwrap();
        assert!(writer_a.get_blob("shared-blob").await.unwrap().is_some());
        assert!(writer_b.get_doc("shared-doc").await.unwrap().is_some());

        drop(writer_a);
        drop(writer_b);

        let recovered = SqliteDocStorage::new(&path_str);
        recovered.connect().await.unwrap();
        assert!(recovered.get_doc("shared-doc").await.unwrap().is_some());
        assert_eq!(
            recovered
                .get_blob("shared-blob")
                .await
                .unwrap()
                .unwrap()
                .data,
            vec![7, 8, 9]
        );
        recovered.close().await;

        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(format!("{}-wal", temp_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", temp_path.display()));
    }

    #[tokio::test]
    async fn push_updates_batch_begin_immediate_avoids_wal_busy_snapshot_under_concurrency() {
        let temp_path =
            std::env::temp_dir().join(format!("affine-store-batch-wal-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(format!("{}-wal", temp_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", temp_path.display()));

        let path_str = temp_path.to_string_lossy().to_string();
        let storage = SqliteDocStorage::new(&path_str);
        storage.connect().await.unwrap();
        storage.set_space_id("ws-conc").await.unwrap();

        let make_non_empty_update = |client_id: u64, key: &str, val: &str| -> Vec<u8> {
            let doc = y_octo::DocOptions::from_identity(client_id, "ws-conc".to_string()).build();
            let mut map = doc.get_or_create_map("m").unwrap();
            map.insert(
                key.to_string(),
                y_octo::Value::Any(y_octo::Any::String(val.to_string())),
            )
            .unwrap();
            doc.encode_update_v1().unwrap()
        };

        for round in 0..8u64 {
            let b1 = vec![
                crate::workspace_db::PendingDocUpdate {
                    doc_id: "ws-conc".into(),
                    update: make_non_empty_update(10 + round * 3, "k1", "v1"),
                },
                crate::workspace_db::PendingDocUpdate {
                    doc_id: "db$docProperties".into(),
                    update: make_non_empty_update(11 + round * 3, "k2", "v2"),
                },
            ];
            let b2 = vec![crate::workspace_db::PendingDocUpdate {
                doc_id: "ws-conc".into(),
                update: make_non_empty_update(12 + round * 3, "k3", "v3"),
            }];
            let single = make_non_empty_update(100 + round, "ks", "vs");
            let base_ms = 10_000 + (round as i64) * 10;

            let (r1, r2, r3) = tokio::join!(
                storage.push_updates_batch(&b1, Some("cloud"), base_ms),
                storage.push_updates_batch(&b2, None, base_ms),
                storage.push_update("ws-conc", single, base_ms),
            );
            assert_eq!(r1.unwrap().len(), 2);
            assert_eq!(r2.unwrap().len(), 1);
            r3.unwrap();
        }

        assert!(storage.get_doc("ws-conc").await.unwrap().is_some());
        assert!(storage.get_doc("db$docProperties").await.unwrap().is_some());
        storage.close().await;

        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(format!("{}-wal", temp_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", temp_path.display()));
    }

    #[tokio::test]
    async fn connect_drops_legacy_search_objects_on_writable_open_without_touching_readonly() {
        let base = std::env::temp_dir().join(format!(
            "affine-store-remove-fts-upgrade-{}",
            std::process::id()
        ));
        let db_path = base.with_extension("db");
        let export_path = base.with_extension("export.db");
        for path in [&db_path, &export_path] {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::remove_file(format!("{}-wal", path.display()));
            let _ = std::fs::remove_file(format!("{}-shm", path.display()));
        }

        let db_str = db_path.to_string_lossy().to_string();
        let export_str = export_path.to_string_lossy().to_string();

        let migrator = get_migrator();
        let expected_migrations: Vec<(i64, Vec<u8>)> = migrator
            .iter()
            .map(|m| (m.version, m.checksum.as_ref().to_vec()))
            .collect();

        async fn assert_migrations_and_clean_schema(
            storage: &SqliteDocStorage,
            expected: &[(i64, Vec<u8>)],
        ) {
            let applied: Vec<(i64, Vec<u8>)> = sqlx::query_as(
                "SELECT version, checksum FROM _sqlx_migrations WHERE success = 1 ORDER BY version",
            )
            .fetch_all(&storage.pool)
            .await
            .unwrap();
            assert_eq!(applied, expected);

            let retired_glob: Vec<String> = sqlx::query_scalar(
                "SELECT name FROM sqlite_schema WHERE name GLOB 'affine_search_*' ORDER BY name",
            )
            .fetch_all(&storage.pool)
            .await
            .unwrap();
            assert!(
                retired_glob.is_empty(),
                "unexpected retired objects: {retired_glob:?}"
            );

            let retired_like: Vec<String> = sqlx::query_scalar(
                "SELECT name FROM sqlite_schema WHERE name LIKE 'affine\\_search\\_%' ESCAPE '\\' ORDER BY name",
            )
            .fetch_all(&storage.pool)
            .await
            .unwrap();
            assert!(
                retired_like.is_empty(),
                "unexpected retired objects: {retired_like:?}"
            );
        }

        let ydoc_bytes = {
            let doc = y_octo::DocOptions::from_identity(7, "ws-upgrade".to_string()).build();
            let mut map = doc.get_or_create_map("meta").unwrap();
            map.insert(
                "title".to_string(),
                y_octo::Value::Any(y_octo::Any::String("Preserved Note".to_string())),
            )
            .unwrap();
            doc.encode_update_v1().unwrap()
        };

        // 1. Fresh DB: 5 frozen migrations and 0 affine_search_* objects.
        let fresh = SqliteDocStorage::new(&db_str);
        fresh.connect().await.unwrap();
        fresh.set_space_id("ws-upgrade").await.unwrap();
        assert_migrations_and_clean_schema(&fresh, &expected_migrations).await;

        // 2. Seed legacy P3-D3 FTS5 schema, historical token, and real YDoc snapshot.
        sqlx::raw_sql(
            "CREATE TABLE affine_search_clock (
                doc_id TEXT PRIMARY KEY NOT NULL,
                indexed_clock TIMESTAMP NOT NULL
             );
             CREATE TABLE affine_search_blocks (
                rowid INTEGER PRIMARY KEY,
                doc_id TEXT NOT NULL,
                block_id TEXT NOT NULL,
                tokenized_text TEXT NOT NULL
             );
             CREATE INDEX affine_search_blocks_doc ON affine_search_blocks (doc_id);
             CREATE VIRTUAL TABLE affine_search_fts USING fts5(
                tokenized_text, content = 'affine_search_blocks', content_rowid = 'rowid'
             );
             CREATE TRIGGER affine_search_insert AFTER INSERT ON affine_search_blocks
             BEGIN
                INSERT INTO affine_search_fts (rowid, tokenized_text)
                VALUES (new.rowid, new.tokenized_text);
             END;
             CREATE TRIGGER affine_search_delete AFTER DELETE ON affine_search_blocks
             BEGIN
                INSERT INTO affine_search_fts (affine_search_fts, rowid, tokenized_text)
                VALUES ('delete', old.rowid, old.tokenized_text);
             END;",
        )
        .execute(&fresh.pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO affine_search_blocks (doc_id, block_id, tokenized_text) VALUES ('doc-1', 'blk-1', 'retiredtoken')",
        )
        .execute(&fresh.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO affine_search_clock (doc_id, indexed_clock) VALUES ('doc-1', CURRENT_TIMESTAMP)",
        )
        .execute(&fresh.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO snapshots (doc_id, data, updated_at) VALUES ('doc-1', ?, CURRENT_TIMESTAMP)",
        )
        .bind(&ydoc_bytes)
        .execute(&fresh.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO clocks (doc_id, timestamp) VALUES ('doc-1', CURRENT_TIMESTAMP)")
            .execute(&fresh.pool)
            .await
            .unwrap();

        let seeded_objects: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema WHERE name GLOB 'affine_search_*' ORDER BY name",
        )
        .fetch_all(&fresh.pool)
        .await
        .unwrap();
        assert_eq!(
            seeded_objects,
            [
                "affine_search_blocks",
                "affine_search_blocks_doc",
                "affine_search_clock",
                "affine_search_delete",
                "affine_search_fts",
                "affine_search_fts_config",
                "affine_search_fts_data",
                "affine_search_fts_docsize",
                "affine_search_fts_idx",
                "affine_search_insert",
            ]
        );
        fresh.close().await;

        // 3. Immutable & read-only open must perform zero writes and leave the legacy DB byte-identical.
        let legacy_file_bytes = std::fs::read(&db_path).unwrap();
        let immutable = SqliteDocStorage::open_backup_immutable(&db_str).unwrap();
        assert!(immutable.is_read_only());
        let immutable_objects: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema WHERE name GLOB 'affine_search_*' ORDER BY name",
        )
        .fetch_all(&immutable.pool)
        .await
        .unwrap();
        assert_eq!(immutable_objects, seeded_objects);
        let stale_hits: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM affine_search_fts WHERE affine_search_fts MATCH 'retiredtoken'",
        )
        .fetch_one(&immutable.pool)
        .await
        .unwrap();
        assert_eq!(stale_hits, 1);
        assert_eq!(
            immutable.get_doc("doc-1").await.unwrap().unwrap().bin,
            ydoc_bytes
        );
        immutable.close().await;

        let readonly = SqliteDocStorage::open_read_only(&db_str);
        assert!(readonly.is_read_only());
        assert_eq!(
            readonly.get_doc("doc-1").await.unwrap().unwrap().bin,
            ydoc_bytes
        );
        readonly.close().await;
        assert_eq!(std::fs::read(&db_path).unwrap(), legacy_file_bytes);

        // 4. Writable connect() twice consecutively: removes all 10 affine_search_* objects idempotently.
        for _ in 0..2 {
            let reopened = SqliteDocStorage::new(&db_str);
            reopened.connect().await.unwrap();
            assert_migrations_and_clean_schema(&reopened, &expected_migrations).await;
            assert_eq!(
                reopened.get_doc("doc-1").await.unwrap().unwrap().bin,
                ydoc_bytes
            );
            reopened.close().await;
        }

        // 5. Export via vacuum_into and open immutable: zero affine_search_* objects and exact YDoc bytes.
        let exporter = SqliteDocStorage::new(&db_str);
        exporter.connect().await.unwrap();
        exporter.vacuum_into(&export_str).await.unwrap();
        exporter.close().await;

        let exported = SqliteDocStorage::open_backup_immutable(&export_str).unwrap();
        assert_migrations_and_clean_schema(&exported, &expected_migrations).await;
        assert_eq!(
            exported.get_doc("doc-1").await.unwrap().unwrap().bin,
            ydoc_bytes
        );
        exported.close().await;

        for path in [&db_path, &export_path] {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::remove_file(format!("{}-wal", path.display()));
            let _ = std::fs::remove_file(format!("{}-shm", path.display()));
        }
    }
}

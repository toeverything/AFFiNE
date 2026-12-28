use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Duration, Utc};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

const DELETE_BATCH_BUDGET: StdDuration = StdDuration::from_millis(200);

use super::{
  RuntimeBlobCleanupResult, RuntimeError, RuntimeResult, StorageOperation, StorageRuntime,
  doc_blob_refs::{
    CHECKPOINT_KIND, DOC_BLOB_SOURCES_META_SQL, PARSER_VERSION, SOURCE_FINGERPRINT_SQL, retained_doc_ids,
  },
  napi_error,
};

#[derive(FromRow)]
struct BlobRow {
  workspace_id: String,
  key: String,
  size: i32,
  reservation_id: Option<Uuid>,
  deleted_at: Option<DateTime<Utc>>,
}

async fn checkpoint_completed(connection: &mut PgConnection, kind: &str, scope: &str) -> RuntimeResult<bool> {
  sqlx::query_scalar::<_, bool>(
    "SELECT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints WHERE kind = $1 AND scope = $2 AND status = \
     'completed')",
  )
  .bind(kind)
  .bind(scope)
  .fetch_one(connection)
  .await
  .map_err(|error| RuntimeError::database("Blob cleanup checkpoint check failed", error))
}

async fn projection_is_stale(connection: &mut PgConnection, workspace_id: &str) -> RuntimeResult<bool> {
  let checkpoint = sqlx::query_scalar::<_, serde_json::Value>(
    "SELECT metadata FROM storage_reconciliation_checkpoints WHERE scope=$1 AND kind=$2 AND status='completed'",
  )
  .bind(workspace_id)
  .bind(CHECKPOINT_KIND)
  .fetch_optional(&mut *connection)
  .await
  .map_err(|error| RuntimeError::database("load blob retention checkpoint", error))?;
  let Some(checkpoint) = checkpoint else {
    return Ok(true);
  };
  if checkpoint.get("parserVersion").and_then(serde_json::Value::as_i64) != Some(i64::from(PARSER_VERSION)) {
    return Ok(true);
  }
  let current_doc_ids = retained_doc_ids(connection, workspace_id).await?;
  let query = format!(
    r#"
    WITH sources AS ({DOC_BLOB_SOURCES_META_SQL})
    SELECT EXISTS(
      SELECT ids.doc_id
      FROM unnest($3::text[]) AS ids(doc_id)
      LEFT JOIN sources ON sources.doc_id=ids.doc_id
      LEFT JOIN doc_blob_ref_projections p ON p.workspace_id=$1 AND p.doc_id=ids.doc_id
      GROUP BY ids.doc_id,p.doc_id,p.status,p.parser_version,p.source_fingerprint
      HAVING p.doc_id IS NULL OR p.status <> 'fresh' OR p.parser_version <> $4 OR count(sources.doc_id)=0
        OR split_part(p.source_fingerprint, '|', 1) IS DISTINCT FROM {SOURCE_FINGERPRINT_SQL}
    ) OR EXISTS(
      SELECT 1 FROM doc_blob_ref_projections WHERE workspace_id=$1 AND status <> 'fresh'
    ) OR EXISTS(
      SELECT 1 FROM doc_blob_refs r LEFT JOIN doc_blob_ref_projections p ON p.workspace_id=r.workspace_id AND p.doc_id=r.doc_id
      WHERE r.workspace_id=$1 AND (p.doc_id IS NULL OR p.status <> 'fresh' OR r.status <> 'fresh'
        OR r.parser_version <> p.parser_version OR r.snapshot_updated_at IS DISTINCT FROM p.source_revision)
    )
  "#
  );
  sqlx::query_scalar(&query)
    .bind(workspace_id)
    .bind(None::<&str>)
    .bind(&current_doc_ids)
    .bind(PARSER_VERSION)
    .fetch_one(connection)
    .await
    .map_err(|error| RuntimeError::database("check installed blob source fingerprints", error))
}

async fn has_doc_ref<'a>(
  executor: impl sqlx::Executor<'a, Database = sqlx::Postgres>,
  workspace_id: &str,
  key: &str,
) -> RuntimeResult<bool> {
  sqlx::query_scalar::<_, bool>(
    r#"
    SELECT EXISTS(
      SELECT 1
      FROM doc_blob_refs r
      JOIN doc_blob_ref_projections p
        ON p.workspace_id = r.workspace_id AND p.doc_id = r.doc_id
      WHERE r.workspace_id = $1
        AND r.blob_key = $2
        AND r.status = 'fresh'
        AND p.status = 'fresh'
        AND p.parser_version = $3
        AND r.parser_version = p.parser_version
        AND r.snapshot_updated_at = p.source_revision
    )
    "#,
  )
  .bind(workspace_id)
  .bind(key)
  .bind(PARSER_VERSION)
  .fetch_one(executor)
  .await
  .map_err(|error| RuntimeError::database("Blob cleanup doc ref check failed", error))
}

async fn has_other_ref<'a>(
  executor: impl sqlx::Executor<'a, Database = sqlx::Postgres>,
  workspace_id: &str,
  key: &str,
) -> RuntimeResult<bool> {
  sqlx::query_scalar::<_, bool>(
    r#"
    SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = $1 AND avatar_key = $2)
      OR EXISTS(SELECT 1 FROM ai_transcript_tasks WHERE workspace_id = $1 AND blob_id = $2)
      OR EXISTS(SELECT 1 FROM ai_jobs WHERE workspace_id = $1 AND blob_id = $2)
      OR EXISTS(
        SELECT 1 FROM workspace_artifacts
        WHERE workspace_id = $1
          AND storage_scope = 'blob'
          AND storage_key = concat($1, '/', $2)
          AND status IN ('reserving', 'ready')
      )
    "#,
  )
  .bind(workspace_id)
  .bind(key)
  .fetch_one(executor)
  .await
  .map_err(|error| RuntimeError::database("Blob cleanup protected ref check failed", error))
}

async fn load_cursor(connection: &mut PgConnection, workspace_id: &str) -> RuntimeResult<Option<String>> {
  let row = sqlx::query_as::<_, (String, serde_json::Value)>(
    "SELECT status, cursor FROM storage_reconciliation_checkpoints WHERE kind = 'blob_cleanup' AND scope = $1",
  )
  .bind(workspace_id)
  .fetch_optional(connection)
  .await
  .map_err(|error| RuntimeError::database("Blob cleanup checkpoint load failed", error))?;
  let Some((status, cursor)) = row else {
    return Ok(None);
  };
  if status == "completed" {
    return Ok(None);
  }
  Ok(
    cursor
      .get("lastBlobKey")
      .and_then(|value| value.as_str())
      .map(str::to_string),
  )
}

async fn save_cursor(
  connection: &mut PgConnection,
  workspace_id: &str,
  last_blob_key: Option<&str>,
  completed: bool,
) -> RuntimeResult<()> {
  sqlx::query(
    r#"
    INSERT INTO storage_reconciliation_checkpoints
      (kind, scope, status, cursor, last_key, completed_at)
    VALUES ('blob_cleanup', $1, $2, $3, $4, CASE WHEN $5 THEN CURRENT_TIMESTAMP ELSE NULL END)
    ON CONFLICT (kind, scope) DO UPDATE SET
      status = EXCLUDED.status,
      cursor = EXCLUDED.cursor,
      last_key = EXCLUDED.last_key,
      completed_at = CASE WHEN $5 THEN CURRENT_TIMESTAMP ELSE NULL END,
      updated_at = CURRENT_TIMESTAMP
    "#,
  )
  .bind(workspace_id)
  .bind(if completed { "completed" } else { "running" })
  .bind(serde_json::json!({ "lastBlobKey": last_blob_key }))
  .bind(last_blob_key)
  .bind(completed)
  .execute(connection)
  .await
  .map_err(|error| RuntimeError::database("Blob cleanup checkpoint write failed", error))?;
  Ok(())
}

async fn load_denied(connection: &mut PgConnection, workspace_id: &str, limit: i64) -> RuntimeResult<Vec<BlobRow>> {
  sqlx::query_as::<_, BlobRow>(
    r#"
    SELECT workspace_id, key, size, reservation_id, deleted_at
    FROM blobs
    WHERE workspace_id = $1 AND status = 'completed' AND deleted_at IS NOT NULL
      AND EXISTS (SELECT 1 FROM runtime_states WHERE purpose='blob_gc_tombstone' AND token_hash=$1 || '/' || blobs.key)
    ORDER BY deleted_at, key
    LIMIT $2
    "#,
  )
  .bind(workspace_id)
  .bind(limit)
  .fetch_all(connection)
  .await
  .map_err(|error| RuntimeError::database("Blob cleanup denied row load failed", error))
}

async fn load_live(
  connection: &mut PgConnection,
  workspace_id: &str,
  after_key: Option<&str>,
  limit: i64,
) -> RuntimeResult<Vec<BlobRow>> {
  sqlx::query_as::<_, BlobRow>(
    r#"
    SELECT b.workspace_id, b.key, b.size, b.reservation_id, b.deleted_at
    FROM blobs b
    WHERE b.workspace_id = $1
      AND b.status = 'completed'
      AND b.deleted_at IS NULL
      AND ($2::text IS NULL OR b.key > $2)
      AND NOT EXISTS (
        SELECT 1
        FROM doc_blob_refs r
        JOIN doc_blob_ref_projections p
          ON p.workspace_id = r.workspace_id AND p.doc_id = r.doc_id
        WHERE r.workspace_id = b.workspace_id
          AND r.blob_key = b.key
          AND r.status = 'fresh'
          AND p.status = 'fresh'
          AND p.parser_version = $4
          AND r.parser_version = p.parser_version
          AND r.snapshot_updated_at = p.source_revision
      )
      AND NOT EXISTS (
        SELECT 1
        FROM workspaces w
        WHERE w.id = b.workspace_id
          AND w.avatar_key = b.key
      )
    ORDER BY b.key
    LIMIT $3
    "#,
  )
  .bind(workspace_id)
  .bind(after_key)
  .bind(limit)
  .bind(PARSER_VERSION)
  .fetch_all(connection)
  .await
  .map_err(|error| RuntimeError::database("Blob cleanup live row load failed", error))
}

#[napi_derive::napi]
impl StorageRuntime {
  #[napi]
  pub async fn cleanup_unreferenced_workspace_blobs(
    &self,
    workspace_id: String,
    grace_period_days: i64,
    limit: i64,
  ) -> napi::Result<RuntimeBlobCleanupResult> {
    if limit <= 0 {
      return Err(napi_error("blob cleanup limit must be positive"));
    }
    if grace_period_days < 0 {
      return Err(napi_error("blob cleanup grace period must be non-negative"));
    }
    let pool = self.pool().await?;
    let mut result = RuntimeBlobCleanupResult {
      scanned_blobs: 0,
      deleted_objects: 0,
      deleted_metadata: 0,
      protected_by_doc_refs: 0,
      protected_by_metadata: 0,
      protected_by_other_refs: 0,
      failed: 0,
      next_cursor: None,
      workspace_ids: Vec::new(),
    };
    let mut connection = pool
      .acquire()
      .await
      .map_err(|error| RuntimeError::database("load blob cleanup candidates", error))?;
    let cursor = load_cursor(&mut connection, &workspace_id).await?;
    let denied = load_denied(&mut connection, &workspace_id, limit).await?;
    let recovering = !denied.is_empty();
    let rows = if recovering {
      denied
    } else {
      load_live(&mut connection, &workspace_id, cursor.as_deref(), limit).await?
    };
    drop(connection);
    let has_more = recovering || rows.len() == limit as usize;
    let minimum_modified = Utc::now() - Duration::days(grace_period_days);
    let mut offset = 0;
    while offset < rows.len() {
      let mut operation = StorageOperation::acquire(&pool, &workspace_id, None).await?;
      let started = Instant::now();
      if !checkpoint_completed(operation.connection(), "blob_metadata_backfill", &workspace_id).await?
        || projection_is_stale(operation.connection(), &workspace_id).await?
      {
        result.protected_by_metadata += (rows.len() - offset) as i64;
        operation.release().await?;
        return Ok(result);
      }
      while offset < rows.len() {
        let row = &rows[offset];
        // Candidate enumeration precedes this lock. An upload or another pass
        // may have replaced the ledger row while the workspace was unlocked.
        let unchanged: bool = sqlx::query_scalar(
          "SELECT EXISTS(SELECT 1 FROM blobs WHERE workspace_id=$1 AND key=$2 AND status='completed' AND size=$3 AND \
           reservation_id IS NOT DISTINCT FROM $4 AND deleted_at IS NOT DISTINCT FROM $5
           AND (deleted_at IS NULL OR EXISTS (SELECT 1 FROM runtime_states
             WHERE purpose='blob_gc_tombstone' AND token_hash=$1 || '/' || $2)))",
        )
        .bind(&row.workspace_id)
        .bind(&row.key)
        .bind(row.size)
        .bind(row.reservation_id)
        .bind(row.deleted_at)
        .fetch_one(operation.connection())
        .await
        .map_err(|error| RuntimeError::database("recheck blob cleanup candidate", error))?;
        result.scanned_blobs += 1;
        if unchanged
          && self
            .cleanup_blob_row(operation.connection(), row, minimum_modified, &mut result)
            .await
            .is_err()
        {
          result.failed += 1;
        }
        offset += 1;
        // Yield only after the object request settles; cancellation does not
        // prove that a remote DELETE stopped executing.
        if started.elapsed() >= DELETE_BATCH_BUDGET {
          break;
        }
      }
      if !recovering {
        let last_key = rows[offset - 1].key.as_str();
        result.next_cursor = if offset < rows.len() || has_more {
          Some(last_key.to_string())
        } else {
          None
        };
        save_cursor(
          operation.connection(),
          &workspace_id,
          Some(last_key),
          result.next_cursor.is_none(),
        )
        .await?;
      }
      operation.release().await?;
      if offset < rows.len() {
        // Writers acquire the shared lock by polling every 25ms. Leave a
        // polling window instead of immediately reclaiming the exclusive lock.
        tokio::time::sleep(StdDuration::from_millis(50)).await;
      }
    }
    if recovering {
      result.next_cursor = cursor;
    } else if rows.is_empty() {
      let mut connection = pool
        .acquire()
        .await
        .map_err(|error| RuntimeError::database("complete blob cleanup scan", error))?;
      save_cursor(&mut connection, &workspace_id, cursor.as_deref(), true).await?;
    }
    Ok(result)
  }
}

impl StorageRuntime {
  async fn cleanup_blob_row(
    &self,
    connection: &mut PgConnection,
    row: &BlobRow,
    minimum_modified: DateTime<Utc>,
    result: &mut RuntimeBlobCleanupResult,
  ) -> RuntimeResult<()> {
    let object_key = format!("{}/{}", row.workspace_id, row.key);
    let doc_ref = has_doc_ref(&mut *connection, &row.workspace_id, &row.key).await?;
    let other_ref = has_other_ref(&mut *connection, &row.workspace_id, &row.key).await?;
    if doc_ref || other_ref {
      if row.deleted_at.is_some() && self.object_storage_head(object_key.clone()).await?.is_some() {
        sqlx::query(
          "WITH restored AS (
             UPDATE blobs SET deleted_at=NULL WHERE workspace_id=$1 AND key=$2 AND reservation_id IS NOT DISTINCT FROM \
           $3
               AND deleted_at IS NOT NULL RETURNING key
           )
           DELETE FROM runtime_states WHERE purpose='blob_gc_tombstone' AND token_hash=$1 || '/' || $2
             AND EXISTS (SELECT 1 FROM restored)",
        )
        .bind(&row.workspace_id)
        .bind(&row.key)
        .bind(row.reservation_id)
        .execute(&mut *connection)
        .await
        .map_err(|error| RuntimeError::database("restore referenced blob cleanup row", error))?;
      }
      if doc_ref {
        result.protected_by_doc_refs += 1;
      }
      if other_ref {
        result.protected_by_other_refs += 1;
      }
      return Ok(());
    }
    let metadata = self.object_storage_head(object_key.clone()).await?;
    if row.deleted_at.is_none() {
      let Some(metadata) = metadata.as_ref() else {
        result.protected_by_metadata += 1;
        return Ok(());
      };
      let modified = DateTime::<Utc>::from_timestamp_millis(metadata.last_modified_ms)
        .ok_or_else(|| RuntimeError::invalid_state("blob cleanup object last modified is invalid"))?;
      if metadata.content_length != i64::from(row.size) || modified > minimum_modified {
        result.protected_by_metadata += 1;
        return Ok(());
      }
      let denied = sqlx::query_scalar::<_, bool>(
        "WITH denied AS (
           UPDATE blobs SET deleted_at=clock_timestamp(),reservation_expires_at=NULL
           WHERE workspace_id=$1 AND key=$2 AND status='completed' AND deleted_at IS NULL
             AND reservation_id IS NOT DISTINCT FROM $3 RETURNING workspace_id,key
         ), tombstone AS (
           INSERT INTO runtime_states (purpose,token_hash,lookup_key,payload,expires_at)
           SELECT 'blob_gc_tombstone',workspace_id || '/' || key,workspace_id,'{}'::jsonb,'9999-12-31T00:00:00Z'
           FROM denied ON CONFLICT(purpose,token_hash) DO NOTHING
         ) SELECT true FROM denied",
      )
      .bind(&row.workspace_id)
      .bind(&row.key)
      .bind(row.reservation_id)
      .fetch_optional(&mut *connection)
      .await
      .map_err(|error| RuntimeError::database("deny unreferenced blob", error))?
      .unwrap_or(false);
      if !denied {
        return Ok(());
      }
    }
    if metadata.is_some() {
      let locator = super::ObjectLocator::new(super::StorageScope::Blob, super::ObjectKey::new(object_key)?);
      self.object_storage()?.delete(&locator).await?;
      result.deleted_objects += 1;
    }
    let deleted = sqlx::query_scalar::<_, i64>(
      "WITH removed AS (
         DELETE FROM blobs WHERE workspace_id=$1 AND key=$2 AND status='completed' AND deleted_at IS NOT NULL
           AND reservation_id IS NOT DISTINCT FROM $3 RETURNING key
       ), cleared AS (
         DELETE FROM runtime_states WHERE purpose='blob_gc_tombstone' AND token_hash=$1 || '/' || $2
           AND EXISTS (SELECT 1 FROM removed)
       ) SELECT count(*) FROM removed",
    )
    .bind(&row.workspace_id)
    .bind(&row.key)
    .bind(row.reservation_id)
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| RuntimeError::database("delete unreferenced blob ledger", error))?;
    result.deleted_metadata += deleted;
    if deleted > 0 && !result.workspace_ids.iter().any(|id| id == &row.workspace_id) {
      result.workspace_ids.push(row.workspace_id.clone());
    }
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
  };

  use anyhow::{Context, Result as AnyResult};
  use napi::bindgen_prelude::Buffer;
  use sqlx::{PgPool, postgres::PgPoolOptions};
  use tempfile::TempDir;
  use tokio::sync::Mutex;
  use uuid::Uuid;
  use y_octo::Doc;

  use super::*;
  use crate::runtime::{
    config::ServerConfig,
    migrations::{EMBEDDING_TEST_LOCK, migrate_runtime_tables},
    object_storage::{FsStorageConfig, ObjectStorageService, StorageBackendConfig},
    storage_runtime::StorageRuntimeConfig,
  };

  struct BlobCleanupFixture {
    runtime: StorageRuntime,
    pool: PgPool,
    object_root: TempDir,
    workspace_id: String,
    doc_id: String,
    blob_key: String,
  }

  fn attachment_doc(blob_key: Option<&str>) -> Vec<u8> {
    encode_attachment_doc(&Doc::default(), blob_key)
  }

  fn encode_attachment_doc(doc: &Doc, blob_key: Option<&str>) -> Vec<u8> {
    let mut blocks = doc.get_or_create_map("blocks").expect("blocks root should build");
    let mut attachment = doc.create_map().expect("attachment should build");
    attachment
      .insert("sys:flavour".to_string(), "affine:attachment")
      .expect("attachment flavour should insert");
    if let Some(blob_key) = blob_key {
      attachment
        .insert("prop:sourceId".to_string(), blob_key)
        .expect("attachment source should insert");
    }
    blocks
      .insert("attachment".to_string(), attachment)
      .expect("attachment should insert");
    doc.encode_update_v1().expect("blob cleanup fixture should encode")
  }

  async fn blob_cleanup_fixture(with_ref: bool) -> AnyResult<BlobCleanupFixture> {
    let database_url =
      std::env::var("DATABASE_URL").context("DATABASE_URL is required for ignored blob cleanup integration tests")?;
    let pool = PgPoolOptions::new()
      .max_connections(5)
      .connect(&database_url)
      .await
      .context("connect postgres for blob cleanup tests")?;
    migrate_runtime_tables(&pool)
      .await
      .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    let object_root = tempfile::tempdir()?;
    let config_dir = tempfile::tempdir()?;
    let config_path = config_dir.path().join("config.json");
    std::fs::write(&config_path, r#"{"deployment":{"type":"cloud"}}"#)?;
    let runtime = StorageRuntime {
      config: RwLock::new(StorageRuntimeConfig {
        database_url,
        object_storage: ObjectStorageService {
          backends: HashMap::from([(
            "blob".to_string(),
            StorageBackendConfig::Fs(FsStorageConfig {
              provider: "fs".to_string(),
              root: object_root.path().to_string_lossy().to_string(),
              bucket: "blob-cleanup-test".to_string(),
            }),
          )]),
        },
      }),
      server_config: Arc::new(ServerConfig::open(&config_path, None)?),
      pool: Arc::new(Mutex::new(Some(pool.clone()))),
    };
    let suffix = Uuid::new_v4().simple().to_string();
    let workspace_id = format!("blob-cleanup-ws-{suffix}");
    let doc_id = format!("blob-cleanup-doc-{suffix}");
    let blob_key = "live-blob".to_string();
    sqlx::query("INSERT INTO workspaces (id, created_at) VALUES ($1, CURRENT_TIMESTAMP)")
      .bind(&workspace_id)
      .execute(&pool)
      .await?;
    let root = vec![0_u8, 0];
    let doc = if with_ref {
      vec![
        2, 4, 2, 0, 39, 1, 6, 98, 108, 111, 99, 107, 115, 5, 105, 109, 97, 103, 101, 1, 40, 0, 2, 0, 6, 115, 121, 115,
        58, 105, 100, 1, 119, 5, 105, 109, 97, 103, 101, 40, 0, 2, 0, 11, 115, 121, 115, 58, 102, 108, 97, 118, 111,
        117, 114, 1, 119, 12, 97, 102, 102, 105, 110, 101, 58, 105, 109, 97, 103, 101, 40, 0, 2, 0, 13, 112, 114, 111,
        112, 58, 115, 111, 117, 114, 99, 101, 73, 100, 1, 119, 9, 108, 105, 118, 101, 45, 98, 108, 111, 98, 1, 1, 0,
        33, 1, 6, 98, 108, 111, 99, 107, 115, 5, 105, 109, 97, 103, 101, 1, 1, 1, 1, 0, 1,
      ]
    } else {
      attachment_doc(None)
    };
    sqlx::query(
      "INSERT INTO snapshots (workspace_id, guid, blob, updated_at) VALUES ($1, $1, $2, CURRENT_TIMESTAMP), ($1, $3, \
       $4, CURRENT_TIMESTAMP)",
    )
    .bind(&workspace_id)
    .bind(root)
    .bind(&doc_id)
    .bind(doc)
    .execute(&pool)
    .await?;
    sqlx::query(
      "INSERT INTO blobs (workspace_id, key, size, mime, status, created_at) VALUES ($1, $2, 10, \
       'application/octet-stream', 'completed', CURRENT_TIMESTAMP)",
    )
    .bind(&workspace_id)
    .bind(&blob_key)
    .execute(&pool)
    .await?;
    runtime
      .put_object(
        "blob".to_string(),
        format!("{workspace_id}/{blob_key}"),
        Buffer::from(b"attachment".to_vec()),
        None,
      )
      .await
      .map_err(|err| anyhow::anyhow!(err.to_string()))?;

    Ok(BlobCleanupFixture {
      runtime,
      pool,
      object_root,
      workspace_id,
      doc_id,
      blob_key,
    })
  }

  async fn add_history(fixture: &BlobCleanupFixture, index: i64, blob: &[u8]) -> AnyResult<()> {
    sqlx::query(
      "INSERT INTO snapshot_histories(workspace_id,guid,timestamp,expired_at,blob)
       VALUES($1,$2,to_timestamp($3::double precision),CURRENT_TIMESTAMP + interval '1 day',$4)",
    )
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .bind(index)
    .bind(blob)
    .execute(&fixture.pool)
    .await?;
    Ok(())
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a migrated PostgreSQL database"]
  async fn blob_cleanup_reads_only_new_retained_histories() -> AnyResult<()> {
    use super::super::doc_blob_refs::rebuild_doc_blob_refs_inner;

    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let fixture = blob_cleanup_fixture(true).await?;
    let pool = &fixture.pool;
    let workspace = &fixture.workspace_id;
    let doc = &fixture.doc_id;
    let rebuild = || rebuild_doc_blob_refs_inner(pool, workspace, doc, None);
    for (index, key) in ["past-first", "past-second"].into_iter().enumerate() {
      add_history(&fixture, index as i64 + 1, &attachment_doc(Some(key))).await?;
    }
    assert_eq!(rebuild().await?.history_rows_read, 2);
    assert_eq!(rebuild().await?.history_rows_read, 0);
    for (offset, max_age, history_created, history_rows) in [(1, 0, false, 0), (2, 3600, true, 1)] {
      sqlx::query(
        "INSERT INTO updates(workspace_id,guid,blob,created_at)
         VALUES($1,$2,decode('0000','hex'),CURRENT_TIMESTAMP+make_interval(secs=>$3))",
      )
      .bind(workspace)
      .bind(doc)
      .bind(f64::from(offset))
      .execute(pool)
      .await?;
      let compacted =
        crate::runtime::backend_runtime::compact_doc(pool.clone(), workspace, doc, 100, 0, max_age, false).await?;
      assert_eq!(compacted, Some((1, history_created)));
      let result = rebuild().await?;
      assert_eq!(
        result.history_rows_read, history_rows,
        "history_created={history_created}"
      );
      println!("history_created={history_created} history_bytea_rows={history_rows}");
    }
    sqlx::query("UPDATE snapshot_histories SET expired_at=expired_at + interval '1 day' WHERE workspace_id=$1")
      .bind(workspace)
      .execute(pool)
      .await?;
    let quiet = rebuild().await?;
    assert_eq!((quiet.history_rows_read, quiet.result.parsed_docs), (0, 0));
    let keys = sqlx::query_scalar::<_, String>(
      "SELECT blob_key FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2 AND block_id LIKE 'hist:%'
       ORDER BY blob_key",
    )
    .bind(workspace)
    .bind(doc)
    .fetch_all(pool)
    .await?;
    assert_eq!(keys, [fixture.blob_key.as_str(), "past-first", "past-second"]);
    println!("quiescent_history_bytea_rows={}", quiet.history_rows_read);
    cleanup_blob_fixture(&fixture).await
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a migrated PostgreSQL database"]
  async fn blob_cleanup_concurrent_snapshot_retains_history_progress_until_fresh() -> AnyResult<()> {
    use super::super::doc_blob_refs::{rebuild_doc_blob_refs_before_publish, rebuild_doc_blob_refs_inner};

    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let fixture = blob_cleanup_fixture(false).await?;
    let pool = &fixture.pool;
    let workspace = &fixture.workspace_id;
    let doc = &fixture.doc_id;
    let live = "new-current-blob";
    sqlx::query("UPDATE blobs SET created_at=CURRENT_TIMESTAMP - interval '1 day' WHERE workspace_id=$1")
      .bind(workspace)
      .execute(pool)
      .await?;
    add_history(&fixture, 1, &attachment_doc(Some(&fixture.blob_key))).await?;
    add_history(&fixture, 2, &attachment_doc(Some("retained-history-blob"))).await?;
    complete_cleanup_checkpoints(pool, workspace).await?;
    sqlx::query(
      "INSERT INTO blobs(workspace_id,key,size,mime,status,created_at) VALUES
       ($1,$2,10,'application/octet-stream','completed',CURRENT_TIMESTAMP - interval '1 day')",
    )
    .bind(workspace)
    .bind(live)
    .execute(pool)
    .await?;
    fixture
      .runtime
      .put_object(
        "blob".to_string(),
        format!("{workspace}/{live}"),
        Buffer::from(b"attachment".to_vec()),
        None,
      )
      .await?;
    let (reached, at_publish) = tokio::sync::oneshot::channel();
    let (resume, proceed) = tokio::sync::oneshot::channel();
    let rebuild = rebuild_doc_blob_refs_before_publish(pool, workspace, doc, None, async {
      reached.send(()).unwrap();
      let _ = proceed.await;
    });
    let publish_new_source = async {
      at_publish.await?;
      let mut tx = pool.begin().await?;
      super::super::lock_current_doc_read(&mut tx, workspace, doc).await?;
      sqlx::query(
        "UPDATE snapshots SET blob=$3,updated_at=updated_at + interval '1 second'
         WHERE workspace_id=$1 AND guid=$2",
      )
      .bind(workspace)
      .bind(doc)
      .bind(attachment_doc(Some(live)))
      .execute(&mut *tx)
      .await?;
      sqlx::query(
        "UPDATE snapshot_histories SET expired_at=CURRENT_TIMESTAMP WHERE workspace_id=$1 AND \
         timestamp=to_timestamp(1)",
      )
      .bind(workspace)
      .execute(&mut *tx)
      .await?;
      tx.commit().await?;
      resume
        .send(())
        .map_err(|_| anyhow::anyhow!("projection left the publish barrier"))?;
      Ok::<(), anyhow::Error>(())
    };
    let (rebuild, change) = tokio::join!(rebuild, publish_new_source);
    change?;
    let rebuild = rebuild?;
    assert_eq!((rebuild.result.parsed_docs, rebuild.history_rows_read), (0, 2));
    let pending = sqlx::query_as::<_, (String, i64)>(
      "SELECT status,(SELECT count(*) FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2 AND block_id LIKE \
       'hist:%')
       FROM doc_blob_ref_projections WHERE workspace_id=$1 AND doc_id=$2",
    )
    .bind(workspace)
    .bind(doc)
    .fetch_one(pool)
    .await?;
    assert_eq!(pending, ("pending".to_string(), 2));
    let cleanup = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(workspace.clone(), 0, 100)
      .await?;
    assert_eq!((cleanup.deleted_objects, cleanup.deleted_metadata), (0, 0));
    let retry = rebuild_doc_blob_refs_inner(pool, workspace, doc, None).await?;
    assert_eq!((retry.result.parsed_docs, retry.history_rows_read), (1, 0));

    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(workspace.clone(), 100)
      .await?;
    let cleanup = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(workspace.clone(), 0, 100)
      .await?;
    assert_eq!((cleanup.deleted_objects, cleanup.deleted_metadata), (1, 1));
    let remaining =
      sqlx::query_scalar::<_, String>("SELECT key FROM blobs WHERE workspace_id=$1 AND deleted_at IS NULL")
        .bind(workspace)
        .fetch_all(pool)
        .await?;
    assert_eq!(remaining, [live]);
    cleanup_blob_fixture(&fixture).await
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a migrated PostgreSQL database"]
  async fn blob_projection_v4_keeps_stable_checkpoint_and_carries_pending_docs() -> AnyResult<()> {
    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let fixture = blob_cleanup_fixture(true).await?;
    let pool = &fixture.pool;
    let workspace = &fixture.workspace_id;
    let doc = &fixture.doc_id;
    let stable_metadata = serde_json::json!({"parserVersion": 3, "pendingDocs": 7});
    let stable_cursor = serde_json::json!({"lastDocId": "stable-only"});
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status,cursor,metadata)
       VALUES('doc_blob_refs',$1,'running',$2,$3)",
    )
    .bind(workspace)
    .bind(&stable_cursor)
    .bind(&stable_metadata)
    .execute(pool)
    .await?;
    let mut blocker = pool.acquire().await?;
    blocker.close_on_drop();
    let key = format!("doc-blob-refs-v4:{workspace}/{doc}");
    sqlx::query("SELECT pg_advisory_lock(hashtextextended($1,0))")
      .bind(&key)
      .execute(&mut *blocker)
      .await?;
    let page = fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(workspace.clone(), 1)
      .await?;
    assert_eq!(page.next_cursor.as_ref(), Some(doc));
    sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1,0))")
      .bind(&key)
      .execute(&mut *blocker)
      .await?;
    drop(blocker);
    let page = fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(workspace.clone(), 1)
      .await?;
    assert_eq!(page.next_cursor, None);
    let v4 = sqlx::query_as::<_, (String, i64)>(
      "SELECT status,(metadata->>'pendingDocs')::bigint FROM storage_reconciliation_checkpoints
       WHERE kind=$1 AND scope=$2",
    )
    .bind(CHECKPOINT_KIND)
    .bind(workspace)
    .fetch_one(pool)
    .await?;
    assert_eq!(v4, ("failed".to_string(), 1));
    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(workspace.clone(), 100)
      .await?;
    let stable = sqlx::query_as::<_, (String, serde_json::Value, serde_json::Value)>(
      "SELECT status,cursor,metadata FROM storage_reconciliation_checkpoints WHERE kind='doc_blob_refs' AND scope=$1",
    )
    .bind(workspace)
    .fetch_one(pool)
    .await?;
    assert_eq!(stable, ("running".to_string(), stable_cursor, stable_metadata));
    let mut connection = pool.acquire().await?;
    assert!(!projection_is_stale(&mut connection, workspace).await?);
    drop(connection);
    cleanup_blob_fixture(&fixture).await
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a migrated PostgreSQL database"]
  async fn blob_cleanup_reprojects_reinserted_same_length_history() -> AnyResult<()> {
    use super::super::doc_blob_refs::{rebuild_doc_blob_refs_before_publish, rebuild_doc_blob_refs_inner};
    use crate::runtime::{backend_runtime::tests::runtime_from_database_url, types::RuntimeDocHistoryInput};

    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let backend = runtime_from_database_url().await?.context("backend runtime")?;
    for first_scan in [false, true] {
      let fixture = blob_cleanup_fixture(false).await?;
      let pool = &fixture.pool;
      let workspace = &fixture.workspace_id;
      let doc = &fixture.doc_id;
      let original = encode_attachment_doc(&Doc::with_client(1), Some("gone-blob"));
      let replacement = encode_attachment_doc(&Doc::with_client(1), Some(&fixture.blob_key));
      assert_eq!(original.len(), replacement.len());
      add_history(&fixture, 1, &original).await?;
      add_history(&fixture, 2, &attachment_doc(Some("retained-history"))).await?;
      let write_history = || {
        backend.create_doc_history(RuntimeDocHistoryInput {
          workspace_id: workspace.clone(),
          doc_id: doc.clone(),
          blob: replacement.clone().into(),
          timestamp_ms: 1000,
          editor_id: None,
          force: true,
          history_min_interval_ms: 0,
          history_max_age_ms: 60_000,
        })
      };
      let replace = async {
        sqlx::query(
          "UPDATE snapshot_histories SET expired_at=to_timestamp(0) WHERE workspace_id=$1 AND guid=$2 AND \
           timestamp=to_timestamp(1)",
        )
        .bind(workspace)
        .bind(doc)
        .execute(pool)
        .await?;
        assert!(backend.cleanup_expired_snapshot_histories(1000).await? > 0);
        assert!(write_history().await?);
        Ok::<(), anyhow::Error>(())
      };
      if first_scan {
        let (reached, at_publish) = tokio::sync::oneshot::channel();
        let (resume, proceed) = tokio::sync::oneshot::channel();
        let scan = rebuild_doc_blob_refs_before_publish(pool, workspace, doc, None, async {
          reached.send(()).unwrap();
          proceed.await.unwrap();
        });
        let update = async {
          at_publish.await?;
          let result = replace.await;
          let _ = resume.send(());
          result
        };
        let (scan, update) = tokio::join!(scan, update);
        update?;
        let scan = scan?;
        assert_eq!((scan.result.parsed_docs, scan.history_rows_read), (0, 2));
        let status: String =
          sqlx::query_scalar("SELECT status FROM doc_blob_ref_projections WHERE workspace_id=$1 AND doc_id=$2")
            .bind(workspace)
            .bind(doc)
            .fetch_one(pool)
            .await?;
        assert_eq!(status, "pending");
      } else {
        let initial = rebuild_doc_blob_refs_inner(pool, workspace, doc, None).await?;
        assert_eq!((initial.result.parsed_docs, initial.history_rows_read), (1, 2));
        replace.await?;
      }
      let retry = rebuild_doc_blob_refs_inner(pool, workspace, doc, None).await?;
      assert_eq!((retry.result.parsed_docs, retry.history_rows_read), (1, 1));
      assert!(write_history().await?);
      let renewed = rebuild_doc_blob_refs_inner(pool, workspace, doc, None).await?;
      assert_eq!(renewed.history_rows_read, 0);
      let keys: Vec<String> =
        sqlx::query_scalar("SELECT blob_key FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2 ORDER BY blob_key")
          .bind(workspace)
          .bind(doc)
          .fetch_all(pool)
          .await?;
      assert_eq!(keys, [fixture.blob_key.as_str(), "retained-history"]);
      sqlx::query("UPDATE blobs SET created_at=to_timestamp(0) WHERE workspace_id=$1")
        .bind(workspace)
        .execute(pool)
        .await?;
      fixture
        .runtime
        .rebuild_workspace_doc_blob_refs(workspace.clone(), 100)
        .await?;
      complete_cleanup_checkpoints(pool, workspace).await?;
      let result = fixture
        .runtime
        .cleanup_unreferenced_workspace_blobs(workspace.clone(), 0, 100)
        .await?;
      assert_eq!(result.deleted_objects, 0);
      assert!(
        fixture
          .runtime
          .head_object("blob".into(), format!("{workspace}/{}", fixture.blob_key))
          .await?
          .is_some()
      );
      cleanup_blob_fixture(&fixture).await?;
    }
    Ok(())
  }

  #[cfg(unix)]
  #[tokio::test]
  #[ignore = "requires DATABASE_URL and an unprivileged OS user"]
  async fn blob_cleanup_recovers_tombstone_after_failed_object_deletion() -> AnyResult<()> {
    use std::{fs, os::unix::fs::PermissionsExt};

    use crate::runtime::backend_runtime::tests::runtime_from_database_url;

    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let backend = runtime_from_database_url().await?.context("backend runtime")?;
    let fixture = blob_cleanup_fixture(false).await?;
    let pool = &fixture.pool;
    let workspace = &fixture.workspace_id;
    let path = fixture.object_root.path().join("blob-cleanup-test").join(workspace);
    let key = &fixture.blob_key;
    let object = format!("{workspace}/{key}");
    sqlx::query("UPDATE blobs SET created_at=to_timestamp(0) WHERE workspace_id=$1")
      .bind(workspace)
      .execute(pool)
      .await?;
    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(workspace.clone(), 100)
      .await?;
    complete_cleanup_checkpoints(pool, workspace).await?;
    let permissions = fs::metadata(&path)?.permissions();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o555))?;
    let cleanup = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(workspace.clone(), 0, 100)
      .await;
    fs::set_permissions(path, permissions)?;
    let cleanup = cleanup?;
    assert_eq!((cleanup.failed, cleanup.deleted_objects), (1, 0));

    let state = || {
      sqlx::query_as::<_, (bool, bool)>(
        "SELECT deleted_at IS NOT NULL, EXISTS(SELECT 1 FROM runtime_states
         WHERE purpose='blob_gc_tombstone' AND token_hash=$1 || '/' || $2)
       FROM blobs WHERE workspace_id=$1 AND key=$2",
      )
      .bind(workspace)
      .bind(key)
      .fetch_one(pool)
    };
    assert_eq!(state().await?, (true, true));
    sqlx::query(
      "UPDATE snapshots SET blob=$3,updated_at=updated_at + interval '1 second' WHERE workspace_id=$1 AND guid=$2",
    )
    .bind(workspace)
    .bind(&fixture.doc_id)
    .bind(attachment_doc(Some(key)))
    .execute(pool)
    .await?;
    backend.cleanup_expired_storage_reservations_v1(1000).await?;
    assert_eq!(state().await?, (true, true));
    assert!(
      fixture
        .runtime
        .head_object("blob".into(), object.clone())
        .await?
        .is_some()
    );

    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(workspace.clone(), 100)
      .await?;
    let recovered = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(workspace.clone(), 0, 100)
      .await?;
    assert_eq!((recovered.deleted_objects, recovered.protected_by_doc_refs), (0, 1));
    assert_eq!(state().await?, (false, false));
    assert!(fixture.runtime.head_object("blob".into(), object).await?.is_some());
    cleanup_blob_fixture(&fixture).await
  }

  async fn complete_cleanup_checkpoints(pool: &PgPool, workspace_id: &str) -> AnyResult<()> {
    for kind in ["blob_metadata_backfill", CHECKPOINT_KIND] {
      sqlx::query(
        "INSERT INTO storage_reconciliation_checkpoints (kind, scope, status, cursor, completed_at, metadata) VALUES \
         ($1, $2, 'completed', '{}', CURRENT_TIMESTAMP, '{}') ON CONFLICT (kind, scope) DO UPDATE SET status = \
         'completed', completed_at = CURRENT_TIMESTAMP, metadata = CASE WHEN $1 = $3 THEN \
         storage_reconciliation_checkpoints.metadata ELSE '{}'::jsonb END",
      )
      .bind(kind)
      .bind(workspace_id)
      .bind(CHECKPOINT_KIND)
      .execute(pool)
      .await?;
    }
    Ok(())
  }

  async fn cleanup_blob_fixture(fixture: &BlobCleanupFixture) -> AnyResult<()> {
    for table in [
      "blob_cleanup_candidates",
      "doc_blob_refs",
      "doc_blob_ref_projections",
      "runtime_doc_creators",
      "updates",
      "snapshot_histories",
      "snapshots",
      "workspace_pages",
      "blobs",
    ] {
      sqlx::query(&format!("DELETE FROM {table} WHERE workspace_id = $1"))
        .bind(&fixture.workspace_id)
        .execute(&fixture.pool)
        .await?;
    }
    sqlx::query("DELETE FROM storage_reconciliation_checkpoints WHERE scope = $1")
      .bind(&fixture.workspace_id)
      .execute(&fixture.pool)
      .await?;
    sqlx::query("DELETE FROM storage_reconciliation_runs WHERE workspace_id = $1")
      .bind(&fixture.workspace_id)
      .execute(&fixture.pool)
      .await?;
    sqlx::query("DELETE FROM workspaces WHERE id = $1")
      .bind(&fixture.workspace_id)
      .execute(&fixture.pool)
      .await?;
    Ok(())
  }

  #[tokio::test]
  async fn artifact_blob_alias_is_a_cleanup_reference_until_deleting() {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&database_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let workspace_id = format!("blob-cleanup-ws-{suffix}");
    let blob_key = format!("blob-{suffix}");
    let artifact_id = Uuid::new_v4();

    sqlx::query("INSERT INTO workspaces (id, created_at) VALUES ($1, CURRENT_TIMESTAMP)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      r#"
      INSERT INTO workspace_artifacts (
        id, workspace_id, content_hash, canonical_media_type, size_bytes,
        storage_scope, storage_key, status, ready_at
      )
      VALUES ($1, $2, $3, 'application/octet-stream', 1, 'blob', $4, 'reserving', NULL)
      "#,
    )
    .bind(artifact_id)
    .bind(&workspace_id)
    .bind(format!("sha256-{suffix}"))
    .bind(format!("{workspace_id}/{blob_key}"))
    .execute(&pool)
    .await
    .unwrap();

    assert!(has_other_ref(&pool, &workspace_id, &blob_key).await.unwrap());
    sqlx::query("UPDATE workspace_artifacts SET status = 'ready', ready_at = CURRENT_TIMESTAMP WHERE id = $1")
      .bind(artifact_id)
      .execute(&pool)
      .await
      .unwrap();
    assert!(has_other_ref(&pool, &workspace_id, &blob_key).await.unwrap());
    sqlx::query("UPDATE workspace_artifacts SET status = 'deleting' WHERE id = $1")
      .bind(artifact_id)
      .execute(&pool)
      .await
      .unwrap();
    assert!(!has_other_ref(&pool, &workspace_id, &blob_key).await.unwrap());

    sqlx::query("DELETE FROM workspaces WHERE id = $1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a migrated PostgreSQL database"]
  async fn blob_cleanup_projection_reprojects_reference_removal_before_deletion() -> AnyResult<()> {
    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let fixture = blob_cleanup_fixture(true).await?;
    let _object_root = &fixture.object_root;
    sqlx::query(
      "INSERT INTO workspace_pages (workspace_id,page_id,lifecycle_state,lifecycle_changed_at) VALUES \
       ($1,$2,'trashed',CURRENT_TIMESTAMP)",
    )
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .execute(&fixture.pool)
    .await?;
    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      .await
      .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    complete_cleanup_checkpoints(&fixture.pool, &fixture.workspace_id).await?;

    // A fresh empty result from the old parser cannot authorize deletion.
    sqlx::query("DELETE FROM doc_blob_refs WHERE workspace_id=$1")
      .bind(&fixture.workspace_id)
      .execute(&fixture.pool)
      .await?;
    sqlx::query("UPDATE doc_blob_ref_projections SET parser_version=1,status='fresh' WHERE workspace_id=$1")
      .bind(&fixture.workspace_id)
      .execute(&fixture.pool)
      .await?;
    let old = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await?;
    assert_eq!((old.deleted_objects, old.protected_by_metadata), (0, 1));
    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      .await?;
    let referenced = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await
      .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    assert_eq!((referenced.deleted_objects, referenced.scanned_blobs), (0, 0));
    assert!(
      fixture
        .runtime
        .head_object(
          "blob".to_string(),
          format!("{}/{}", fixture.workspace_id, fixture.blob_key)
        )
        .await
        .map_err(|err| anyhow::anyhow!(err.to_string()))?
        .is_some()
    );

    assert!(
      sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NULL FROM blobs WHERE workspace_id=$1 AND key=$2")
        .bind(&fixture.workspace_id)
        .bind(&fixture.blob_key)
        .fetch_one(&fixture.pool)
        .await?
    );
    let projection_before = sqlx::query_as::<_, (String, String)>(
      "SELECT status,source_fingerprint FROM doc_blob_ref_projections WHERE workspace_id=$1 AND doc_id=$2",
    )
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .fetch_one(&fixture.pool)
    .await?;
    let refs_before =
      sqlx::query_scalar::<_, i64>("SELECT count(*) FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2")
        .bind(&fixture.workspace_id)
        .bind(&fixture.doc_id)
        .fetch_one(&fixture.pool)
        .await?;
    assert!(refs_before > 0);
    let suffix = Uuid::new_v4().simple().to_string();
    let function_name = format!("blob_purge_fault_{suffix}");
    let trigger_name = format!("blob_purge_fault_{suffix}");
    let mut connection = fixture.pool.acquire().await?;
    sqlx::raw_sql(&format!(
      "CREATE FUNCTION {function_name}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'blob \
       projection delete fault'; END $$; CREATE TRIGGER {trigger_name} BEFORE DELETE ON doc_blob_ref_projections FOR \
       EACH ROW WHEN (OLD.workspace_id='{}') EXECUTE FUNCTION {function_name}()",
      fixture.workspace_id
    ))
    .execute(&mut *connection)
    .await?;
    let interrupted = super::super::doc_blob_refs::purge_removed_doc_projections(
      &mut connection,
      &fixture.workspace_id,
      std::slice::from_ref(&fixture.workspace_id),
    )
    .await;
    sqlx::raw_sql(&format!(
      "DROP TRIGGER {trigger_name} ON doc_blob_ref_projections; DROP FUNCTION {function_name}()"
    ))
    .execute(&mut *connection)
    .await?;
    let refs_after =
      sqlx::query_scalar::<_, i64>("SELECT count(*) FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2")
        .bind(&fixture.workspace_id)
        .bind(&fixture.doc_id)
        .fetch_one(&mut *connection)
        .await?;
    let projection_after = sqlx::query_as::<_, (String, String)>(
      "SELECT status,source_fingerprint FROM doc_blob_ref_projections WHERE workspace_id=$1 AND doc_id=$2",
    )
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .fetch_one(&mut *connection)
    .await?;
    drop(connection);
    assert!(
      interrupted
        .unwrap_err()
        .to_string()
        .contains("blob projection delete fault")
    );
    assert_eq!(
      refs_after, refs_before,
      "failed projection deletion must roll back reference deletion"
    );
    assert_eq!(projection_after, projection_before);
    let retained_after_failure = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await?;
    assert_eq!(
      (
        retained_after_failure.deleted_objects,
        retained_after_failure.scanned_blobs
      ),
      (0, 0)
    );
    sqlx::query(
      "INSERT INTO snapshot_histories (workspace_id,guid,blob,timestamp,expired_at) SELECT \
       workspace_id,guid,blob,updated_at,clock_timestamp()+interval '1 day' FROM snapshots WHERE workspace_id=$1 AND \
       guid=$2",
    )
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .execute(&fixture.pool)
    .await?;
    sqlx::query("UPDATE snapshots SET blob = $3, updated_at = clock_timestamp() WHERE workspace_id = $1 AND guid = $2")
      .bind(&fixture.workspace_id)
      .bind(&fixture.doc_id)
      .bind(attachment_doc(None))
      .execute(&fixture.pool)
      .await?;
    let stale = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await
      .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    assert_eq!((stale.deleted_objects, stale.scanned_blobs), (0, 0));

    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      .await
      .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    complete_cleanup_checkpoints(&fixture.pool, &fixture.workspace_id).await?;

    let history = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await?;
    assert_eq!((history.deleted_objects, history.scanned_blobs), (0, 0));
    sqlx::query("UPDATE snapshot_histories SET expired_at=clock_timestamp()-interval '1 day' WHERE workspace_id=$1")
      .bind(&fixture.workspace_id)
      .execute(&fixture.pool)
      .await?;
    let expired = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await?;
    assert_eq!(expired.deleted_objects, 0);
    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      .await?;
    let (old_revision, old_fingerprint) = sqlx::query_as::<_, (DateTime<Utc>, String)>(
      "SELECT source_revision,source_fingerprint FROM doc_blob_ref_projections WHERE workspace_id=$1 AND doc_id=$2",
    )
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .fetch_one(&fixture.pool)
    .await?;
    sqlx::query(
      "INSERT INTO snapshot_histories(workspace_id,guid,blob,timestamp,expired_at) VALUES($1,$2,$3,$4-interval '1 \
       day',clock_timestamp()+interval '1 day')",
    )
    .bind(&fixture.workspace_id)
    .bind(&fixture.doc_id)
    .bind(attachment_doc(Some(&fixture.blob_key)))
    .bind(old_revision)
    .execute(&fixture.pool)
    .await?;
    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      .await?;
    let mut connection = fixture.pool.acquire().await?;
    let stale = super::super::doc_blob_refs::replace_doc_refs(
      &mut connection,
      &fixture.workspace_id,
      &fixture.doc_id,
      old_revision,
      &old_fingerprint,
      Vec::new(),
    )
    .await?;
    assert!(
      stale.is_none(),
      "a late source without the older retained history cannot overwrite the current projection"
    );
    drop(connection);
    let retained = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await?;
    assert_eq!((retained.deleted_objects, retained.scanned_blobs), (0, 0));
    sqlx::query("DELETE FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2")
      .bind(&fixture.workspace_id)
      .bind(&fixture.doc_id)
      .execute(&fixture.pool)
      .await?;
    sqlx::query("UPDATE doc_blob_ref_projections SET source_fingerprint=$3 WHERE workspace_id=$1 AND doc_id=$2")
      .bind(&fixture.workspace_id)
      .bind(&fixture.doc_id)
      .bind(old_fingerprint)
      .execute(&fixture.pool)
      .await?;
    let stale_installed = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await?;
    assert_eq!(
      (stale_installed.deleted_objects, stale_installed.protected_by_metadata),
      (0, 1)
    );
    sqlx::query("UPDATE snapshot_histories SET expired_at=clock_timestamp()-interval '1 day' WHERE workspace_id=$1")
      .bind(&fixture.workspace_id)
      .execute(&fixture.pool)
      .await?;
    let jobs = tokio::time::timeout(std::time::Duration::from_secs(10), async {
      tokio::join!(
        fixture
          .runtime
          .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100),
        fixture
          .runtime
          .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100),
        fixture
          .runtime
          .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100),
        fixture
          .runtime
          .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100),
        fixture
          .runtime
          .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      )
    })
    .await?;
    for job in [jobs.0, jobs.1, jobs.2, jobs.3, jobs.4] {
      assert_eq!(job?.failed_docs, 0);
    }
    for source_id in [
      fixture.workspace_id.clone(),
      format!("db${}$folders", fixture.workspace_id),
    ] {
      let blob = if source_id == fixture.workspace_id {
        let root = Doc::default();
        root
          .get_or_create_map("meta")?
          .insert("avatar".into(), fixture.blob_key.clone())?;
        root.encode_update_v1()?
      } else {
        attachment_doc(Some(&fixture.blob_key))
      };
      sqlx::query(
        "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,clock_timestamp()) ON \
         CONFLICT(workspace_id,guid) DO UPDATE SET blob=EXCLUDED.blob,updated_at=EXCLUDED.updated_at",
      )
      .bind(&fixture.workspace_id)
      .bind(&source_id)
      .bind(blob)
      .execute(&fixture.pool)
      .await?;
      fixture
        .runtime
        .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
        .await?;
      let retained = fixture
        .runtime
        .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
        .await?;
      assert_eq!((retained.deleted_objects, retained.scanned_blobs), (0, 0));
      sqlx::query("UPDATE snapshots SET blob=$3,updated_at=clock_timestamp() WHERE workspace_id=$1 AND guid=$2")
        .bind(&fixture.workspace_id)
        .bind(&source_id)
        .bind(vec![0_u8, 0])
        .execute(&fixture.pool)
        .await?;
    }
    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      .await?;
    let executed = fixture
      .runtime
      .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
      .await
      .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    assert_eq!(
      (executed.deleted_objects, executed.deleted_metadata, executed.failed),
      (1, 1, 0)
    );
    assert!(
      fixture
        .runtime
        .head_object(
          "blob".to_string(),
          format!("{}/{}", fixture.workspace_id, fixture.blob_key)
        )
        .await
        .map_err(|err| anyhow::anyhow!(err.to_string()))?
        .is_none()
    );

    cleanup_blob_fixture(&fixture).await?;
    let fixture = blob_cleanup_fixture(true).await?;
    fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      .await?;
    complete_cleanup_checkpoints(&fixture.pool, &fixture.workspace_id).await?;
    sqlx::query(
      "INSERT INTO blobs(workspace_id,key,size,mime,status) SELECT \
       $1,'unreferenced-missing-'||i,10,'image/png','completed' FROM generate_series(1,1000) i",
    )
    .bind(&fixture.workspace_id)
    .execute(&fixture.pool)
    .await?;
    let finished = std::sync::atomic::AtomicBool::new(false);
    let cleaning = async {
      let result = fixture
        .runtime
        .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 1001)
        .await;
      finished.store(true, std::sync::atomic::Ordering::SeqCst);
      result.map_err(|error| anyhow::anyhow!(error.to_string()))
    };
    let writing = async {
      tokio::time::timeout(StdDuration::from_secs(5), async {
        loop {
          let progress: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM storage_reconciliation_checkpoints WHERE kind='blob_cleanup' AND scope=$1 \
             AND status='running')",
          )
          .bind(&fixture.workspace_id)
          .fetch_one(&fixture.pool)
          .await?;
          if progress {
            break;
          }
          assert!(
            !finished.load(std::sync::atomic::Ordering::SeqCst),
            "cleanup must yield before completing the scan"
          );
          tokio::time::sleep(StdDuration::from_millis(5)).await;
        }
        let mut transaction = fixture.pool.begin().await?;
        crate::runtime::storage_lifecycle::lock_workspace_storage_shared_transaction(
          &mut transaction,
          &fixture.workspace_id,
        )
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        assert!(
          !finished.load(std::sync::atomic::Ordering::SeqCst),
          "a foreground writer must enter between cleanup batches"
        );
        transaction.rollback().await?;
        Ok::<_, anyhow::Error>(())
      })
      .await??;
      Ok::<_, anyhow::Error>(())
    };
    let (cleaned, ()) = tokio::try_join!(cleaning, writing)?;
    assert_eq!((cleaned.protected_by_metadata, cleaned.failed), (1000, 0));
    cleanup_blob_fixture(&fixture).await?;
    Ok(())
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a migrated PostgreSQL database"]
  async fn blob_cleanup_projection_outdated_pending_and_failed_projections_fail_closed() -> AnyResult<()> {
    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    for status in [
      "fresh",
      "pending",
      "failed",
      "partial",
      "invalid_snapshot",
      "invalid_update",
    ] {
      let fixture = blob_cleanup_fixture(false).await?;
      let _object_root = &fixture.object_root;
      fixture
        .runtime
        .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
        .await
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
      complete_cleanup_checkpoints(&fixture.pool, &fixture.workspace_id).await?;
      if status == "partial" {
        let doc = Doc::with_client(1);
        doc.get_or_create_text("gap")?.insert(0, "prefix")?;
        let state = doc.get_state_vector();
        doc.get_or_create_text("gap")?.insert(6, "tail")?;
        let partial = doc.encode_state_as_update_v1(&state)?;
        sqlx::query("UPDATE snapshots SET blob=$3,updated_at=clock_timestamp() WHERE workspace_id=$1 AND guid=$2")
          .bind(&fixture.workspace_id)
          .bind(&fixture.doc_id)
          .bind(partial)
          .execute(&fixture.pool)
          .await?;
        let projection = fixture
          .runtime
          .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
          .await?;
        assert_eq!(projection.failed_docs, 1);
      }
      if matches!(status, "invalid_snapshot" | "invalid_update") {
        if status == "invalid_snapshot" {
          sqlx::query(
            "UPDATE snapshots SET blob=decode('ff','hex'),updated_at=clock_timestamp() WHERE workspace_id=$1 AND \
             guid=$2",
          )
          .bind(&fixture.workspace_id)
          .bind(&fixture.doc_id)
          .execute(&fixture.pool)
          .await?;
        } else {
          sqlx::query(
            "INSERT INTO updates(workspace_id,guid,blob,created_at) VALUES($1,$2,decode('ff','hex'),clock_timestamp())",
          )
          .bind(&fixture.workspace_id)
          .bind(&fixture.doc_id)
          .execute(&fixture.pool)
          .await?;
        }
        let later_doc = format!("{}-later", fixture.doc_id);
        sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,$3,clock_timestamp())")
          .bind(&fixture.workspace_id)
          .bind(&later_doc)
          .bind(attachment_doc(None))
          .execute(&fixture.pool)
          .await?;
        let projection = fixture
          .runtime
          .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
          .await?;
        assert_eq!(projection.failed_docs, 1);
        let fresh: bool =
          sqlx::query_scalar("SELECT status='fresh' FROM doc_blob_ref_projections WHERE workspace_id=$1 AND doc_id=$2")
            .bind(&fixture.workspace_id)
            .bind(later_doc)
            .fetch_one(&fixture.pool)
            .await?;
        assert!(fresh);
      }
      sqlx::query(
        "UPDATE doc_blob_ref_projections SET parser_version = 1, status = $3 WHERE workspace_id = $1 AND doc_id = $2",
      )
      .bind(&fixture.workspace_id)
      .bind(&fixture.doc_id)
      .bind(if matches!(status, "partial" | "invalid_snapshot" | "invalid_update") {
        "failed"
      } else {
        status
      })
      .execute(&fixture.pool)
      .await?;

      let blocked_plan = fixture
        .runtime
        .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
        .await
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
      assert_eq!(
        (blocked_plan.deleted_objects, blocked_plan.protected_by_metadata),
        (0, 1)
      );

      if matches!(status, "partial" | "invalid_snapshot" | "invalid_update") {
        sqlx::query("UPDATE snapshots SET blob=$3,updated_at=clock_timestamp() WHERE workspace_id=$1 AND guid=$2")
          .bind(&fixture.workspace_id)
          .bind(&fixture.doc_id)
          .bind(attachment_doc(None))
          .execute(&fixture.pool)
          .await?;
      }
      if status == "invalid_update" {
        sqlx::query("DELETE FROM updates WHERE workspace_id=$1 AND guid=$2")
          .bind(&fixture.workspace_id)
          .bind(&fixture.doc_id)
          .execute(&fixture.pool)
          .await?;
      }
      fixture
        .runtime
        .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
        .await?;
      complete_cleanup_checkpoints(&fixture.pool, &fixture.workspace_id).await?;
      assert!(
        fixture
          .runtime
          .head_object(
            "blob".to_string(),
            format!("{}/{}", fixture.workspace_id, fixture.blob_key)
          )
          .await
          .map_err(|err| anyhow::anyhow!(err.to_string()))?
          .is_some()
      );
      let executed = fixture
        .runtime
        .cleanup_unreferenced_workspace_blobs(fixture.workspace_id.clone(), 0, 100)
        .await
        .map_err(|err| anyhow::anyhow!(err.to_string()))?;
      assert_eq!(
        (executed.deleted_objects, executed.deleted_metadata, executed.failed),
        (1, 1, 0)
      );
      cleanup_blob_fixture(&fixture).await?;
    }
    Ok(())
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a migrated PostgreSQL database"]
  async fn blob_cleanup_projection_handles_large_incomplete_workspace_root_doc() -> AnyResult<()> {
    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let fixture = blob_cleanup_fixture(true).await?;
    let _object_root = &fixture.object_root;

    let root = y_octo::Doc::with_client(1);
    let mut meta = root.get_or_create_map("meta")?;
    meta.insert("avatar".to_string(), y_octo::Any::String(fixture.blob_key.clone()))?;
    let mut pages = root.create_array()?;
    let title_padding = "t".repeat(900);
    for index in 0..1_200 {
      let mut page = root.create_map()?;
      page.insert(
        "id".to_string(),
        y_octo::Any::String(format!("synthetic-page-{index:04}")),
      )?;
      page.insert(
        "title".to_string(),
        y_octo::Any::String(format!("Synthetic Page {index:04} {title_padding}")),
      )?;
      pages.push(page)?;
    }
    meta.insert("pages".to_string(), pages)?;
    let complete_blob = root.encode_update_v1()?;

    let peer = y_octo::Doc::with_client(42);
    let mut peer_meta = peer.get_or_create_map("meta")?;
    peer_meta.insert("name".to_string(), y_octo::Any::String("missing-prefix".to_string()))?;
    let state = peer.get_state_vector();
    peer_meta.insert("avatar".to_string(), y_octo::Any::String("pending-avatar".to_string()))?;
    let delta = peer.encode_state_as_update_v1(&state)?;
    let large_incomplete_root = y_octo::merge_updates_v1([complete_blob.as_slice(), delta.as_slice()])?.encode_v1()?;
    assert!(large_incomplete_root.len() > 1024 * 1024);

    sqlx::query(
      "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,CURRENT_TIMESTAMP)
       ON CONFLICT (workspace_id,guid) DO UPDATE SET blob=EXCLUDED.blob,updated_at=EXCLUDED.updated_at",
    )
    .bind(&fixture.workspace_id)
    .bind(&large_incomplete_root)
    .execute(&fixture.pool)
    .await?;

    let rebuilt = fixture
      .runtime
      .rebuild_workspace_doc_blob_refs(fixture.workspace_id.clone(), 100)
      .await
      .map_err(|err| anyhow::anyhow!(err.to_string()))?;
    assert_eq!(rebuilt.failed_docs, 0);
    assert!(rebuilt.parsed_docs >= 1);

    let avatar_ref: Option<String> = sqlx::query_scalar(
      "SELECT blob_key FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$1 AND flavour='workspace:avatar'",
    )
    .bind(&fixture.workspace_id)
    .fetch_optional(&fixture.pool)
    .await?;
    assert_eq!(avatar_ref.as_deref(), Some(fixture.blob_key.as_str()));

    cleanup_blob_fixture(&fixture).await?;
    Ok(())
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a migrated PostgreSQL database"]
  async fn blob_cleanup_projection_fences_fingerprints_batches_refs_and_skips_empty_exclusive_lock() -> AnyResult<()> {
    use super::super::doc_blob_refs::replace_doc_refs;

    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let fixture = blob_cleanup_fixture(true).await?;
    let (pool, workspace, doc) = (&fixture.pool, &fixture.workspace_id, &fixture.doc_id);
    let rebuild = || fixture.runtime.rebuild_workspace_doc_blob_refs(workspace.clone(), 100);
    let projection = || {
      sqlx::query_as::<_, (DateTime<Utc>, String)>(
        "SELECT source_revision,source_fingerprint FROM doc_blob_ref_projections WHERE workspace_id=$1 AND doc_id=$2",
      )
      .bind(workspace)
      .bind(doc)
      .fetch_one(pool)
    };
    rebuild().await?;
    complete_cleanup_checkpoints(pool, workspace).await?;
    let mut shared = pool.begin().await?;
    crate::runtime::storage_lifecycle::lock_workspace_storage_shared_transaction(&mut shared, workspace).await?;
    let result = tokio::time::timeout(
      StdDuration::from_secs(2),
      fixture
        .runtime
        .cleanup_unreferenced_workspace_blobs(workspace.clone(), 0, 100),
    )
    .await
    .context("zero orphans must not wait for an exclusive workspace lock")??;
    shared.rollback().await?;
    assert_eq!((result.scanned_blobs, result.deleted_objects, result.failed), (0, 0, 0));
    assert!(
      fixture
        .runtime
        .head_object("blob".into(), format!("{workspace}/{}", fixture.blob_key))
        .await?
        .is_some()
    );

    let (revision, fingerprint) = projection().await?;
    for timezone in ["UTC", "Asia/Shanghai", "America/New_York"] {
      let mut transaction = pool.begin().await?;
      sqlx::raw_sql(&format!("SET LOCAL TIME ZONE '{timezone}'"))
        .execute(&mut *transaction)
        .await?;
      assert!(!projection_is_stale(&mut transaction, workspace).await?, "{timezone}");
      transaction.rollback().await?;
    }
    sqlx::query(
      "UPDATE doc_blob_ref_projections SET source_fingerprint=repeat('a',64)
      WHERE workspace_id=$1 AND doc_id=$2",
    )
    .bind(workspace)
    .bind(doc)
    .execute(pool)
    .await?;
    let mut connection = pool.acquire().await?;
    assert!(projection_is_stale(&mut connection, workspace).await?);
    rebuild().await?;
    assert_eq!(projection().await?, (revision, fingerprint.clone()));
    assert!(!projection_is_stale(&mut connection, workspace).await?);

    let refs = |indices: Vec<usize>| {
      indices
        .into_iter()
        .map(|i| affine_doc_loader::BlobRef {
          blob_key: format!("blob-{i}"),
          block_id: format!("block-{i}"),
          flavour: "affine:attachment".into(),
        })
        .collect()
    };
    let count = || {
      sqlx::query_scalar::<_, i64>("SELECT count(*) FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2")
        .bind(workspace)
        .bind(doc)
        .fetch_one(pool)
    };
    for (batch, stats) in [
      (refs((0..1250).chain([0]).collect()), (1250, 1)),
      (refs((1250..1850).collect()), (600, 1250)),
    ] {
      assert_eq!(
        replace_doc_refs(
          &mut connection,
          workspace,
          doc,
          revision,
          fingerprint.split('|').next().expect("source fingerprint"),
          batch,
        )
        .await?,
        Some(stats)
      );
      assert_eq!(count().await?, stats.0);
    }
    assert!(
      replace_doc_refs(&mut connection, workspace, doc, revision, "stale", vec![])
        .await?
        .is_none()
    );
    assert_eq!(count().await?, 600);

    sqlx::query("UPDATE snapshots SET blob=blob||decode('00','hex') WHERE workspace_id=$1 AND guid=$2")
      .bind(workspace)
      .bind(doc)
      .execute(pool)
      .await?;
    assert!(projection_is_stale(&mut connection, workspace).await?);
    drop(connection);
    cleanup_blob_fixture(&fixture).await
  }
}

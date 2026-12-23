use std::{
  collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
  sync::Arc,
};

use affine_doc_loader::{
  BlobRef as ExtractedRef,
  blob_refs::{BlobRefProjectionError, MAX_SOURCE_UPDATES},
};
use chrono::{DateTime, Utc};
use sqlx::{Connection, FromRow, PgConnection, PgPool, Postgres, pool::PoolConnection};

use super::{
  RuntimeDocBlobRefsResult, RuntimeError, RuntimeResult, StorageOperation, StorageRuntime, load_current_doc_bounded_in,
  load_workspace_doc_states_in, lock_current_doc_read, merge_current_doc_with_limits, napi_error,
};
use crate::runtime::{HEAVY_PARSE_SEMAPHORE, collect_parse_memory};

pub(in crate::runtime) const PARSER_VERSION: i32 = 4;
pub(super) const CHECKPOINT_KIND: &str = "doc_blob_refs_v4";
pub(in crate::runtime) const MAX_SOURCE_BINARY_BYTES: i64 = 64 * 1024 * 1024;
pub(in crate::runtime) fn blob_source_limits(workspace_root: bool) -> y_octo::ReadLimits {
  if workspace_root {
    crate::doc::LEGACY_ROOT_READ_LIMITS
  } else {
    y_octo::ReadLimits {
      max_input_bytes: MAX_SOURCE_BINARY_BYTES as usize,
      max_content_bytes: MAX_SOURCE_BINARY_BYTES as usize,
      ..y_octo::ReadLimits::default()
    }
  }
}

fn decode_blob_doc(blob: Vec<u8>) -> Result<y_octo::ReadDoc, BlobRefProjectionError> {
  use y_octo::ReadError;
  let limits = blob_source_limits(false);
  if blob.len() > limits.max_input_bytes {
    return Err(BlobRefProjectionError::SourceTooLarge);
  }
  y_octo::ReadDoc::from_full_update_v1_with_limits(blob, limits).map_err(|error| match error {
    ReadError::IncompleteSnapshot("client clock gap") => BlobRefProjectionError::ClientClockGap,
    ReadError::IncompleteSnapshot(_) => BlobRefProjectionError::PendingDependency,
    ReadError::InvalidUpdate(_) => BlobRefProjectionError::InvalidBinary,
    ReadError::ResourceLimit(_) => BlobRefProjectionError::Unsupported,
  })
}

pub(in crate::runtime) fn live_blob_keys(blob: Vec<u8>, workspace_root: bool) -> Result<Vec<Box<str>>, &'static str> {
  let bytes = blob.len();
  let result = if workspace_root {
    crate::runtime::extract_workspace_avatar_keys_with_limits(blob, blob_source_limits(true))
  } else {
    extract_live_blob_keys(blob)
  };
  collect_parse_memory(bytes);
  result.map_err(super::blob_ref_projection_error_code)
}

fn extract_live_blob_keys(blob: Vec<u8>) -> Result<Vec<Box<str>>, BlobRefProjectionError> {
  use BlobRefProjectionError as Error;
  let doc = decode_blob_doc(blob)?;
  let Some(blocks) = doc.map("blocks") else {
    return Ok(Vec::new());
  };
  if blocks.len() > 100_000 {
    return Err(Error::TreeTooLarge);
  }

  let mut root = None;
  for (_, value) in blocks.iter() {
    let Some(block) = value.as_map() else { continue };
    if read_string(block, "sys:flavour").as_deref() == Some("affine:page")
      && root
        .replace(read_string(block, "sys:id").ok_or(Error::TreeRootInvalid)?)
        .is_some()
    {
      return Err(Error::TreeRootInvalid);
    }
  }
  let root = root.ok_or(Error::TreeRootInvalid)?;
  let mut queue = VecDeque::from([root.clone()]);
  let mut visited = HashSet::from([root]);
  let mut keys = BTreeSet::new();
  while let Some(id) = queue.pop_front() {
    let Some(block) = blocks.get(&id).and_then(|value| value.as_map()) else {
      continue;
    };
    if matches!(
      read_string(block, "sys:flavour").as_deref(),
      Some("affine:image" | "affine:attachment")
    ) && let Some(key) = read_string(block, "prop:sourceId")
    {
      if key.len() > 1024 {
        return Err(Error::KeyTooLarge);
      }
      keys.insert(key.into_boxed_str());
      if keys.len() > 10_000 {
        return Err(Error::RefCountTooLarge);
      }
    }
    if let Some(children) = block.get("sys:children").and_then(|value| value.as_array()) {
      if children.len() > 10_000 {
        return Err(Error::TreeFanoutTooLarge);
      }
      for child in children.iter() {
        let id = child
          .as_any()
          .and_then(|value| value.as_str())
          .ok_or(Error::TreeChildInvalid)?;
        if visited.insert(id.to_string()) {
          if visited.len() > 100_000 {
            return Err(Error::TreeTooLarge);
          }
          queue.push_back(id.to_string());
        }
      }
    }
  }
  Ok(keys.into_iter().collect())
}

const STREAM_BATCH_BUDGET_BYTES: i64 = 16 * 1024 * 1024;
const HISTORY_COMMIT_COUNT: usize = 8;
const HISTORY_COMMIT_BYTES: i64 = 128 * 1024 * 1024;
const DOC_BLOB_REF_INSERT_CHUNK_SIZE: usize = 500;

type HistoryLedger = BTreeMap<i64, i32>;

#[derive(FromRow)]
struct Sources {
  revision: Option<DateTime<Utc>>,
  current_revision: Option<DateTime<Utc>>,
  fingerprint: String,
  current_bytes: i64,
  updates: i64,
  history_times: Vec<DateTime<Utc>>,
  history_sizes: Vec<i32>,
  previous: Option<String>,
  parser_version: Option<i32>,
  status: Option<String>,
}

#[derive(Default)]
struct ProjectionState {
  cursor: Option<String>,
  failed_docs: i64,
  pending_docs: i64,
}

#[derive(Default)]
pub(super) struct ProjectionStats {
  pub(super) result: RuntimeDocBlobRefsResult,
  pending_docs: i64,
  #[cfg(test)]
  pub(super) history_rows_read: usize,
}

struct ProjectionLock {
  connection: Option<PoolConnection<Postgres>>,
  key: String,
}

impl ProjectionLock {
  async fn try_acquire(pool: &PgPool, workspace_id: &str, doc_id: &str) -> RuntimeResult<Option<Self>> {
    let connection = pool
      .acquire()
      .await
      .map_err(|error| RuntimeError::database("acquire blob projection connection", error))?;
    let mut lock = Self {
      connection: Some(connection),
      key: format!("doc-blob-refs-v4:{workspace_id}/{doc_id}"),
    };
    let locked = sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
      .bind(&lock.key)
      .fetch_one(&mut **lock.connection.as_mut().expect("connection held"))
      .await
      .map_err(|error| RuntimeError::database("lock document blob projection", error))?;
    if !locked {
      lock.connection.take();
      return Ok(None);
    }
    Ok(Some(lock))
  }

  fn connection(&mut self) -> &mut PgConnection {
    self.connection.as_mut().expect("connection held")
  }

  async fn release(mut self) -> RuntimeResult<()> {
    let unlocked = sqlx::query_scalar::<_, bool>("SELECT pg_advisory_unlock(hashtextextended($1,0))")
      .bind(&self.key)
      .fetch_one(&mut **self.connection.as_mut().expect("connection held"))
      .await
      .map_err(|error| RuntimeError::database("unlock document blob projection", error))?;
    if !unlocked {
      return Err(RuntimeError::invalid_state("document blob projection lock lost"));
    }
    self.connection.take();
    Ok(())
  }
}

impl Drop for ProjectionLock {
  fn drop(&mut self) {
    if let Some(connection) = self.connection.as_mut() {
      connection.close_on_drop();
    }
  }
}

pub(super) async fn retained_doc_ids(connection: &mut PgConnection, workspace_id: &str) -> RuntimeResult<Vec<String>> {
  let mut ids = load_workspace_doc_states_in(connection, workspace_id)
    .await?
    .into_iter()
    .map(|state| state.doc_id)
    .collect::<Vec<_>>();
  ids.extend(
    sqlx::query_scalar::<_, String>(
      "SELECT DISTINCT guid FROM snapshot_histories WHERE workspace_id=$1 AND expired_at > CURRENT_TIMESTAMP ORDER BY \
       guid",
    )
    .bind(workspace_id)
    .fetch_all(connection)
    .await
    .map_err(|error| RuntimeError::database("load retained history identities", error))?,
  );
  ids.sort();
  ids.dedup();
  Ok(ids)
}

pub(super) const DOC_BLOB_SOURCES_META_SQL: &str = r#"
  SELECT guid AS doc_id,updated_at AS timestamp,'snapshot'::text AS kind,octet_length(blob) AS bytes
  FROM snapshots WHERE workspace_id=$1 AND ($2::text IS NULL OR guid=$2)
  UNION ALL
  SELECT guid,created_at,'update',octet_length(blob)
  FROM updates WHERE workspace_id=$1 AND ($2::text IS NULL OR guid=$2)
  UNION ALL
  SELECT guid,timestamp,'history',octet_length(blob)
  FROM snapshot_histories
  WHERE workspace_id=$1 AND ($2::text IS NULL OR guid=$2) AND expired_at>CURRENT_TIMESTAMP
"#;
pub(super) const SOURCE_FINGERPRINT_SQL: &str = r#"
  encode(sha256(convert_to(COALESCE(string_agg(
    jsonb_build_array(kind,(extract(epoch FROM timestamp)*1000000)::bigint,bytes)::text,
    ',' ORDER BY kind,timestamp,bytes
  ),''),'UTF8')),'hex')
"#;

async fn load_sources(connection: &mut PgConnection, workspace_id: &str, doc_id: &str) -> RuntimeResult<Sources> {
  let sql = format!(
    "WITH sources AS ({DOC_BLOB_SOURCES_META_SQL}), source_meta AS (
       SELECT max(timestamp) AS revision,max(timestamp) FILTER (WHERE kind<>'history') AS current_revision,
         {SOURCE_FINGERPRINT_SQL} AS fingerprint,
         COALESCE(sum(bytes) FILTER (WHERE kind<>'history'), 0) AS current_bytes,
         count(*) FILTER (WHERE kind='update') AS updates,
         COALESCE(array_agg(timestamp ORDER BY timestamp) FILTER (WHERE kind='history'), '{{}}') AS history_times,
         COALESCE(array_agg(bytes ORDER BY timestamp) FILTER (WHERE kind='history'), '{{}}') AS history_sizes
       FROM sources
     )
     SELECT source_meta.*, CASE WHEN p.parser_version=$3 THEN p.source_fingerprint END AS previous,
       p.parser_version, p.status
     FROM source_meta LEFT JOIN doc_blob_ref_projections p ON p.workspace_id=$1 AND p.doc_id=$2"
  );
  sqlx::query_as(&sql)
    .bind(workspace_id)
    .bind(doc_id)
    .bind(PARSER_VERSION)
    .fetch_one(connection)
    .await
    .map_err(|error| RuntimeError::database("load blob projection source metadata", error))
}

fn projection_fingerprint_parts(fingerprint: Option<&str>) -> (Option<&str>, &str, &str) {
  let mut segments = fingerprint.into_iter().flat_map(|value| value.split('|'));
  let prefix = segments.next();
  let mut generation = "0";
  let mut ledger = "";
  for segment in segments {
    if let Some(value) = segment.strip_prefix("g:").filter(|value| !value.is_empty()) {
      generation = value;
    } else if let Some(value) = segment.strip_prefix("h:") {
      ledger = value;
    }
  }
  (prefix, generation, ledger)
}

fn format_projection_fingerprint(fingerprint: &str, generation: &str, history: &HistoryLedger) -> String {
  use std::fmt::Write;

  let mut result = format!("{fingerprint}|g:{generation}");
  if !history.is_empty() {
    result.push_str("|h:");
    for (index, (timestamp, bytes)) in history.iter().enumerate() {
      if index != 0 {
        result.push(',');
      }
      write!(result, "{timestamp}:{bytes}").expect("write to String");
    }
  }
  result
}

async fn upsert_projection_state(
  connection: &mut PgConnection,
  workspace_id: &str,
  doc_id: &str,
  source_revision: Option<DateTime<Utc>>,
  source_fingerprint: &str,
  status: &str,
  error_code: Option<&str>,
) -> RuntimeResult<()> {
  sqlx::query(
    r#"
    INSERT INTO doc_blob_ref_projections
      (workspace_id, doc_id, source_revision, parser_version, status, indexed_at, error_code, error_summary, source_fingerprint, attempt_count)
    VALUES ($1, $2, $3, $4, $5, CASE WHEN $5='pending' THEN NULL ELSE CURRENT_TIMESTAMP END, $6, $7, $8, CASE WHEN $5 = 'failed' THEN 1 ELSE 0 END)
    ON CONFLICT (workspace_id, doc_id) DO UPDATE
      SET source_revision = EXCLUDED.source_revision,
          source_fingerprint = EXCLUDED.source_fingerprint,
          parser_version = EXCLUDED.parser_version,
          status = EXCLUDED.status,
          indexed_at = EXCLUDED.indexed_at,
          error_code = EXCLUDED.error_code,
          error_summary = EXCLUDED.error_summary,
          attempt_count = CASE
            WHEN EXCLUDED.status = 'fresh' THEN 0
            WHEN EXCLUDED.status = 'failed' THEN doc_blob_ref_projections.attempt_count + 1
            ELSE doc_blob_ref_projections.attempt_count
          END,
          updated_at = CURRENT_TIMESTAMP
    "#,
  )
  .bind(workspace_id)
  .bind(doc_id)
  .bind(source_revision)
  .bind(PARSER_VERSION)
  .bind(status)
  .bind(error_code)
  .bind(error_code)
  .bind(source_fingerprint)
  .execute(connection)
  .await
  .map_err(|err| RuntimeError::database("Doc blob refs projection state write failed", err))?;
  Ok(())
}

async fn upsert_projection_checkpoint(
  connection: &mut PgConnection,
  workspace_id: &str,
  result: &RuntimeDocBlobRefsResult,
  pending_docs: i64,
) -> RuntimeResult<()> {
  let status = if result.next_cursor.is_some() {
    "running"
  } else if result.failed_docs != 0 || pending_docs != 0 {
    "failed"
  } else {
    "completed"
  };
  let completed = status == "completed";
  sqlx::query(
    r#"
    INSERT INTO storage_reconciliation_checkpoints
      (kind, scope, status, cursor, completed_at, metadata)
    VALUES ($6, $1, $2, $3, CASE WHEN $4 THEN CURRENT_TIMESTAMP ELSE NULL END, $5)
    ON CONFLICT (kind, scope) DO UPDATE
      SET status = EXCLUDED.status,
          cursor = EXCLUDED.cursor,
          completed_at = CASE WHEN $4 THEN CURRENT_TIMESTAMP ELSE NULL END,
          updated_at = CURRENT_TIMESTAMP,
          metadata = EXCLUDED.metadata
    "#,
  )
  .bind(workspace_id)
  .bind(status)
  .bind(serde_json::json!({ "lastDocId": result.next_cursor }))
  .bind(completed)
  .bind(serde_json::json!({
    "parserVersion": PARSER_VERSION,
    "failedDocs": result.failed_docs,
    "pendingDocs": pending_docs,
  }))
  .bind(CHECKPOINT_KIND)
  .execute(&mut *connection)
  .await
  .map_err(|err| RuntimeError::database("Doc blob refs checkpoint write failed", err))?;
  Ok(())
}

async fn load_projection_state(connection: &mut PgConnection, workspace_id: &str) -> RuntimeResult<ProjectionState> {
  let checkpoint = sqlx::query_as::<_, (String, serde_json::Value, serde_json::Value)>(
    "SELECT status, cursor, metadata FROM storage_reconciliation_checkpoints WHERE kind = $2 AND scope = $1",
  )
  .bind(workspace_id)
  .bind(CHECKPOINT_KIND)
  .fetch_optional(&mut *connection)
  .await
  .map_err(|err| RuntimeError::database("Doc blob refs checkpoint load failed", err))?;
  let Some((status, cursor, metadata)) = checkpoint else {
    return Ok(ProjectionState::default());
  };
  if status != "running" && status != "failed"
    || metadata.get("parserVersion").and_then(serde_json::Value::as_i64) != Some(i64::from(PARSER_VERSION))
  {
    return Ok(ProjectionState::default());
  }
  Ok(ProjectionState {
    cursor: cursor
      .get("lastDocId")
      .and_then(|value| value.as_str())
      .map(ToString::to_string),
    failed_docs: if status == "running" {
      metadata
        .get("failedDocs")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0)
    } else {
      0
    },
    pending_docs: if status == "running" {
      metadata
        .get("pendingDocs")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0)
    } else {
      0
    },
  })
}

pub(super) async fn purge_removed_doc_projections(
  connection: &mut PgConnection,
  workspace_id: &str,
  current_doc_ids: &[String],
) -> RuntimeResult<i64> {
  sqlx::query_scalar(
    "WITH refs AS (DELETE FROM doc_blob_refs WHERE workspace_id=$1 AND NOT (doc_id=ANY($2)) RETURNING 1), projections \
     AS (DELETE FROM doc_blob_ref_projections WHERE workspace_id=$1 AND NOT (doc_id=ANY($2))) SELECT count(*)::bigint \
     FROM refs",
  )
  .bind(workspace_id)
  .bind(current_doc_ids)
  .fetch_one(connection)
  .await
  .map_err(|error| RuntimeError::database("purge removed document projections", error))
}

async fn insert_refs(
  connection: &mut PgConnection,
  workspace_id: &str,
  doc_id: &str,
  source_revision: DateTime<Utc>,
  mut refs: Vec<ExtractedRef>,
) -> RuntimeResult<i64> {
  refs.sort_unstable_by(|left, right| {
    (&left.blob_key, &left.block_id, &left.flavour).cmp(&(&right.blob_key, &right.block_id, &right.flavour))
  });
  refs.dedup_by(|left, right| left.blob_key == right.blob_key && left.block_id == right.block_id);
  let mut written = 0;
  for chunk in refs.chunks(DOC_BLOB_REF_INSERT_CHUNK_SIZE) {
    let blob_keys = chunk
      .iter()
      .map(|reference| reference.blob_key.as_str())
      .collect::<Vec<_>>();
    let block_ids = chunk
      .iter()
      .map(|reference| reference.block_id.as_str())
      .collect::<Vec<_>>();
    let flavours = chunk
      .iter()
      .map(|reference| reference.flavour.as_str())
      .collect::<Vec<_>>();
    written += sqlx::query(
      r#"
      INSERT INTO doc_blob_refs
        (workspace_id, doc_id, blob_key, block_id, flavour, snapshot_updated_at, parser_version, status, error)
      SELECT $1, $2, r.blob_key, r.block_id, r.flavour, $6, $7, 'fresh', NULL
      FROM UNNEST($3::text[], $4::text[], $5::text[]) AS r(blob_key, block_id, flavour)
      ON CONFLICT (workspace_id, doc_id, blob_key, block_id) DO UPDATE
        SET flavour = EXCLUDED.flavour,
            snapshot_updated_at = EXCLUDED.snapshot_updated_at,
            indexed_at = CURRENT_TIMESTAMP,
            parser_version = EXCLUDED.parser_version,
            status = 'fresh',
            error = NULL
      "#,
    )
    .bind(workspace_id)
    .bind(doc_id)
    .bind(&blob_keys)
    .bind(&block_ids)
    .bind(&flavours)
    .bind(source_revision)
    .bind(PARSER_VERSION)
    .execute(&mut *connection)
    .await
    .map_err(|err| RuntimeError::database("Doc blob refs insert failed", err))?
    .rows_affected() as i64;
  }
  Ok(written)
}

fn extract_refs(blob: Vec<u8>, workspace_root: bool) -> Result<Vec<ExtractedRef>, &'static str> {
  use affine_doc_loader::blob_refs::BlobRefProjectionError as Error;

  let bytes = blob.len();
  let refs = (|| {
    if workspace_root {
      return crate::runtime::extract_workspace_avatar_keys_with_limits(blob, crate::doc::LEGACY_ROOT_READ_LIMITS).map(
        |keys| {
          keys
            .into_iter()
            .map(|key| ExtractedRef {
              blob_key: key.into_string(),
              block_id: "meta".to_string(),
              flavour: "workspace:avatar".to_string(),
            })
            .collect()
        },
      );
    }
    let doc = decode_blob_doc(blob)?;
    let mut refs = Vec::new();
    if let Some(avatar) = doc
      .map("meta")
      .and_then(|meta| read_string(meta, "avatar"))
      .filter(|key| !key.is_empty())
    {
      if avatar.len() > 1024 {
        return Err(Error::KeyTooLarge);
      }
      refs.push(ExtractedRef {
        blob_key: avatar,
        block_id: "meta".to_string(),
        flavour: "workspace:avatar".to_string(),
      });
    }
    if let Some(blocks) = doc.map("blocks") {
      if blocks.len() > 100_000 {
        return Err(Error::TreeTooLarge);
      }
      for (block_id, value) in blocks.iter() {
        let Some(block) = value.as_map() else { continue };
        let Some(flavour) = read_string(block, "sys:flavour") else {
          continue;
        };
        if !matches!(flavour.as_str(), "affine:attachment" | "affine:image") {
          continue;
        }
        let Some(blob_key) = read_string(block, "prop:sourceId") else {
          continue;
        };
        if blob_key.len() > 1024 {
          return Err(Error::KeyTooLarge);
        }
        refs.push(ExtractedRef {
          blob_key,
          block_id: block_id.to_string(),
          flavour,
        });
        if refs.len() > 10_000 {
          return Err(Error::RefCountTooLarge);
        }
      }
    }
    Ok(refs)
  })();
  collect_parse_memory(bytes);
  refs.map_err(super::blob_ref_projection_error_code)
}

fn read_string(map: y_octo::ReadMap<'_>, key: &str) -> Option<String> {
  match map.get(key)? {
    y_octo::ReadValue::Any(value) => value.as_str().map(str::to_string),
    y_octo::ReadValue::Text(value) => Some(value.to_string()),
    _ => None,
  }
}

#[allow(clippy::too_many_arguments)]
async fn history_progress(
  connection: &mut PgConnection,
  workspace_id: &str,
  doc_id: &str,
  source: &Sources,
  previous: &Option<String>,
  ledger: &HistoryLedger,
  refs: Vec<ExtractedRef>,
  blocks: &[String],
  error: Option<&str>,
) -> RuntimeResult<Option<(String, i64)>> {
  let mut tx = connection
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin history projection", error))?;
  lock_current_doc_read(&mut tx, workspace_id, doc_id).await?;
  let exists = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=$1)")
    .bind(workspace_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("check history projection workspace", error))?;
  let row = lock_projection_ledger(&mut tx, workspace_id, doc_id).await?;
  let db_fingerprint = row.as_ref().and_then(|(_, fingerprint)| fingerprint.as_deref());
  let (db_prefix, db_generation, _) = projection_fingerprint_parts(db_fingerprint);
  let (_, expected_generation, _) = projection_fingerprint_parts(previous.as_deref());
  if !exists || row.as_ref().is_some_and(|(version, _)| *version != PARSER_VERSION) {
    return Ok(None);
  }
  let prefix = if error.is_some() {
    if db_fingerprint != previous.as_deref()
      || load_sources(&mut tx, workspace_id, doc_id).await?.fingerprint != source.fingerprint
    {
      return Ok(None);
    }
    &source.fingerprint
  } else {
    if (previous.is_some() && row.is_none()) || db_generation != expected_generation {
      return Ok(None);
    }
    db_prefix.unwrap_or(&source.fingerprint)
  };
  let revision = source.revision.expect("source revision exists");
  if !blocks.is_empty() {
    sqlx::query("DELETE FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2 AND block_id=ANY($3)")
      .bind(workspace_id)
      .bind(doc_id)
      .bind(blocks)
      .execute(&mut *tx)
      .await
      .map_err(|error| RuntimeError::database("replace scanned history refs", error))?;
  }
  let written = insert_refs(&mut tx, workspace_id, doc_id, revision, refs).await?;
  let fingerprint = format_projection_fingerprint(prefix, db_generation, ledger);
  upsert_projection_state(
    &mut tx,
    workspace_id,
    doc_id,
    Some(revision),
    &fingerprint,
    if error.is_some() { "failed" } else { "pending" },
    error,
  )
  .await?;
  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit history projection", error))?;
  Ok(Some((fingerprint, written)))
}

async fn lock_projection_ledger(
  connection: &mut PgConnection,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<Option<(i32, Option<String>)>> {
  sqlx::query_as(
    "SELECT parser_version, source_fingerprint FROM doc_blob_ref_projections
     WHERE workspace_id=$1 AND doc_id=$2 FOR UPDATE",
  )
  .bind(workspace_id)
  .bind(doc_id)
  .fetch_optional(connection)
  .await
  .map_err(|error| RuntimeError::database("lock blob projection ledger", error))
}

#[allow(clippy::too_many_arguments)]
async fn finish_projection(
  connection: &mut PgConnection,
  workspace_id: &str,
  doc_id: &str,
  revision: DateTime<Utc>,
  fingerprint: &str,
  previous: &Option<String>,
  ledger: &HistoryLedger,
  refs: Vec<ExtractedRef>,
) -> RuntimeResult<Option<(i64, i64)>> {
  let mut tx = connection
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin blob ref projection", error))?;
  lock_current_doc_read(&mut tx, workspace_id, doc_id).await?;
  let current = load_sources(&mut tx, workspace_id, doc_id).await?;
  let row = lock_projection_ledger(&mut tx, workspace_id, doc_id).await?;
  if current.fingerprint != fingerprint
    || row.as_ref().is_some_and(|(version, _)| *version != PARSER_VERSION)
    || row.as_ref().and_then(|(_, fingerprint)| fingerprint.as_ref()) != previous.as_ref()
  {
    return Ok(None);
  }
  let (_, generation, _) = projection_fingerprint_parts(previous.as_deref());
  let active_blocks = ledger
    .keys()
    .map(|timestamp| format!("hist:{timestamp}"))
    .collect::<Vec<_>>();
  let deleted = sqlx::query(
    "DELETE FROM doc_blob_refs WHERE workspace_id=$1 AND doc_id=$2 AND NOT (
       parser_version=$3 AND block_id LIKE 'hist:%' AND block_id=ANY($4)
     )",
  )
  .bind(workspace_id)
  .bind(doc_id)
  .bind(PARSER_VERSION)
  .bind(&active_blocks)
  .execute(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("delete expired blob refs", error))?
  .rows_affected() as i64;
  sqlx::query(
    "UPDATE doc_blob_refs SET snapshot_updated_at=$3,parser_version=$4,status='fresh',error=NULL
     WHERE workspace_id=$1 AND doc_id=$2 AND block_id LIKE 'hist:%'",
  )
  .bind(workspace_id)
  .bind(doc_id)
  .bind(revision)
  .bind(PARSER_VERSION)
  .execute(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("publish history blob refs", error))?;
  let written = insert_refs(&mut tx, workspace_id, doc_id, revision, refs).await?;
  upsert_projection_state(
    &mut tx,
    workspace_id,
    doc_id,
    Some(revision),
    &format_projection_fingerprint(fingerprint, generation, ledger),
    "fresh",
    None,
  )
  .await?;
  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit blob ref projection", error))?;
  Ok(Some((written, deleted)))
}

#[cfg(test)]
pub(super) async fn replace_doc_refs(
  connection: &mut PgConnection,
  workspace_id: &str,
  doc_id: &str,
  revision: DateTime<Utc>,
  fingerprint: &str,
  refs: Vec<ExtractedRef>,
) -> RuntimeResult<Option<(i64, i64)>> {
  let previous = load_sources(connection, workspace_id, doc_id).await?.previous;
  finish_projection(
    connection,
    workspace_id,
    doc_id,
    revision,
    fingerprint,
    &previous,
    &HistoryLedger::new(),
    refs,
  )
  .await
}

pub(super) async fn rebuild_doc_blob_refs_inner(
  pool: &PgPool,
  workspace_id: &str,
  doc_id: &str,
  expected_source_revision: Option<i64>,
) -> RuntimeResult<ProjectionStats> {
  rebuild_doc_blob_refs_before_publish(
    pool,
    workspace_id,
    doc_id,
    expected_source_revision,
    std::future::ready(()),
  )
  .await
}

pub(super) async fn rebuild_doc_blob_refs_before_publish(
  pool: &PgPool,
  workspace_id: &str,
  doc_id: &str,
  expected_source_revision: Option<i64>,
  before_publish: impl Future<Output = ()>,
) -> RuntimeResult<ProjectionStats> {
  let mut stats = ProjectionStats::default();
  stats.result.scanned_docs = 1;
  let source = {
    let mut connection = pool
      .acquire()
      .await
      .map_err(|error| RuntimeError::database("acquire blob projection connection", error))?;
    load_sources(&mut connection, workspace_id, doc_id).await?
  };
  if skip_projection(&source, expected_source_revision, &mut stats) {
    return Ok(stats);
  }
  let permit = Arc::new(
    HEAVY_PARSE_SEMAPHORE
      .acquire()
      .await
      .expect("heavy parse semaphore stays open"),
  );
  let Some(mut lock) = ProjectionLock::try_acquire(pool, workspace_id, doc_id).await? else {
    stats.pending_docs = 1;
    return Ok(stats);
  };
  let result = rebuild_locked(
    lock.connection(),
    workspace_id,
    doc_id,
    expected_source_revision,
    permit,
    before_publish,
    stats,
  )
  .await;
  lock.release().await?;
  result
}

fn skip_projection(source: &Sources, expected: Option<i64>, stats: &mut ProjectionStats) -> bool {
  if source.revision.is_none() {
    return true;
  }
  if expected.is_some_and(|expected| {
    source
      .current_revision
      .is_none_or(|ts| ts.timestamp_millis() != expected)
  }) {
    stats.pending_docs = 1;
    return true;
  }
  if source
    .previous
    .as_deref()
    .and_then(|previous| previous.split('|').next())
    == Some(source.fingerprint.as_str())
  {
    match source.status.as_deref() {
      Some("fresh") => return true,
      Some("failed") => {
        stats.result.failed_docs = 1;
        return true;
      }
      _ => {}
    }
  }
  false
}

async fn rebuild_locked(
  connection: &mut PgConnection,
  workspace_id: &str,
  doc_id: &str,
  expected_source_revision: Option<i64>,
  permit: Arc<tokio::sync::SemaphorePermit<'static>>,
  before_publish: impl Future<Output = ()>,
  mut stats: ProjectionStats,
) -> RuntimeResult<ProjectionStats> {
  let source = load_sources(connection, workspace_id, doc_id).await?;
  if skip_projection(&source, expected_source_revision, &mut stats) {
    return Ok(stats);
  }
  let source = if source.parser_version.is_some_and(|version| version != PARSER_VERSION) {
    let mut tx = connection
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin blob projection version update", error))?;
    lock_current_doc_read(&mut tx, workspace_id, doc_id).await?;
    sqlx::query(
      "UPDATE doc_blob_ref_projections SET parser_version=$3,status='pending',indexed_at=NULL,
      source_fingerprint=$4,error_code=NULL,error_summary=NULL,updated_at=clock_timestamp()
      WHERE workspace_id=$1 AND doc_id=$2 AND parser_version<>$3",
    )
    .bind(workspace_id)
    .bind(doc_id)
    .bind(PARSER_VERSION)
    .bind(format!("dirty:{}|g:0", uuid::Uuid::new_v4().simple()))
    .execute(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("update blob projection version", error))?;
    let source = load_sources(&mut tx, workspace_id, doc_id).await?;
    tx.commit()
      .await
      .map_err(|error| RuntimeError::database("commit blob projection version update", error))?;
    if skip_projection(&source, expected_source_revision, &mut stats) {
      return Ok(stats);
    }
    source
  } else {
    source
  };
  let revision = source.revision.expect("source revision exists");
  let mut previous = source.previous.clone();
  let (_, _, ledger) = projection_fingerprint_parts(previous.as_deref());
  let mut indexed: HistoryLedger = ledger
    .split(',')
    .filter_map(|entry| {
      let (timestamp, bytes) = entry.split_once(':')?;
      Some((timestamp.parse().ok()?, bytes.parse().ok()?))
    })
    .collect();
  let histories = source
    .history_times
    .iter()
    .copied()
    .zip(source.history_sizes.iter().copied())
    .collect::<Vec<_>>();
  let delta = histories
    .iter()
    .filter(|(timestamp, bytes)| indexed.get(&timestamp.timestamp_micros()) != Some(bytes))
    .copied()
    .collect::<Vec<_>>();
  let workspace_root = workspace_id == doc_id;
  let max_current_bytes = if workspace_root {
    crate::doc::LEGACY_ROOT_MAX_INPUT_BYTES as i64
  } else {
    MAX_SOURCE_BINARY_BYTES
  };
  let preflight_error = (source.current_bytes > max_current_bytes
    || source.updates > MAX_SOURCE_UPDATES
    || delta
      .iter()
      .any(|(_, bytes)| i64::from(*bytes) > MAX_SOURCE_BINARY_BYTES))
  .then_some("source_too_large");
  if let Some(error) = preflight_error {
    if history_progress(
      connection,
      workspace_id,
      doc_id,
      &source,
      &previous,
      &indexed,
      Vec::new(),
      &[],
      Some(error),
    )
    .await?
    .is_some()
    {
      stats.result.failed_docs = 1;
    } else {
      stats.pending_docs = 1;
    }
    return Ok(stats);
  }
  let mut completed_bytes = 0;
  let mut refs = Vec::new();
  let mut blocks = Vec::new();
  let mut remaining = delta.as_slice();
  while !remaining.is_empty() {
    let mut failure = None;
    let mut batch_count = 1;
    let mut batch_bytes = i64::from(remaining[0].1);
    for (_, size) in remaining[1..].iter().take(HISTORY_COMMIT_COUNT - blocks.len() - 1) {
      if batch_bytes + i64::from(*size) > STREAM_BATCH_BUDGET_BYTES {
        break;
      }
      batch_count += 1;
      batch_bytes += i64::from(*size);
    }
    let (batch, rest) = remaining.split_at(batch_count);
    remaining = rest;
    let (timestamps, sizes): (Vec<_>, Vec<_>) = batch.iter().copied().unzip();
    let blobs = sqlx::query_as::<_, (DateTime<Utc>, Vec<u8>)>(
      "SELECT h.timestamp,h.blob FROM snapshot_histories h
       JOIN unnest($3::timestamptz[],$4::integer[]) AS expected(timestamp,bytes) USING (timestamp)
       WHERE h.workspace_id=$1 AND h.guid=$2 AND h.expired_at>CURRENT_TIMESTAMP
         AND octet_length(h.blob)=expected.bytes
       ORDER BY h.timestamp",
    )
    .bind(workspace_id)
    .bind(doc_id)
    .bind(timestamps)
    .bind(sizes)
    .fetch_all(&mut *connection)
    .await
    .map_err(|error| RuntimeError::database("load blob projection history batch", error))?;
    #[cfg(test)]
    {
      stats.history_rows_read += blobs.len();
    }
    let parsed = crate::blocking::spawn(Arc::clone(&permit), move || {
      blobs
        .into_iter()
        .map(|(ts, blob)| {
          let bytes = blob.len() as i32;
          let refs = extract_refs(blob, workspace_root).map(|mut refs| {
            let block_id = format!("hist:{}", ts.timestamp_micros());
            for reference in &mut refs {
              reference.block_id.clone_from(&block_id);
              reference.flavour = "history:blob".to_string();
            }
            refs
          });
          (ts.timestamp_micros(), bytes, refs)
        })
        .collect::<Vec<_>>()
    })
    .await
    .map_err(|error| RuntimeError::invalid_state(format!("history blob projection failed: {error}")))?;
    for (timestamp, bytes, result) in parsed {
      match result {
        Ok(found) => {
          indexed.insert(timestamp, bytes);
          blocks.push(format!("hist:{timestamp}"));
          completed_bytes += i64::from(bytes);
          refs.extend(found);
        }
        Err(error) => {
          failure = Some(error);
          break;
        }
      }
    }
    if blocks.len() >= HISTORY_COMMIT_COUNT
      || completed_bytes >= HISTORY_COMMIT_BYTES
      || remaining.is_empty()
      || failure.is_some()
    {
      let Some((fingerprint, written)) = history_progress(
        connection,
        workspace_id,
        doc_id,
        &source,
        &previous,
        &indexed,
        std::mem::take(&mut refs),
        &blocks,
        failure,
      )
      .await?
      else {
        stats.pending_docs = 1;
        return Ok(stats);
      };
      previous = Some(fingerprint);
      stats.result.refs_written += written;
      blocks.clear();
      completed_bytes = 0;
      if failure.is_some() {
        stats.result.failed_docs = 1;
        return Ok(stats);
      }
    }
  }

  let current =
    match load_current_doc_bounded_in(connection, workspace_id, doc_id, max_current_bytes, MAX_SOURCE_UPDATES).await {
      Ok((snapshot, updates)) => crate::blocking::spawn(Arc::clone(&permit), move || {
        let doc =
          merge_current_doc_with_limits(snapshot, updates, &blob_source_limits(workspace_root)).map_err(|error| {
            match error {
              RuntimeError::CurrentDocLimit => "source_too_large",
              _ => "invalid_binary_corrupt",
            }
          })?;
        doc.map_or_else(|| Ok(Vec::new()), |doc| extract_refs(doc.blob, workspace_root))
      })
      .await
      .map_err(|error| RuntimeError::invalid_state(format!("current blob projection failed: {error}")))?,
      Err(RuntimeError::CurrentDocLimit) => Err("source_too_large"),
      Err(error) => return Err(error),
    };

  let current = match current {
    Ok(mut refs) => {
      for reference in &mut refs {
        if reference.block_id.starts_with("hist:") || reference.block_id.starts_with("cur:") {
          reference.block_id.insert_str(0, "cur:");
        }
      }
      refs
    }
    Err(error) => {
      if history_progress(
        connection,
        workspace_id,
        doc_id,
        &source,
        &previous,
        &indexed,
        Vec::new(),
        &[],
        Some(error),
      )
      .await?
      .is_some()
      {
        stats.result.failed_docs = 1;
      } else {
        stats.pending_docs = 1;
      }
      return Ok(stats);
    }
  };
  let active: HistoryLedger = histories
    .into_iter()
    .map(|(ts, bytes)| (ts.timestamp_micros(), bytes))
    .collect();
  if active
    .iter()
    .any(|(timestamp, bytes)| indexed.get(timestamp) != Some(bytes))
  {
    stats.pending_docs = 1;
    return Ok(stats);
  }
  before_publish.await;
  let Some((written, deleted)) = finish_projection(
    connection,
    workspace_id,
    doc_id,
    revision,
    &source.fingerprint,
    &previous,
    &active,
    current,
  )
  .await?
  else {
    stats.pending_docs = 1;
    return Ok(stats);
  };
  stats.result.parsed_docs = 1;
  stats.result.refs_written += written;
  stats.result.refs_deleted = deleted;
  Ok(stats)
}

#[napi_derive::napi]
impl StorageRuntime {
  #[napi]
  pub async fn rebuild_doc_blob_refs(
    &self,
    workspace_id: String,
    doc_id: String,
    source_revision: i64,
  ) -> napi::Result<RuntimeDocBlobRefsResult> {
    let pool = self.pool().await?;
    Ok(
      rebuild_doc_blob_refs_inner(&pool, &workspace_id, &doc_id, Some(source_revision))
        .await?
        .result,
    )
  }

  #[napi]
  pub async fn rebuild_workspace_doc_blob_refs(
    &self,
    workspace_id: String,
    limit: i64,
  ) -> napi::Result<RuntimeDocBlobRefsResult> {
    if limit <= 0 {
      return Err(napi_error("doc blob refs rebuild limit must be positive"));
    }
    let pool = self.pool().await?;
    let (doc_ids, state) = {
      let mut connection = pool
        .acquire()
        .await
        .map_err(|error| RuntimeError::database("acquire workspace projection connection", error))?;
      let doc_ids = retained_doc_ids(&mut connection, &workspace_id).await?;
      let state = load_projection_state(&mut connection, &workspace_id).await?;
      (doc_ids, state)
    };
    let doc_ids = doc_ids
      .into_iter()
      .filter(|doc_id| state.cursor.as_ref().is_none_or(|cursor| doc_id > cursor))
      .collect::<Vec<_>>();
    let has_more = doc_ids.len() > limit as usize;
    let mut total = ProjectionStats::default();
    total.result.failed_docs = state.failed_docs;
    total.pending_docs = state.pending_docs;
    let mut last_doc_id = None;
    for doc_id in doc_ids.into_iter().take(limit as usize) {
      last_doc_id = Some(doc_id.clone());
      let stats = rebuild_doc_blob_refs_inner(&pool, &workspace_id, &doc_id, None).await?;
      total.result.scanned_docs += stats.result.scanned_docs;
      total.result.parsed_docs += stats.result.parsed_docs;
      total.result.refs_written += stats.result.refs_written;
      total.result.refs_deleted += stats.result.refs_deleted;
      total.result.failed_docs += stats.result.failed_docs;
      total.pending_docs += stats.pending_docs;
    }
    if has_more {
      total.result.next_cursor = last_doc_id;
    }
    let mut operation = StorageOperation::acquire(&pool, &workspace_id, None).await?;
    if !has_more && total.result.failed_docs == 0 && total.pending_docs == 0 {
      let current_doc_ids = retained_doc_ids(operation.connection(), &workspace_id).await?;
      total.result.refs_deleted +=
        purge_removed_doc_projections(operation.connection(), &workspace_id, &current_doc_ids).await?;
    }
    upsert_projection_checkpoint(operation.connection(), &workspace_id, &total.result, total.pending_docs).await?;
    operation.release().await?;
    Ok(total.result)
  }
}

#[cfg(test)]
mod tests {
  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a freshly migrated PostgreSQL database"]
  async fn blob_history_failure_cannot_publish_against_changed_sources() -> anyhow::Result<()> {
    let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let workspace = format!("history-cas-{}", uuid::Uuid::new_v4());
    let doc = "doc";
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query(
      "INSERT INTO snapshots(workspace_id,guid,updated_at,blob) VALUES($1,$2,to_timestamp(1),decode('0000','hex'))",
    )
    .bind(&workspace)
    .bind(doc)
    .execute(&pool)
    .await?;
    let mut connection = pool.acquire().await?;
    let source = load_sources(&mut connection, &workspace, doc).await?;
    assert!(source.previous.is_none());
    sqlx::query(
      "INSERT INTO snapshot_histories(workspace_id,guid,timestamp,expired_at,blob)
       VALUES($1,$2,to_timestamp(2),CURRENT_TIMESTAMP + interval '1 day',decode('ff','hex'))",
    )
    .bind(&workspace)
    .bind(doc)
    .execute(&mut *connection)
    .await?;
    let stale = history_progress(
      &mut connection,
      &workspace,
      doc,
      &source,
      &None,
      &HistoryLedger::new(),
      Vec::new(),
      &[],
      Some("invalid_binary_corrupt"),
    )
    .await?;
    assert!(stale.is_none());
    sqlx::query("DELETE FROM snapshot_histories WHERE workspace_id=$1")
      .bind(&workspace)
      .execute(&mut *connection)
      .await?;
    let restored = load_sources(&mut connection, &workspace, doc).await?;
    assert_eq!(restored.fingerprint, source.fingerprint);
    assert!(restored.status.is_none());
    drop(connection);
    let rebuilt = rebuild_doc_blob_refs_inner(&pool, &workspace, doc, None).await?;
    assert_eq!((rebuilt.result.parsed_docs, rebuilt.result.failed_docs), (1, 0));
    sqlx::query("DELETE FROM doc_blob_ref_projections WHERE workspace_id=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace)
      .execute(&pool)
      .await?;
    Ok(())
  }

  #[tokio::test]
  #[ignore = "requires DATABASE_URL and a freshly migrated PostgreSQL database"]
  async fn history_progress_survives_current_writes_and_fences_history_writes() -> anyhow::Result<()> {
    use crate::runtime::backend_runtime::invalidate_doc_blob_projection_with_history;
    let _guard = crate::runtime::migrations::DATABASE_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    let doc = "doc";
    let blob = block_doc("affine:attachment", false, false, 0);
    for (existing, history_changed) in [(false, false), (true, false), (true, true)] {
      let workspace = format!("history-generation-{}", uuid::Uuid::new_v4());
      sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
        .bind(&workspace)
        .execute(&pool)
        .await?;
      sqlx::query(
        "INSERT INTO snapshots(workspace_id,guid,updated_at,blob)
        VALUES($1,$2,to_timestamp(1),decode('0000','hex'))",
      )
      .bind(&workspace)
      .bind(doc)
      .execute(&pool)
      .await?;
      sqlx::query(
        "INSERT INTO snapshot_histories(workspace_id,guid,timestamp,expired_at,blob)
        SELECT $1,$2,to_timestamp(ts),CURRENT_TIMESTAMP + interval '1 day',$3 FROM generate_series(2,3) ts",
      )
      .bind(&workspace)
      .bind(doc)
      .bind(&blob)
      .execute(&pool)
      .await?;
      if existing {
        let mut tx = pool.begin().await?;
        lock_current_doc_read(&mut tx, &workspace, doc).await?;
        invalidate_doc_blob_projection_with_history(&mut tx, &workspace, doc, false, None).await?;
        tx.commit().await?;
      }
      let mut connection = pool.acquire().await?;
      let source = load_sources(&mut connection, &workspace, doc).await?;
      assert_eq!(source.previous.is_some(), existing);
      let mut tx = pool.begin().await?;
      lock_current_doc_read(&mut tx, &workspace, doc).await?;
      let evicted = if history_changed {
        sqlx::query("DELETE FROM snapshot_histories WHERE workspace_id=$1 AND guid=$2 AND timestamp=to_timestamp(2)")
          .bind(&workspace)
          .bind(doc)
          .execute(&mut *tx)
          .await?;
        sqlx::query(
          "INSERT INTO snapshot_histories(workspace_id,guid,timestamp,expired_at,blob)
          VALUES($1,$2,to_timestamp(2),CURRENT_TIMESTAMP + interval '1 day',$3)",
        )
        .bind(&workspace)
        .bind(doc)
        .bind(&blob)
        .execute(&mut *tx)
        .await?;
        Some(2_000_000)
      } else {
        sqlx::query("UPDATE snapshots SET updated_at=to_timestamp(4) WHERE workspace_id=$1 AND guid=$2")
          .bind(&workspace)
          .bind(doc)
          .execute(&mut *tx)
          .await?;
        None
      };
      invalidate_doc_blob_projection_with_history(&mut tx, &workspace, doc, false, evicted).await?;
      tx.commit().await?;
      let ledger = HistoryLedger::from([(2_000_000, blob.len() as i32), (3_000_000, blob.len() as i32)]);
      let blocks = ledger.keys().map(|ts| format!("hist:{ts}")).collect::<Vec<_>>();
      let refs = blocks
        .iter()
        .map(|block_id| ExtractedRef {
          blob_key: "attachment".into(),
          block_id: block_id.clone(),
          flavour: "history:blob".into(),
        })
        .collect();
      let progress = history_progress(
        &mut connection,
        &workspace,
        doc,
        &source,
        &source.previous,
        &ledger,
        refs,
        &blocks,
        None,
      )
      .await?;
      let current = load_sources(&mut connection, &workspace, doc).await?;
      let (prefix, generation, _) = projection_fingerprint_parts(current.previous.as_deref());
      assert!(prefix.is_some_and(|prefix| prefix.starts_with("dirty:")));
      assert_eq!(generation != "0", history_changed);
      assert_eq!(current.status.as_deref(), Some("pending"));
      assert_eq!(progress.map(|(_, written)| written), (!history_changed).then_some(2));
      drop(connection);
      let rebuilt = rebuild_doc_blob_refs_inner(&pool, &workspace, doc, None).await?;
      assert_eq!(
        (rebuilt.result.parsed_docs, rebuilt.history_rows_read),
        (1, if history_changed { 2 } else { 0 })
      );
      let fresh = sqlx::query_scalar::<_, String>(
        "SELECT status FROM doc_blob_ref_projections WHERE workspace_id=$1 AND doc_id=$2",
      )
      .bind(&workspace)
      .bind(doc)
      .fetch_one(&pool)
      .await?;
      assert_eq!(fresh, "fresh");
      for table in [
        "doc_blob_refs",
        "doc_blob_ref_projections",
        "snapshot_histories",
        "snapshots",
      ] {
        sqlx::query(&format!("DELETE FROM {table} WHERE workspace_id=$1"))
          .bind(&workspace)
          .execute(&pool)
          .await?;
      }
      sqlx::query("DELETE FROM workspaces WHERE id=$1")
        .bind(&workspace)
        .execute(&pool)
        .await?;
    }
    Ok(())
  }

  use y_octo::{Any, Doc, DocOptions};

  use super::*;

  fn block_doc(flavour: &str, nested: bool, deleted: bool, payload_bytes: usize) -> Vec<u8> {
    let doc = Doc::with_options(DocOptions::default().auto_gc(false));
    let mut blocks = doc.get_or_create_map("blocks").unwrap();
    let mut block = doc.create_map().unwrap();
    block.insert("sys:flavour".to_string(), flavour).unwrap();
    block.insert("prop:sourceId".to_string(), "attachment").unwrap();
    if nested {
      let mut props = doc.create_map().unwrap();
      props.insert("prop:sourceId".to_string(), "nested").unwrap();
      block.insert("props".to_string(), props).unwrap();
      let mut children = doc.create_array().unwrap();
      children.push("attachment").unwrap();
      block.insert("sys:children".to_string(), children).unwrap();
    }
    blocks.insert("hist:15".to_string(), block).unwrap();
    if deleted {
      blocks.remove("hist:15");
    }
    if payload_bytes > 0 {
      doc
        .get_or_create_map("padding")
        .unwrap()
        .insert("bytes".to_string(), Any::Binary(vec![0; payload_bytes]))
        .unwrap();
    }
    doc.encode_update_v1().unwrap()
  }

  #[test]
  fn streaming_blob_extractor_matches_existing_reference_semantics() {
    let gap = Doc::with_client(73);
    let mut map = gap.get_or_create_map("blocks").unwrap();
    map.insert("first".to_string(), "first").unwrap();
    let state = gap.get_state_vector();
    map.insert("second".to_string(), "second").unwrap();
    let gap = gap.encode_state_as_update_v1(&state).unwrap();
    let mut fixtures = Vec::from([
      ("empty", vec![0, 0]),
      ("invalid", vec![0xff]),
      ("clock gap", gap),
      ("deleted", block_doc("affine:attachment", false, true, 0)),
      ("nested", block_doc("affine:image", true, false, 0)),
    ]);
    for flavour in [
      "affine:image",
      "affine:attachment",
      "affine:bookmark",
      "affine:embed",
      "affine:surface",
    ] {
      fixtures.push((flavour, block_doc(flavour, false, false, 0)));
    }
    fn keys(mut refs: Vec<ExtractedRef>) -> Vec<(String, String, String)> {
      refs.sort_unstable_by(|left, right| {
        (&left.blob_key, &left.block_id, &left.flavour).cmp(&(&right.blob_key, &right.block_id, &right.flavour))
      });
      refs
        .into_iter()
        .map(|item| (item.blob_key, item.block_id, item.flavour))
        .collect()
    }
    for (name, blob) in fixtures {
      let expected = affine_doc_loader::blob_refs::extract_blob_refs(blob.clone())
        .map(keys)
        .map_err(super::super::blob_ref_projection_error_code);
      let actual = extract_refs(blob, false).map(keys);
      assert_eq!(actual, expected, "{name}");
    }
  }

  #[test]
  fn streaming_blob_extractor_accepts_twenty_one_mib_and_rejects_oversized_source() {
    let blob = block_doc("affine:attachment", false, false, 21 * 1024 * 1024);
    let refs = extract_refs(blob, false).unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].blob_key, "attachment");
    assert_eq!(
      extract_refs(vec![0; MAX_SOURCE_BINARY_BYTES as usize + 1], false).err(),
      Some("blob_ref_source_too_large"),
    );
  }
}

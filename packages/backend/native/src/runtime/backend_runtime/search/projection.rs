use std::{
  collections::HashMap,
  sync::{Arc, LazyLock},
};

use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio::sync::Semaphore;

#[cfg(test)]
use super::blocking;
#[cfg(test)]
use crate::runtime::storage_runtime::load_current_doc_bounded_in;
use crate::{
  permission::doc_role_allows,
  runtime::{
    RuntimeError, RuntimeResult, collect_parse_memory,
    storage_runtime::{CurrentDoc, CurrentDocUpdate, merge_current_doc},
  },
};

const MAX_LUCENE_KEYWORD_BYTES: usize = 32_000;
pub(super) const MAX_PREFETCH_BATCH_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ProjectionInput {
  pub(super) workspace_id: String,
  pub(super) doc_id: String,
  pub(super) payload: Value,
}

pub(super) struct ProjectedSearchOutput {
  pub(super) document: ProjectionInput,
  pub(super) blocks: Vec<ProjectionInput>,
  pub(super) empty_projected: bool,
}

pub(super) struct PrefetchedDocSource {
  pub(super) workspace_id: String,
  pub(super) doc_id: String,
  pub(super) snapshot: Option<CurrentDoc>,
  pub(super) updates: Vec<CurrentDocUpdate>,
  pub(super) created_at: DateTime<Utc>,
  pub(super) updated_at: DateTime<Utc>,
  pub(super) created_by: Option<String>,
  pub(super) updated_by: Option<String>,
  pub(super) acl: RuntimeResult<AclFields>,
}

pub(super) struct BatchPrefetchResult {
  pub(super) missing_source: Vec<(String, String)>,
  pub(super) too_large: Vec<(String, String)>,
  pub(super) deferred_over_batch_cap: Vec<(String, String)>,
  pub(super) admitted: Vec<PrefetchedDocSource>,
}

pub(super) enum BatchProjectionOutcome {
  Projected {
    workspace_id: String,
    doc_id: String,
    output: ProjectedSearchOutput,
  },
  MissingSource {
    workspace_id: String,
    doc_id: String,
  },
  PermanentFailure {
    workspace_id: String,
    doc_id: String,
    failure_code: String,
    reason: String,
  },
}

static SEARCH_PROJECTION_SLOT: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
  Arc::new(Semaphore::new(
    std::thread::available_parallelism()
      .map(|n| n.get().clamp(2, 8))
      .unwrap_or(4),
  ))
});

pub(super) fn is_empty_doc_blob(blob: &[u8]) -> bool {
  blob.is_empty() || blob == [0, 0]
}

pub(super) fn truncate_keyword(value: &str) -> String {
  if value.len() <= MAX_LUCENE_KEYWORD_BYTES {
    return value.to_string();
  }
  let mut end = MAX_LUCENE_KEYWORD_BYTES;
  while end > 0 && !value.is_char_boundary(end) {
    end -= 1;
  }
  value[..end].to_string()
}

pub(super) fn classify_source_error(error: &RuntimeError) -> &'static str {
  match error {
    RuntimeError::CurrentDocLimit => "source_too_large",
    RuntimeError::SearchSourceInvalid(message) => {
      if message.contains("exceeds size limit") {
        "source_too_large"
      } else if message.contains("cyclic block parent") {
        "cyclic_block_parent"
      } else if message.contains("Current doc update") || message.contains("invalid_binary") {
        "invalid_yjs_binary"
      } else if message.contains("document role") {
        "invalid_acl_role"
      } else if message.contains("document projection failed") {
        "projection_parser_error"
      } else {
        "other_source_invalid"
      }
    }
    _ => "other_source_invalid",
  }
}

fn merge_search_source(
  snapshot: Option<CurrentDoc>,
  updates: Vec<CurrentDocUpdate>,
) -> RuntimeResult<Option<CurrentDoc>> {
  if snapshot.is_none() && updates.is_empty() {
    return Ok(None);
  }
  let all_empty = snapshot.as_ref().is_none_or(|doc| is_empty_doc_blob(&doc.blob))
    && updates.iter().all(|update| is_empty_doc_blob(&update.blob));
  if all_empty {
    let (updated_at, updated_by) = snapshot
      .iter()
      .map(|doc| (doc.updated_at, &doc.updated_by))
      .chain(updates.iter().map(|update| (update.created_at, &update.created_by)))
      .max_by_key(|(timestamp, _)| *timestamp)
      .expect("non-empty source");
    return Ok(Some(CurrentDoc {
      blob: vec![0, 0],
      updated_at,
      updated_by: updated_by.clone(),
    }));
  }
  let snapshot = snapshot.map(|mut doc| {
    if doc.blob.is_empty() {
      doc.blob = vec![0, 0];
    }
    doc
  });
  let updates = updates
    .into_iter()
    .filter(|update| !update.blob.is_empty())
    .collect::<Vec<_>>();
  merge_current_doc(snapshot, updates).map_err(|error| match error {
    RuntimeError::InvalidState(message) => RuntimeError::SearchSourceInvalid(message),
    RuntimeError::CurrentDocLimit => RuntimeError::SearchSourceInvalid("document source exceeds size limit".into()),
    error => error,
  })
}

struct ProjectedDocContent {
  title: String,
  version: u8,
  source_hash: String,
  units: Vec<affine_doc_loader::DocumentSearchUnit>,
  empty_projected: bool,
}

fn project_current_blob(blob: Vec<u8>, doc_id: String, revision: i64) -> RuntimeResult<ProjectedDocContent> {
  if is_empty_doc_blob(&blob) {
    return Ok(ProjectedDocContent {
      title: String::new(),
      version: 1,
      source_hash: revision.to_string(),
      units: Vec::new(),
      empty_projected: true,
    });
  }
  match affine_doc_loader::project_document_search(blob, doc_id, revision.to_string()) {
    Ok(projection) => Ok(ProjectedDocContent {
      title: projection.title,
      version: projection.version,
      source_hash: projection.source_hash,
      units: projection.units,
      empty_projected: false,
    }),
    Err(error) => {
      let message = error.to_string();
      if message.contains("blocks map not found") {
        Ok(ProjectedDocContent {
          title: String::new(),
          version: 1,
          source_hash: revision.to_string(),
          units: Vec::new(),
          empty_projected: true,
        })
      } else {
        Err(RuntimeError::SearchSourceInvalid(format!(
          "document projection failed: {message}"
        )))
      }
    }
  }
}

#[allow(clippy::too_many_arguments)]
fn build_projection_output(
  workspace_id: &str,
  doc_id: &str,
  projection: ProjectedDocContent,
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  created_by: Option<&str>,
  updated_by: Option<&str>,
  acl: &AclFields,
) -> RuntimeResult<ProjectedSearchOutput> {
  if workspace_id.len() > MAX_LUCENE_KEYWORD_BYTES || doc_id.len() > MAX_LUCENE_KEYWORD_BYTES {
    return Err(RuntimeError::SearchSourceInvalid(
      "workspace_id or doc_id exceeds Lucene keyword byte limit".to_string(),
    ));
  }
  let created_by_kw = truncate_keyword(created_by.unwrap_or_default());
  let updated_by_kw = truncate_keyword(updated_by.unwrap_or_default());
  let document_payload = with_acl(
    json!({
      "workspace_id": workspace_id,
      "workspace_token": super::exact_token(workspace_id),
      "doc_id": doc_id,
      "doc_token": super::exact_token(doc_id),
      "title": projection.title,
      "summary": projection.units.iter().map(|unit| unit.text.as_str()).collect::<Vec<_>>().join("\n").chars().take(1000).collect::<String>(),
      "created_by_user_id": created_by_kw,
      "updated_by_user_id": updated_by_kw,
      "created_at": created_at.timestamp_millis(),
      "updated_at": updated_at.timestamp_millis(),
    }),
    acl,
  );
  let document = input(workspace_id, doc_id, document_payload);
  let source_hash_kw = truncate_keyword(&projection.source_hash);
  let blocks = projection
    .units
    .into_iter()
    .map(|unit| {
      let raw_block_id = unit.block_id.clone().unwrap_or_else(|| unit.unit_id.clone());
      let block_id_kw = truncate_keyword(&raw_block_id);
      let unit_id_kw = truncate_keyword(&unit.unit_id);
      let element_id_kw = unit.element_id.as_deref().map(truncate_keyword);
      let frame_id_kw = unit.frame_id.as_deref().map(truncate_keyword);
      let source_block_id_kw = unit.block_id.as_deref().map(truncate_keyword);
      let blob_kw = unit.blob_id.as_deref().map(truncate_keyword);
      let ref_doc_id_kw = unit
        .ref_doc_ids
        .iter()
        .map(|value| truncate_keyword(value))
        .collect::<Vec<_>>();
      let flavour_kw = truncate_keyword(&format!("affine:{}", unit.unit_type));
      let parent_flavour_kw = unit.parent_flavour.as_deref().map(truncate_keyword);
      let parent_block_id_kw = unit.parent_block_id.as_deref().map(truncate_keyword);
      let visibility_value = match serde_json::to_value(unit.visibility).unwrap_or(Value::Null) {
        Value::String(value) => Value::String(truncate_keyword(&value)),
        other => other,
      };
      let payload = with_acl(
        json!({
          "workspace_id": workspace_id,
          "workspace_token": super::exact_token(workspace_id),
          "doc_id": doc_id,
          "doc_token": super::exact_token(doc_id),
          "block_id": block_id_kw,
          "block_token": super::exact_token(&raw_block_id),
          "unit_id": unit_id_kw,
          "projection_version": projection.version,
          "source_hash": source_hash_kw,
          "visibility": visibility_value,
          "element_id": element_id_kw,
          "frame_id": frame_id_kw,
          "source_block_id": source_block_id_kw,
          "blob": blob_kw,
          "ref_doc_id": ref_doc_id_kw,
          "ref": unit.refs,
          "content": unit.text,
          "flavour": flavour_kw,
          "parent_flavour": parent_flavour_kw,
          "parent_block_id": parent_block_id_kw,
          "additional": unit.additional,
          "created_by_user_id": created_by_kw,
          "updated_by_user_id": updated_by_kw,
          "created_at": created_at.timestamp_millis(),
          "updated_at": updated_at.timestamp_millis(),
        }),
        acl,
      );
      input(workspace_id, doc_id, payload)
    })
    .collect();
  Ok(ProjectedSearchOutput {
    document,
    blocks,
    empty_projected: projection.empty_projected,
  })
}

#[cfg(test)]
pub(in crate::runtime::backend_runtime) async fn project_current_doc<T: Send + 'static>(
  pool: &PgPool,
  workspace_id: &str,
  doc_id: &str,
  project: impl FnOnce(CurrentDoc) -> RuntimeResult<T> + Send + 'static,
) -> RuntimeResult<Option<T>> {
  let permit = SEARCH_PROJECTION_SLOT
    .acquire()
    .await
    .map_err(|error| RuntimeError::invalid_state(format!("search projection admission failed: {error}")))?;
  let source_error = |error| match error {
    RuntimeError::CurrentDocLimit => RuntimeError::SearchSourceInvalid("document source exceeds size limit".into()),
    error => error,
  };
  let (snapshot, updates) = {
    let mut connection = pool
      .acquire()
      .await
      .map_err(|error| RuntimeError::database("acquire search projection connection", error))?;
    load_current_doc_bounded_in(
      &mut connection,
      workspace_id,
      doc_id,
      crate::doc::WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS.max_input_bytes as i64,
      i64::MAX,
    )
    .await
    .map_err(source_error)?
  };
  blocking::spawn(permit, move || {
    let bytes =
      snapshot.as_ref().map_or(0, |doc| doc.blob.len()) + updates.iter().map(|update| update.blob.len()).sum::<usize>();
    let current = merge_search_source(snapshot, updates);
    let projected = current.and_then(|current| current.map(project).transpose());
    collect_parse_memory(bytes);
    projected
  })
  .await
  .map_err(|error| RuntimeError::invalid_state(format!("search projection task failed: {error}")))?
}

pub(super) async fn project_document(
  pool: &PgPool,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<Option<(ProjectionInput, Vec<ProjectionInput>)>> {
  let key = [(workspace_id.to_string(), doc_id.to_string())];
  let prefetch = prefetch_documents_batch(pool, &key, usize::MAX).await?;
  if !prefetch.too_large.is_empty() {
    return Err(RuntimeError::SearchSourceInvalid(
      "document source exceeds size limit".to_string(),
    ));
  }
  if prefetch.admitted.is_empty() {
    return Ok(None);
  }
  match project_prefetched_batch(prefetch.admitted).await.into_iter().next() {
    Some(BatchProjectionOutcome::Projected { output, .. }) => Ok(Some((output.document, output.blocks))),
    Some(BatchProjectionOutcome::MissingSource { .. }) | None => Ok(None),
    Some(BatchProjectionOutcome::PermanentFailure { reason, .. }) => Err(RuntimeError::SearchSourceInvalid(reason)),
  }
}

pub(super) async fn prefetch_documents_batch(
  pool: &PgPool,
  docs: &[(String, String)],
  max_batch_bytes: usize,
) -> RuntimeResult<BatchPrefetchResult> {
  if docs.is_empty() {
    return Ok(BatchPrefetchResult {
      missing_source: Vec::new(),
      too_large: Vec::new(),
      deferred_over_batch_cap: Vec::new(),
      admitted: Vec::new(),
    });
  }
  let max_doc_bytes = crate::doc::WORKSPACE_LIFECYCLE_MIGRATION_READ_LIMITS.max_input_bytes as i64;
  let ws_ids = docs.iter().map(|(ws, _)| ws.clone()).collect::<Vec<_>>();
  let doc_ids = docs.iter().map(|(_, doc)| doc.clone()).collect::<Vec<_>>();

  let size_rows = sqlx::query(
    r#"WITH requested AS (
         SELECT workspace_id, doc_id, ord
         FROM unnest($1::text[], $2::text[]) WITH ORDINALITY AS t(workspace_id, doc_id, ord)
       ), snap_sizes AS (
         SELECT r.workspace_id, r.doc_id, count(s.guid) AS cnt, COALESCE(sum(octet_length(s.blob)), 0)::bigint AS bytes
         FROM requested r
         LEFT JOIN snapshots s ON s.workspace_id = r.workspace_id AND s.guid = r.doc_id
         GROUP BY r.workspace_id, r.doc_id
       ), upd_sizes AS (
         SELECT r.workspace_id, r.doc_id, count(u.guid) AS cnt, COALESCE(sum(octet_length(u.blob)), 0)::bigint AS bytes
         FROM requested r
         LEFT JOIN updates u ON u.workspace_id = r.workspace_id AND u.guid = r.doc_id
         GROUP BY r.workspace_id, r.doc_id
       )
       SELECT r.workspace_id, r.doc_id,
              (COALESCE(ss.cnt, 0) + COALESCE(us.cnt, 0))::bigint AS row_count,
              (COALESCE(ss.bytes, 0) + COALESCE(us.bytes, 0))::bigint AS total_bytes
       FROM requested r
       LEFT JOIN snap_sizes ss ON ss.workspace_id = r.workspace_id AND ss.doc_id = r.doc_id
       LEFT JOIN upd_sizes us ON us.workspace_id = r.workspace_id AND us.doc_id = r.doc_id
       ORDER BY r.ord"#,
  )
  .bind(&ws_ids)
  .bind(&doc_ids)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("prefetch search document sizes", error))?;

  let mut missing_source = Vec::new();
  let mut too_large = Vec::new();
  let mut deferred_over_batch_cap = Vec::new();
  let mut admitted_keys = Vec::new();
  let mut batch_bytes = 0usize;

  for row in size_rows {
    let workspace_id: String = row
      .try_get("workspace_id")
      .map_err(|error| RuntimeError::database("decode prefetched workspace", error))?;
    let doc_id: String = row
      .try_get("doc_id")
      .map_err(|error| RuntimeError::database("decode prefetched doc", error))?;
    let row_count: i64 = row
      .try_get("row_count")
      .map_err(|error| RuntimeError::database("decode prefetched row count", error))?;
    let total_bytes: i64 = row
      .try_get("total_bytes")
      .map_err(|error| RuntimeError::database("decode prefetched byte count", error))?;
    if row_count == 0 {
      missing_source.push((workspace_id, doc_id));
      continue;
    }
    if total_bytes > max_doc_bytes {
      too_large.push((workspace_id, doc_id));
      continue;
    }
    let bytes = total_bytes.max(0) as usize;
    if !admitted_keys.is_empty() && batch_bytes.saturating_add(bytes) > max_batch_bytes {
      deferred_over_batch_cap.push((workspace_id, doc_id));
      continue;
    }
    batch_bytes = batch_bytes.saturating_add(bytes);
    admitted_keys.push((workspace_id, doc_id));
  }

  if admitted_keys.is_empty() {
    return Ok(BatchPrefetchResult {
      missing_source,
      too_large,
      deferred_over_batch_cap,
      admitted: Vec::new(),
    });
  }

  let admitted_ws = admitted_keys.iter().map(|(ws, _)| ws.clone()).collect::<Vec<_>>();
  let admitted_docs = admitted_keys.iter().map(|(_, doc)| doc.clone()).collect::<Vec<_>>();

  let snap_rows = sqlx::query(
    r#"SELECT s.workspace_id, s.guid, s.blob, s.created_at, s.updated_at, s.created_by, s.updated_by
       FROM snapshots s
       JOIN unnest($1::text[], $2::text[]) AS r(workspace_id, doc_id)
         ON s.workspace_id = r.workspace_id AND s.guid = r.doc_id"#,
  )
  .bind(&admitted_ws)
  .bind(&admitted_docs)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("batch prefetch search snapshots", error))?;

  let upd_rows = sqlx::query(
    r#"SELECT u.workspace_id, u.guid, u.blob, u.created_at, u.created_by
       FROM updates u
       JOIN unnest($1::text[], $2::text[]) AS r(workspace_id, doc_id)
         ON u.workspace_id = r.workspace_id AND u.guid = r.doc_id
       ORDER BY u.workspace_id, u.guid, u.created_at ASC"#,
  )
  .bind(&admitted_ws)
  .bind(&admitted_docs)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("batch prefetch search updates", error))?;

  let policy_rows = sqlx::query(
    r#"SELECT r.workspace_id, r.doc_id,
              coalesce(dp.visibility, 'private') AS visibility,
              dp.public_role,
              coalesce(dp.member_default_role, wp.member_default_doc_role, 'manager') AS member_default_role
       FROM unnest($1::text[], $2::text[]) AS r(workspace_id, doc_id)
       LEFT JOIN workspace_access_policies wp ON wp.workspace_id = r.workspace_id
       LEFT JOIN doc_access_policies dp ON dp.workspace_id = r.workspace_id AND dp.doc_id = r.doc_id"#,
  )
  .bind(&admitted_ws)
  .bind(&admitted_docs)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("batch prefetch search policies", error))?;

  let grant_rows = sqlx::query(
    r#"SELECT g.workspace_id, g.doc_id, g.principal_id, g.role
       FROM doc_grants g
       JOIN unnest($1::text[], $2::text[]) AS r(workspace_id, doc_id)
         ON g.workspace_id = r.workspace_id AND g.doc_id = r.doc_id
       WHERE g.principal_type = 'user'
       ORDER BY g.workspace_id, g.doc_id, g.principal_id, g.role"#,
  )
  .bind(&admitted_ws)
  .bind(&admitted_docs)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("batch prefetch search grants", error))?;

  type SnapRow = (Vec<u8>, DateTime<Utc>, DateTime<Utc>, Option<String>, Option<String>);
  let mut snapshots: HashMap<(String, String), SnapRow> = HashMap::with_capacity(snap_rows.len());
  for row in snap_rows {
    let ws: String = row
      .try_get("workspace_id")
      .map_err(|error| RuntimeError::database("decode snapshot workspace", error))?;
    let guid: String = row
      .try_get("guid")
      .map_err(|error| RuntimeError::database("decode snapshot guid", error))?;
    let blob: Vec<u8> = row
      .try_get("blob")
      .map_err(|error| RuntimeError::database("decode snapshot blob", error))?;
    let created_at: DateTime<Utc> = row
      .try_get("created_at")
      .map_err(|error| RuntimeError::database("decode snapshot created_at", error))?;
    let updated_at: DateTime<Utc> = row
      .try_get("updated_at")
      .map_err(|error| RuntimeError::database("decode snapshot updated_at", error))?;
    let created_by: Option<String> = row
      .try_get("created_by")
      .map_err(|error| RuntimeError::database("decode snapshot created_by", error))?;
    let updated_by: Option<String> = row
      .try_get("updated_by")
      .map_err(|error| RuntimeError::database("decode snapshot updated_by", error))?;
    snapshots.insert((ws, guid), (blob, created_at, updated_at, created_by, updated_by));
  }

  let mut updates_map: HashMap<(String, String), Vec<CurrentDocUpdate>> = HashMap::new();
  for row in upd_rows {
    let ws: String = row
      .try_get("workspace_id")
      .map_err(|error| RuntimeError::database("decode update workspace", error))?;
    let guid: String = row
      .try_get("guid")
      .map_err(|error| RuntimeError::database("decode update guid", error))?;
    let blob: Vec<u8> = row
      .try_get("blob")
      .map_err(|error| RuntimeError::database("decode update blob", error))?;
    let created_at: DateTime<Utc> = row
      .try_get("created_at")
      .map_err(|error| RuntimeError::database("decode update created_at", error))?;
    let created_by: Option<String> = row
      .try_get("created_by")
      .map_err(|error| RuntimeError::database("decode update created_by", error))?;
    updates_map.entry((ws, guid)).or_default().push(CurrentDocUpdate {
      blob,
      created_at,
      created_by,
    });
  }

  let mut policies: HashMap<(String, String), (String, Option<String>, String)> =
    HashMap::with_capacity(policy_rows.len());
  for row in policy_rows {
    let ws: String = row
      .try_get("workspace_id")
      .map_err(|error| RuntimeError::database("decode policy workspace", error))?;
    let doc: String = row
      .try_get("doc_id")
      .map_err(|error| RuntimeError::database("decode policy doc", error))?;
    let visibility: String = row
      .try_get("visibility")
      .map_err(|error| RuntimeError::database("decode policy visibility", error))?;
    let public_role: Option<String> = row
      .try_get("public_role")
      .map_err(|error| RuntimeError::database("decode policy public_role", error))?;
    let member_default_role: String = row
      .try_get("member_default_role")
      .map_err(|error| RuntimeError::database("decode policy member_default_role", error))?;
    policies.insert((ws, doc), (visibility, public_role, member_default_role));
  }

  let mut grants_map: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
  for row in grant_rows {
    let ws: String = row
      .try_get("workspace_id")
      .map_err(|error| RuntimeError::database("decode grant workspace", error))?;
    let doc: String = row
      .try_get("doc_id")
      .map_err(|error| RuntimeError::database("decode grant doc", error))?;
    let principal_id: String = row
      .try_get("principal_id")
      .map_err(|error| RuntimeError::database("decode grant principal", error))?;
    let role: String = row
      .try_get("role")
      .map_err(|error| RuntimeError::database("decode grant role", error))?;
    grants_map.entry((ws, doc)).or_default().push((principal_id, role));
  }

  let mut admitted = Vec::with_capacity(admitted_keys.len());
  for key in admitted_keys {
    let snap = snapshots.remove(&key);
    let updates = updates_map.remove(&key).unwrap_or_default();
    if snap.is_none() && updates.is_empty() {
      missing_source.push(key);
      continue;
    }
    let mut created_at: Option<DateTime<Utc>> = None;
    let mut updated_at: Option<DateTime<Utc>> = None;
    let mut created_by: Option<String> = None;
    let mut updated_by: Option<String> = None;

    let current_snap = if let Some((blob, s_created, s_updated, s_created_by, s_updated_by)) = snap {
      created_at = Some(s_created);
      updated_at = Some(s_updated);
      created_by = s_created_by;
      updated_by = s_updated_by.clone();
      Some(CurrentDoc {
        blob,
        updated_at: s_updated,
        updated_by: s_updated_by,
      })
    } else {
      None
    };
    for update in &updates {
      if created_at.is_none_or(|current| update.created_at < current) {
        created_at = Some(update.created_at);
        created_by = update.created_by.clone();
      }
      if updated_at.is_none_or(|current| update.created_at > current) {
        updated_at = Some(update.created_at);
        updated_by = update.created_by.clone();
      }
    }

    let acl = (|| {
      let (visibility, public_role, member_default_role) = policies
        .remove(&key)
        .unwrap_or_else(|| ("private".to_string(), None, "manager".to_string()));
      let public_readable = if visibility == "public" {
        match public_role.as_deref() {
          Some(role) => readable_role(role, "public")?,
          None => false,
        }
      } else {
        false
      };
      let member_default_readable = readable_role(&member_default_role, "member default")?;
      let doc_grants = grants_map.remove(&key).unwrap_or_default();
      let mut read_user_ids = Vec::with_capacity(doc_grants.len());
      for (principal_id, role) in doc_grants {
        if readable_role(&role, "grant")? {
          read_user_ids.push(principal_id);
        }
      }
      Ok(AclFields {
        public_readable,
        member_default_readable,
        read_user_ids,
      })
    })();

    admitted.push(PrefetchedDocSource {
      workspace_id: key.0,
      doc_id: key.1,
      snapshot: current_snap,
      updates,
      created_at: created_at.expect("admitted doc has timestamp"),
      updated_at: updated_at.expect("admitted doc has timestamp"),
      created_by,
      updated_by,
      acl,
    });
  }

  Ok(BatchPrefetchResult {
    missing_source,
    too_large,
    deferred_over_batch_cap,
    admitted,
  })
}

pub(super) async fn project_prefetched_batch(sources: Vec<PrefetchedDocSource>) -> Vec<BatchProjectionOutcome> {
  if sources.is_empty() {
    return Vec::new();
  }
  let futures = sources.into_iter().map(|source| async move {
    let workspace_id = source.workspace_id;
    let doc_id = source.doc_id;
    let acl = match source.acl {
      Ok(acl) => acl,
      Err(error) => {
        return BatchProjectionOutcome::PermanentFailure {
          workspace_id,
          doc_id,
          failure_code: classify_source_error(&error).to_string(),
          reason: error.to_string(),
        };
      }
    };
    let Ok(permit) = Arc::clone(&SEARCH_PROJECTION_SLOT).acquire_owned().await else {
      return BatchProjectionOutcome::PermanentFailure {
        workspace_id,
        doc_id,
        failure_code: "other_source_invalid".to_string(),
        reason: "search projection admission failed".to_string(),
      };
    };
    let ws = workspace_id.clone();
    let doc = doc_id.clone();
    let snapshot = source.snapshot;
    let updates = source.updates;
    let created_at = source.created_at;
    let updated_at = source.updated_at;
    let created_by = source.created_by;
    let updated_by = source.updated_by;

    let result = tokio::task::spawn_blocking(move || {
      let _permit = permit;
      let bytes = snapshot.as_ref().map_or(0, |doc| doc.blob.len())
        + updates.iter().map(|update| update.blob.len()).sum::<usize>();
      let outcome = match merge_search_source(snapshot, updates) {
        Ok(None) => Ok(None),
        Ok(Some(current)) => {
          let revision = current.updated_at.timestamp_millis();
          project_current_blob(current.blob, doc.clone(), revision).and_then(|projected| {
            build_projection_output(
              &ws,
              &doc,
              projected,
              created_at,
              updated_at,
              created_by.as_deref(),
              updated_by.as_deref(),
              &acl,
            )
            .map(Some)
          })
        }
        Err(error) => Err(error),
      };
      collect_parse_memory(bytes);
      outcome
    })
    .await;

    match result {
      Ok(Ok(Some(output))) => BatchProjectionOutcome::Projected {
        workspace_id,
        doc_id,
        output,
      },
      Ok(Ok(None)) => BatchProjectionOutcome::MissingSource { workspace_id, doc_id },
      Ok(Err(error)) => BatchProjectionOutcome::PermanentFailure {
        workspace_id,
        doc_id,
        failure_code: classify_source_error(&error).to_string(),
        reason: error.to_string(),
      },
      Err(error) => BatchProjectionOutcome::PermanentFailure {
        workspace_id,
        doc_id,
        failure_code: "other_source_invalid".to_string(),
        reason: format!("search projection task panicked: {error}"),
      },
    }
  });
  join_all(futures).await
}

fn readable_role(role: &str, source: &str) -> RuntimeResult<bool> {
  doc_role_allows(role, "Doc.Read")
    .map_err(|_| RuntimeError::SearchSourceInvalid(format!("invalid {source} document role")))
}

#[derive(Default)]
pub(super) struct AclFields {
  public_readable: bool,
  member_default_readable: bool,
  read_user_ids: Vec<String>,
}

fn with_acl(mut payload: Value, acl: &AclFields) -> Value {
  let object = payload.as_object_mut().expect("search projection payload is an object");
  object.insert("acl_public_readable".to_string(), json!(acl.public_readable));
  object.insert(
    "acl_member_default_readable".to_string(),
    json!(acl.member_default_readable),
  );
  let mut tokens = acl
    .read_user_ids
    .iter()
    .map(|user_id| super::exact_token(user_id))
    .collect::<Vec<_>>();
  if acl.member_default_readable {
    tokens.push("member".to_string());
  }
  if acl.public_readable {
    tokens.push("public".to_string());
  }
  object.insert("acl_read_tokens".to_string(), json!(tokens));
  payload
}

fn input(workspace_id: &str, doc_id: &str, payload: Value) -> ProjectionInput {
  ProjectionInput {
    workspace_id: workspace_id.to_string(),
    doc_id: doc_id.to_string(),
    payload,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn canceled_caller_keeps_projection_slot_until_computation_finishes() {
    let _guard = super::super::SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
      .bind(&id)
      .bind(affine_doc_loader::build_full_doc("test", "body", &id).unwrap())
      .execute(&pool)
      .await
      .unwrap();

    let permits = SEARCH_PROJECTION_SLOT.available_permits();
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let (release, release_rx) = std::sync::mpsc::channel::<()>();
    let first_pool = pool.clone();
    let first_id = id.clone();
    let first = tokio::spawn(async move {
      project_current_doc(&first_pool, &first_id, &first_id, move |_| {
        started.send(()).unwrap();
        release_rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        Ok(())
      })
      .await
    });
    started_rx.await.unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    assert_eq!(SEARCH_PROJECTION_SLOT.available_permits(), permits - 1);
    release.send(()).unwrap();
    let all_permits = tokio::time::timeout(
      std::time::Duration::from_secs(5),
      SEARCH_PROJECTION_SLOT.acquire_many(u32::try_from(permits).unwrap()),
    )
    .await
    .unwrap()
    .unwrap();
    drop(all_permits);
    sqlx::query("DELETE FROM snapshots WHERE workspace_id=$1 AND guid=$1")
      .bind(&id)
      .execute(&pool)
      .await
      .unwrap();
  }

  #[test]
  fn invalid_acl_role_is_a_permanent_search_source_error() {
    let error = readable_role("future-role", "grant").unwrap_err();
    assert!(matches!(error, RuntimeError::SearchSourceInvalid(_)));
    assert!(error.is_permanent_search_source());
  }
}

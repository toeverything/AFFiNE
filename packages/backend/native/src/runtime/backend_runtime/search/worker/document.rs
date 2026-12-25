use std::{
  collections::{HashMap, HashSet},
  sync::atomic::Ordering,
  time::Instant,
};

use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{
  ActiveGeneration, BOOST_AVAILABLE_AT, BatchProjectionOutcome, BulkBatchResult, DOCUMENT_LEASE_SECONDS,
  DOCUMENT_PROJECTION_FAILED, MAX_PREFETCH_BATCH_BYTES, ProjectionInput, SearchChange, SearchObservability,
  SearchProvider, SearchTable as ProviderTable, classify_source_error, is_lifecycle_activation_active,
  is_ordinary_workspace_doc, load_workspace_active_inventory, prefetch_documents_batch, project_document,
  project_prefetched_batch, projection_external_id, provider_payload, truncate_utf8_bytes,
};
use crate::{
  runtime::{RuntimeError, RuntimeResult},
  search_index::EmbeddedSearchIndex,
};

#[derive(Clone, Debug)]
struct BatchDocumentClaim {
  workspace_id: String,
  doc_id: String,
  fence: i64,
  target_source_version: i64,
  target_source_exists: bool,
  target_permission_version: i64,
}

#[derive(Default, Debug)]
pub(super) struct BatchPublishStats {
  pub(super) published: usize,
  pub(super) missing_converged: usize,
  pub(super) failed: usize,
  pub(super) retryable: usize,
}

pub(super) async fn upsert_document(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<()> {
  let ordinary = is_ordinary_workspace_doc(workspace_id, doc_id);
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin search document enqueue", error))?;
  sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('search-projection-generation', 0))")
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("lock search document enqueue", error))?;
  let updated = sqlx::query(
    r#"UPDATE search_projection.document_states state
       SET target_source_exists=state.target_source_exists AND $4, target_permission_version=GREATEST(state.target_permission_version,workspace.required_permission_version),
           available_at=CASE WHEN state.last_error IS NULL THEN now() ELSE state.available_at END, updated_at=now()
       FROM search_projection.workspace_states workspace
       WHERE state.generation_id=$1 AND state.workspace_id=$2 AND state.doc_id=$3
         AND workspace.generation_id=state.generation_id AND workspace.workspace_id=state.workspace_id"#,
  )
  .bind(generation.id)
  .bind(workspace_id)
  .bind(doc_id)
  .bind(ordinary)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("refresh search document target", error))?
  .rows_affected();
  if updated == 0 {
    sqlx::query(
      r#"INSERT INTO search_projection.document_states
         (generation_id,workspace_id,doc_id,target_source_version,target_source_exists,target_permission_version)
         SELECT $1,$2,$3,nextval('search_projection.source_mutation_version'),
                $4 AND (EXISTS(SELECT 1 FROM snapshots WHERE workspace_id=$2 AND guid=$3) OR EXISTS(SELECT 1 FROM updates WHERE workspace_id=$2 AND guid=$3)),
                required_permission_version
         FROM search_projection.workspace_states
         WHERE generation_id=$1 AND workspace_id=$2"#,
    )
    .bind(generation.id)
    .bind(workspace_id)
    .bind(doc_id)
    .bind(ordinary)
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("enqueue search document", error))?;
  }
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit search document enqueue", error))?;

  let stats = publish_documents_batch(
    pool,
    embedded,
    remote,
    generation,
    None,
    &[(workspace_id.to_string(), doc_id.to_string())],
  )
  .await?;
  if stats.published > 0 || stats.missing_converged > 0 || stats.failed > 0 || stats.retryable > 0 {
    return Ok(());
  }

  // Already published in PG: repair missing/mismatched provider rows
  // (anti-entropy path).
  let published = sqlx::query_as::<_, (i64, bool, i64)>(
    r#"SELECT target_source_version,target_source_exists,target_permission_version
       FROM search_projection.document_states
       WHERE generation_id=$1 AND workspace_id=$2 AND doc_id=$3
         AND target_source_version=published_source_version
         AND target_source_exists=published_source_exists
         AND target_permission_version=published_permission_version
         AND (lease_expires_at IS NULL OR lease_expires_at <= now())"#,
  )
  .bind(generation.id)
  .bind(workspace_id)
  .bind(doc_id)
  .fetch_optional(pool)
  .await
  .map_err(|error| RuntimeError::database("load published search repair tuple", error))?;
  let Some((source_version, true, permission_version)) = published else {
    return Ok(());
  };
  if !ordinary {
    return Ok(());
  }
  let repair: RuntimeResult<()> = async {
    let Some((document, blocks)) = project_document(pool, workspace_id, doc_id).await? else {
      return Ok(());
    };
    let mut changes = Vec::with_capacity(blocks.len() + 1);
    changes.push(change(
      document,
      generation,
      source_version,
      permission_version,
      ProviderTable::Doc,
    )?);
    for block in blocks {
      changes.push(change(
        block,
        generation,
        source_version,
        permission_version,
        ProviderTable::Block,
      )?);
    }
    apply_changes(embedded, remote, generation, changes).await
  }
  .await;
  match repair {
    Ok(()) => Ok(()),
    Err(error) if error.is_permanent_search_source() => {
      let failure_code = classify_source_error(&error);
      let compact = error.to_string().replace(['\n', '\r'], " ");
      let compact = truncate_utf8_bytes(&compact, 256);
      eprintln!(
        "[search_projection] level=warn event=document_projection_failed generation_id={} workspace_id={workspace_id} \
         doc_id={doc_id} failure_code={failure_code} reason={compact}",
        generation.id
      );
      sqlx::query(
        r#"UPDATE search_projection.document_states
           SET last_error=$6, available_at='infinity'::timestamptz,
               claim_fence=NULL, lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
           WHERE generation_id=$1 AND workspace_id=$2 AND doc_id=$3
             AND target_source_version=$4 AND target_source_exists=true
             AND target_permission_version=$5
             AND (lease_expires_at IS NULL OR lease_expires_at<=now())"#,
      )
      .bind(generation.id)
      .bind(workspace_id)
      .bind(doc_id)
      .bind(source_version)
      .bind(permission_version)
      .bind(DOCUMENT_PROJECTION_FAILED)
      .execute(pool)
      .await
      .map_err(|error| RuntimeError::database("mark repaired search document failed", error))?;
      Ok(())
    }
    Err(error) => Err(error),
  }
}

pub(super) async fn publish_documents_batch(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  observability: Option<&SearchObservability>,
  docs: &[(String, String)],
) -> RuntimeResult<BatchPublishStats> {
  if docs.is_empty() {
    return Ok(BatchPublishStats::default());
  }
  let mut seen = HashSet::with_capacity(docs.len());
  let mut unique_docs = Vec::with_capacity(docs.len());
  for (ws, doc) in docs {
    let key = (ws.clone(), doc.clone());
    if seen.insert(key.clone()) {
      unique_docs.push(key);
    }
  }

  let claim_started = Instant::now();
  let claimed = claim_documents_batch(pool, generation.id, &unique_docs).await?;
  if let Some(obs) = observability {
    obs.stages.claim.record(claim_started.elapsed());
  }
  if claimed.is_empty() {
    return Ok(BatchPublishStats::default());
  }

  let mut active_claims: HashMap<(String, String), BatchDocumentClaim> = HashMap::with_capacity(claimed.len());
  for claim in claimed {
    active_claims.insert((claim.workspace_id.clone(), claim.doc_id.clone()), claim);
  }

  let result =
    publish_claimed_documents_inner(pool, embedded, remote, generation, observability, &mut active_claims).await;

  if !active_claims.is_empty() {
    let remaining = active_claims.into_values().collect::<Vec<_>>();
    let _ = release_document_claims_batch(pool, generation.id, &remaining, 0).await;
  }
  result
}

async fn publish_claimed_documents_inner(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  observability: Option<&SearchObservability>,
  active_claims: &mut HashMap<(String, String), BatchDocumentClaim>,
) -> RuntimeResult<BatchPublishStats> {
  let mut stats = BatchPublishStats::default();
  let mut non_ordinary_claims = Vec::new();
  let mut deleted_claims = Vec::new();
  let mut candidate_keys = Vec::new();

  let all_keys = active_claims.keys().cloned().collect::<Vec<_>>();
  for key in all_keys {
    let claim = &active_claims[&key];
    if !is_ordinary_workspace_doc(&claim.workspace_id, &claim.doc_id) {
      if let Some(claim) = active_claims.remove(&key) {
        non_ordinary_claims.push(claim);
      }
    } else if !claim.target_source_exists {
      if let Some(claim) = active_claims.remove(&key) {
        deleted_claims.push(claim);
      }
    } else {
      candidate_keys.push(key);
    }
  }

  if !non_ordinary_claims.is_empty() {
    if let Some(obs) = observability {
      obs
        .documents_non_ordinary_skipped
        .fetch_add(non_ordinary_claims.len() as u64, Ordering::Relaxed);
    }
    converge_non_ordinary_or_trashed_batch(pool, generation.id, &non_ordinary_claims).await?;
    stats.missing_converged += non_ordinary_claims.len();
  }

  if !deleted_claims.is_empty() {
    let commit_started = Instant::now();
    // 1. Regardless of prior published_source_exists, ALWAYS delete rows with
    //    no snapshots/updates so a future snapshot upload hits INSERT in the v5
    //    trigger (which never flips target_source_exists from false back to
    //    true on UPDATE). Read-side retain_canonically_visible is 100%
    //    fail-closed without the document_states row, and Stale/anti-entropy
    //    cleans old provider rows.
    let deleted_keys = delete_missing_source_rows_and_advance_permissions(pool, generation.id, &deleted_claims).await?;
    if !deleted_keys.is_empty() {
      if let Some(obs) = observability {
        obs
          .documents_missing_source_converged
          .fetch_add(deleted_keys.len() as u64, Ordering::Relaxed);
      }
      stats.missing_converged += deleted_keys.len();
    }

    // 2. Any remaining deleted_claims still have snapshots or updates in PG.
    //    Distinguish:
    //    - Active in workspace inventory -> concurrent fresh snapshot arrived
    //      while v5 trigger kept target_source_exists = false; wake
    //      workspace_states + release doc lease so inventory restores it.
    //    - Not active in inventory (trashed migrated page or removed from
    //      legacy meta.pages) -> complete cleanly with published_source_exists
    //      = false.
    let remaining_deleted = deleted_claims
      .into_iter()
      .filter(|claim| !deleted_keys.contains(&(claim.workspace_id.clone(), claim.doc_id.clone())))
      .collect::<Vec<_>>();
    if !remaining_deleted.is_empty() {
      let mut by_ws: HashMap<String, Vec<BatchDocumentClaim>> = HashMap::new();
      for claim in remaining_deleted {
        by_ws.entry(claim.workspace_id.clone()).or_default().push(claim);
      }
      let mut repopulated_ws = Vec::new();
      let mut repopulated_claims = Vec::new();
      let mut release_only_claims = Vec::new();
      let mut to_complete_deleted = Vec::new();
      for (ws_id, ws_claims) in by_ws {
        match load_workspace_active_inventory(pool, &ws_id).await {
          Ok(inventory) => {
            let mut ws_has_repopulated = false;
            for claim in ws_claims {
              if inventory.docs.contains_key(&claim.doc_id) {
                ws_has_repopulated = true;
                repopulated_claims.push(claim);
              } else {
                to_complete_deleted.push(claim);
              }
            }
            if ws_has_repopulated {
              repopulated_ws.push(ws_id);
            }
          }
          Err(error) if error.is_permanent_search_source() => {
            repopulated_ws.push(ws_id);
            release_only_claims.extend(ws_claims);
          }
          Err(error) => return Err(error),
        }
      }
      if !repopulated_ws.is_empty() {
        sqlx::query(
          r#"UPDATE search_projection.workspace_states
             SET pending_scope=CASE WHEN pending_scope='permission' THEN 'permission' ELSE 'workspace' END,
                 target_root_revision=nextval('search_projection.source_mutation_version'),
                 claim_fence=nextval('search_projection.claim_fence'),
                 lease_owner=NULL,
                 lease_expires_at=NULL,
                 progress=NULL,
                 available_at=CASE WHEN covered THEN $3::timestamptz ELSE LEAST(available_at, now()) END,
                 updated_at=now()
             WHERE generation_id=$1 AND workspace_id=ANY($2)
               AND last_error IS NULL"#,
        )
        .bind(generation.id)
        .bind(&repopulated_ws)
        .bind(BOOST_AVAILABLE_AT)
        .execute(pool)
        .await
        .map_err(|error| RuntimeError::database("wake repopulated search workspaces", error))?;
      }
      if !repopulated_claims.is_empty() {
        release_document_claims_batch(pool, generation.id, &repopulated_claims, 0).await?;
      }
      if !release_only_claims.is_empty() {
        release_document_claims_batch(pool, generation.id, &release_only_claims, 0).await?;
      }
      if !to_complete_deleted.is_empty() {
        complete_documents_batch(pool, generation.id, &to_complete_deleted).await?;
        stats.published += to_complete_deleted.len();
      }
    }
    if let Some(obs) = observability {
      obs.stages.commit.record(commit_started.elapsed());
    }
  }

  if candidate_keys.is_empty() {
    return Ok(stats);
  }

  // Filter out trashed/deleted pages in migrated workspaces so they never hit
  // ES briefly.
  let trashed_keys = find_trashed_migrated_docs(pool, &candidate_keys).await?;
  if !trashed_keys.is_empty() {
    let mut trashed_claims = Vec::with_capacity(trashed_keys.len());
    candidate_keys.retain(|key| {
      if trashed_keys.contains(key) {
        if let Some(claim) = active_claims.remove(key) {
          trashed_claims.push(claim);
        }
        false
      } else {
        true
      }
    });
    if !trashed_claims.is_empty() {
      converge_non_ordinary_or_trashed_batch(pool, generation.id, &trashed_claims).await?;
      stats.missing_converged += trashed_claims.len();
    }
  }

  let mut remaining_keys = candidate_keys;
  while !remaining_keys.is_empty() {
    let prefetch_started = Instant::now();
    let prefetch = prefetch_documents_batch(pool, &remaining_keys, MAX_PREFETCH_BATCH_BYTES).await?;
    if let Some(obs) = observability {
      obs.stages.prefetch.record(prefetch_started.elapsed());
    }

    let mut missing_claims = Vec::new();
    for key in prefetch.missing_source {
      if let Some(claim) = active_claims.remove(&key) {
        missing_claims.push(claim);
      }
    }

    let mut permanent_failures: Vec<(BatchDocumentClaim, String, String)> = Vec::new();
    for key in prefetch.too_large {
      if let Some(claim) = active_claims.remove(&key) {
        permanent_failures.push((
          claim,
          "source_too_large".to_string(),
          "document source exceeds size limit".to_string(),
        ));
      }
    }

    let next_keys = prefetch.deferred_over_batch_cap;

    let project_started = Instant::now();
    let projected = project_prefetched_batch(prefetch.admitted).await;
    if let Some(obs) = observability {
      obs.stages.project.record(project_started.elapsed());
    }

    let mut batch_changes = Vec::new();
    let mut ready_keys = Vec::new();
    let mut empty_count = 0u64;

    for outcome in projected {
      match outcome {
        BatchProjectionOutcome::Projected {
          workspace_id,
          doc_id,
          output,
        } => {
          let key = (workspace_id, doc_id);
          let Some(claim) = active_claims.get(&key) else {
            continue;
          };
          if output.empty_projected {
            empty_count += 1;
          }
          let doc_change = change(
            output.document,
            generation,
            claim.target_source_version,
            claim.target_permission_version,
            ProviderTable::Doc,
          );
          let mut doc_changes = Vec::with_capacity(output.blocks.len() + 1);
          match doc_change {
            Ok(doc_change) => doc_changes.push(doc_change),
            Err(error) => {
              if let Some(claim) = active_claims.remove(&key) {
                permanent_failures.push((claim, classify_source_error(&error).to_string(), error.to_string()));
              }
              continue;
            }
          }
          let mut block_err = None;
          for block in output.blocks {
            match change(
              block,
              generation,
              claim.target_source_version,
              claim.target_permission_version,
              ProviderTable::Block,
            ) {
              Ok(block_change) => doc_changes.push(block_change),
              Err(error) => {
                block_err = Some(error);
                break;
              }
            }
          }
          if let Some(error) = block_err {
            if let Some(claim) = active_claims.remove(&key) {
              permanent_failures.push((claim, classify_source_error(&error).to_string(), error.to_string()));
            }
            continue;
          }
          batch_changes.extend(doc_changes);
          ready_keys.push(key);
        }
        BatchProjectionOutcome::MissingSource { workspace_id, doc_id } => {
          if let Some(claim) = active_claims.remove(&(workspace_id, doc_id)) {
            missing_claims.push(claim);
          }
        }
        BatchProjectionOutcome::PermanentFailure {
          workspace_id,
          doc_id,
          failure_code,
          reason,
        } => {
          if let Some(claim) = active_claims.remove(&(workspace_id, doc_id)) {
            permanent_failures.push((claim, failure_code, reason));
          }
        }
      }
    }

    if empty_count > 0
      && let Some(obs) = observability
    {
      obs.documents_empty_projected.fetch_add(empty_count, Ordering::Relaxed);
    }

    let mut provider_unavailable = false;
    let mut succeeded_claims = Vec::new();
    let mut retryable_claims = Vec::new();

    if !batch_changes.is_empty() {
      let bulk_started = Instant::now();
      let bulk_result = apply_changes_multi(embedded, remote, generation, &batch_changes).await?;
      if let Some(obs) = observability {
        let elapsed = bulk_started.elapsed();
        obs.stages.provider_bulk.record(elapsed);
        obs
          .provider_requests
          .fetch_add(bulk_result.bulk_requests.max(1), Ordering::Relaxed);
        obs
          .provider_latency_micros
          .fetch_add(elapsed.as_micros().min(u64::MAX as u128) as u64, Ordering::Relaxed);
        obs
          .bulk_requests
          .fetch_add(bulk_result.bulk_requests, Ordering::Relaxed);
        obs.bulk_items.fetch_add(bulk_result.bulk_items, Ordering::Relaxed);
        obs
          .bulk_413_splits
          .fetch_add(bulk_result.bulk_413_splits, Ordering::Relaxed);
      }
      provider_unavailable = bulk_result.provider_unavailable;
      for key in ready_keys {
        if let Some((code, reason)) = bulk_result.permanent_failures.get(&key) {
          if let Some(claim) = active_claims.remove(&key) {
            permanent_failures.push((claim, code.clone(), reason.clone()));
          }
        } else if bulk_result.succeeded.contains(&key) {
          if let Some(claim) = active_claims.remove(&key) {
            succeeded_claims.push(claim);
          }
        } else if let Some(claim) = active_claims.remove(&key) {
          retryable_claims.push(claim);
        }
      }
    }

    let commit_started = Instant::now();
    if !succeeded_claims.is_empty() {
      complete_documents_batch(pool, generation.id, &succeeded_claims).await?;
      stats.published += succeeded_claims.len();
    }
    if !missing_claims.is_empty() {
      let deleted_count = converge_missing_source_documents_batch(pool, generation.id, &missing_claims).await?;
      if deleted_count > 0
        && let Some(obs) = observability
      {
        obs
          .documents_missing_source_converged
          .fetch_add(deleted_count, Ordering::Relaxed);
      }
      stats.missing_converged += deleted_count as usize;
    }
    if !permanent_failures.is_empty() {
      for (claim, code, reason) in &permanent_failures {
        if let Some(obs) = observability {
          obs.record_document_failure(generation.id, &claim.workspace_id, &claim.doc_id, code, reason);
        } else {
          let compact = reason.replace(['\n', '\r'], " ");
          let compact = truncate_utf8_bytes(&compact, 256);
          eprintln!(
            "[search_projection] level=warn event=document_projection_failed generation_id={} workspace_id={} \
             doc_id={} failure_code={code} reason={compact}",
            generation.id, claim.workspace_id, claim.doc_id
          );
        }
      }
      let failed_claims = permanent_failures
        .iter()
        .map(|(claim, _, _)| claim.clone())
        .collect::<Vec<_>>();
      mark_documents_failed_batch(pool, generation.id, &failed_claims).await?;
      stats.failed += failed_claims.len();
    }
    if !retryable_claims.is_empty() {
      let backoff_secs = if provider_unavailable { 0 } else { 1 };
      release_document_claims_batch(pool, generation.id, &retryable_claims, backoff_secs).await?;
      stats.retryable += retryable_claims.len();
    }
    if let Some(obs) = observability {
      obs.stages.commit.record(commit_started.elapsed());
    }

    if provider_unavailable {
      return Err(RuntimeError::SearchProviderUnavailable);
    }

    remaining_keys = next_keys;
  }

  Ok(stats)
}

async fn find_trashed_migrated_docs(
  pool: &PgPool,
  docs: &[(String, String)],
) -> RuntimeResult<HashSet<(String, String)>> {
  if docs.is_empty() || !is_lifecycle_activation_active(pool).await? {
    return Ok(HashSet::new());
  }
  let ws_ids = docs.iter().map(|(ws, _)| ws.clone()).collect::<Vec<_>>();
  let doc_ids = docs.iter().map(|(_, doc)| doc.clone()).collect::<Vec<_>>();
  let rows = sqlx::query_as::<_, (String, String)>(
    r#"SELECT page.workspace_id, page.page_id
       FROM unnest($1::text[], $2::text[]) AS r(workspace_id, doc_id)
       JOIN storage_reconciliation_checkpoints cp
         ON cp.kind='workspace_doc_lifecycle' AND cp.scope=r.workspace_id AND cp.status='completed'
       JOIN workspace_pages page
         ON page.workspace_id=r.workspace_id AND page.page_id=r.doc_id
       WHERE page.lifecycle_state IS NOT NULL"#,
  )
  .bind(&ws_ids)
  .bind(&doc_ids)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("check trashed search documents", error))?;
  Ok(rows.into_iter().collect())
}

async fn claim_documents_batch(
  pool: &PgPool,
  generation_id: Uuid,
  docs: &[(String, String)],
) -> RuntimeResult<Vec<BatchDocumentClaim>> {
  if docs.is_empty() {
    return Ok(Vec::new());
  }
  let ws_ids = docs.iter().map(|(ws, _)| ws.clone()).collect::<Vec<_>>();
  let doc_ids = docs.iter().map(|(_, doc)| doc.clone()).collect::<Vec<_>>();
  let lease_owner = format!("native-search-{}", std::process::id());
  let rows = sqlx::query(
    r#"WITH requested AS (
         SELECT workspace_id, doc_id, ord
         FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS t(workspace_id, doc_id, ord)
       ), locked AS (
         SELECT ds.workspace_id, ds.doc_id, requested.ord
         FROM requested
         JOIN search_projection.document_states ds
           ON ds.generation_id=$1 AND ds.workspace_id=requested.workspace_id AND ds.doc_id=requested.doc_id
         WHERE ds.available_at <= now()
           AND ds.last_error IS NULL
           AND (ds.lease_expires_at IS NULL OR ds.lease_expires_at <= now())
           AND (ds.target_source_version <> ds.published_source_version
             OR ds.target_source_exists <> ds.published_source_exists
             OR ds.target_permission_version <> ds.published_permission_version)
         ORDER BY requested.ord
         FOR UPDATE OF ds SKIP LOCKED
       )
       UPDATE search_projection.document_states ds
       SET claim_fence=nextval('search_projection.claim_fence'),
           lease_owner=$4,
           lease_expires_at=now()+make_interval(secs=>$5),
           attempt_count=ds.attempt_count+1,
           updated_at=now()
       FROM locked
       WHERE ds.generation_id=$1 AND ds.workspace_id=locked.workspace_id AND ds.doc_id=locked.doc_id
       RETURNING ds.workspace_id, ds.doc_id, ds.claim_fence, ds.target_source_version,
                 ds.target_source_exists, ds.target_permission_version"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&doc_ids)
  .bind(&lease_owner)
  .bind(DOCUMENT_LEASE_SECONDS)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("claim search document batch", error))?;

  rows
    .into_iter()
    .map(|row| {
      Ok(BatchDocumentClaim {
        workspace_id: row
          .try_get("workspace_id")
          .map_err(|error| RuntimeError::database("decode batch claim workspace", error))?,
        doc_id: row
          .try_get("doc_id")
          .map_err(|error| RuntimeError::database("decode batch claim doc", error))?,
        fence: row
          .try_get("claim_fence")
          .map_err(|error| RuntimeError::database("decode batch claim fence", error))?,
        target_source_version: row
          .try_get("target_source_version")
          .map_err(|error| RuntimeError::database("decode batch claim source version", error))?,
        target_source_exists: row
          .try_get("target_source_exists")
          .map_err(|error| RuntimeError::database("decode batch claim source exists", error))?,
        target_permission_version: row
          .try_get("target_permission_version")
          .map_err(|error| RuntimeError::database("decode batch claim permission version", error))?,
      })
    })
    .collect()
}

async fn advance_workspace_permission_versions(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  generation_id: Uuid,
  ws_max_perms: &[(String, i64)],
) -> RuntimeResult<()> {
  if ws_max_perms.is_empty() {
    return Ok(());
  }
  let mut by_ws: HashMap<&str, i64> = HashMap::with_capacity(ws_max_perms.len());
  for (ws, perm) in ws_max_perms {
    by_ws
      .entry(ws.as_str())
      .and_modify(|current| *current = (*current).max(*perm))
      .or_insert(*perm);
  }
  let adv_ws = by_ws.keys().map(|ws| (*ws).to_string()).collect::<Vec<_>>();
  let adv_perm = by_ws.values().copied().collect::<Vec<_>>();
  sqlx::query(
    r#"UPDATE search_projection.workspace_states state
       SET applied_permission_version=GREATEST(state.applied_permission_version, state.required_permission_version),
           updated_at=now()
       FROM unnest($2::text[], $3::bigint[]) AS u(workspace_id, max_perm)
       WHERE state.generation_id=$1 AND state.workspace_id=u.workspace_id
         AND state.required_permission_version <= u.max_perm
         AND state.pending_scope='none'
         AND NOT EXISTS(
           SELECT 1 FROM search_projection.document_states document
           WHERE document.generation_id=state.generation_id AND document.workspace_id=state.workspace_id
             AND document.last_error IS NULL
             AND document.target_permission_version <> document.published_permission_version
         )"#,
  )
  .bind(generation_id)
  .bind(&adv_ws)
  .bind(&adv_perm)
  .execute(&mut **tx)
  .await
  .map_err(|error| RuntimeError::database("advance batch search permission state", error))?;
  Ok(())
}

async fn complete_documents_batch(
  pool: &PgPool,
  generation_id: Uuid,
  claims: &[BatchDocumentClaim],
) -> RuntimeResult<()> {
  if claims.is_empty() {
    return Ok(());
  }
  let ws_ids = claims.iter().map(|c| c.workspace_id.clone()).collect::<Vec<_>>();
  let doc_ids = claims.iter().map(|c| c.doc_id.clone()).collect::<Vec<_>>();
  let fences = claims.iter().map(|c| c.fence).collect::<Vec<_>>();
  let source_versions = claims.iter().map(|c| c.target_source_version).collect::<Vec<_>>();
  let source_exists = claims.iter().map(|c| c.target_source_exists).collect::<Vec<_>>();
  let perm_versions = claims.iter().map(|c| c.target_permission_version).collect::<Vec<_>>();

  let mut tx = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin batch search document completion", error))?;

  let completed_ws: Vec<(String, i64)> = sqlx::query_as(
    r#"WITH batch AS (
         SELECT workspace_id, doc_id, fence, source_version, source_exists, perm_version
         FROM unnest($2::text[], $3::text[], $4::bigint[], $5::bigint[], $6::bool[], $7::bigint[])
           AS u(workspace_id, doc_id, fence, source_version, source_exists, perm_version)
       ), updated AS (
         UPDATE search_projection.document_states ds
         SET published_source_version = CASE
               WHEN ds.target_source_version=b.source_version
                AND ds.target_source_exists=b.source_exists
                AND ds.target_permission_version=b.perm_version
               THEN b.source_version ELSE ds.published_source_version END,
             published_source_exists = CASE
               WHEN ds.target_source_version=b.source_version
                AND ds.target_source_exists=b.source_exists
                AND ds.target_permission_version=b.perm_version
               THEN b.source_exists ELSE ds.published_source_exists END,
             published_permission_version = CASE
               WHEN ds.target_source_version=b.source_version
                AND ds.target_source_exists=b.source_exists
                AND ds.target_permission_version=b.perm_version
               THEN b.perm_version ELSE ds.published_permission_version END,
             claim_fence = CASE
               WHEN ds.target_source_version=b.source_version
                AND ds.target_source_exists=b.source_exists
                AND ds.target_permission_version=b.perm_version
               THEN NULL ELSE ds.claim_fence END,
             available_at = CASE
               WHEN ds.target_source_version=b.source_version
                AND ds.target_source_exists=b.source_exists
                AND ds.target_permission_version=b.perm_version
               THEN ds.available_at ELSE now() END,
             lease_owner=NULL,
             lease_expires_at=NULL,
             last_error=CASE
               WHEN ds.target_source_version=b.source_version
                AND ds.target_source_exists=b.source_exists
                AND ds.target_permission_version=b.perm_version
               THEN NULL ELSE ds.last_error END,
             updated_at=now()
         FROM batch b
         WHERE ds.generation_id=$1
           AND ds.workspace_id=b.workspace_id
           AND ds.doc_id=b.doc_id
           AND ds.claim_fence=b.fence
         RETURNING ds.workspace_id, b.perm_version,
                   (ds.target_source_version=b.source_version
                     AND ds.target_source_exists=b.source_exists
                     AND ds.target_permission_version=b.perm_version) AS matched
       )
       SELECT workspace_id, max(perm_version)::bigint
       FROM updated
       WHERE matched
       GROUP BY workspace_id"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&doc_ids)
  .bind(&fences)
  .bind(&source_versions)
  .bind(&source_exists)
  .bind(&perm_versions)
  .fetch_all(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("complete search document batch", error))?;

  advance_workspace_permission_versions(&mut tx, generation_id, &completed_ws).await?;

  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit batch search document completion", error))
}

async fn delete_missing_source_rows_and_advance_permissions(
  pool: &PgPool,
  generation_id: Uuid,
  claims: &[BatchDocumentClaim],
) -> RuntimeResult<HashSet<(String, String)>> {
  if claims.is_empty() {
    return Ok(HashSet::new());
  }
  let ws_ids = claims.iter().map(|c| c.workspace_id.clone()).collect::<Vec<_>>();
  let doc_ids = claims.iter().map(|c| c.doc_id.clone()).collect::<Vec<_>>();
  let fences = claims.iter().map(|c| c.fence).collect::<Vec<_>>();
  let versions = claims.iter().map(|c| c.target_source_version).collect::<Vec<_>>();

  let mut tx = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin deleted missing-source cleanup", error))?;
  let deleted_rows: Vec<(String, String, i64)> = sqlx::query_as(
    r#"DELETE FROM search_projection.document_states ds
       USING unnest($2::text[], $3::text[], $4::bigint[], $5::bigint[])
         AS u(workspace_id, doc_id, fence, source_version)
       WHERE ds.generation_id=$1
         AND ds.workspace_id=u.workspace_id
         AND ds.doc_id=u.doc_id
         AND ds.claim_fence=u.fence
         AND ds.target_source_version=u.source_version
         AND NOT EXISTS (SELECT 1 FROM snapshots s WHERE s.workspace_id=ds.workspace_id AND s.guid=ds.doc_id)
         AND NOT EXISTS (SELECT 1 FROM updates up WHERE up.workspace_id=ds.workspace_id AND up.guid=ds.doc_id)
       RETURNING ds.workspace_id, ds.doc_id, ds.target_permission_version"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&doc_ids)
  .bind(&fences)
  .bind(&versions)
  .fetch_all(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("delete missing-source document states", error))?;

  let mut deleted_keys = HashSet::with_capacity(deleted_rows.len());
  let mut ws_perms = Vec::with_capacity(deleted_rows.len());
  for (ws, doc, perm) in deleted_rows {
    deleted_keys.insert((ws.clone(), doc));
    ws_perms.push((ws, perm));
  }
  advance_workspace_permission_versions(&mut tx, generation_id, &ws_perms).await?;
  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit deleted missing-source cleanup", error))?;
  Ok(deleted_keys)
}

async fn converge_missing_source_documents_batch(
  pool: &PgPool,
  generation_id: Uuid,
  claims: &[BatchDocumentClaim],
) -> RuntimeResult<u64> {
  if claims.is_empty() {
    return Ok(0);
  }
  // Always DELETE rows confirmed to have neither snapshots nor updates
  // (regardless of prior published_source_exists) so a future snapshot upload
  // hits INSERT in the v5 trigger with target_source_exists = true. Release any
  // row that received a concurrent snapshot/update.
  let ws_ids = claims.iter().map(|c| c.workspace_id.clone()).collect::<Vec<_>>();
  let doc_ids = claims.iter().map(|c| c.doc_id.clone()).collect::<Vec<_>>();
  let fences = claims.iter().map(|c| c.fence).collect::<Vec<_>>();
  let versions = claims.iter().map(|c| c.target_source_version).collect::<Vec<_>>();

  let mut tx = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin missing source convergence", error))?;

  let deleted_rows: Vec<(String, i64)> = sqlx::query_as(
    r#"DELETE FROM search_projection.document_states ds
       USING unnest($2::text[], $3::text[], $4::bigint[], $5::bigint[])
         AS u(workspace_id, doc_id, fence, source_version)
       WHERE ds.generation_id=$1
         AND ds.workspace_id=u.workspace_id
         AND ds.doc_id=u.doc_id
         AND ds.claim_fence=u.fence
         AND ds.target_source_version=u.source_version
         AND NOT EXISTS (SELECT 1 FROM snapshots s WHERE s.workspace_id=ds.workspace_id AND s.guid=ds.doc_id)
         AND NOT EXISTS (SELECT 1 FROM updates up WHERE up.workspace_id=ds.workspace_id AND up.guid=ds.doc_id)
       RETURNING ds.workspace_id, ds.target_permission_version"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&doc_ids)
  .bind(&fences)
  .bind(&versions)
  .fetch_all(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("delete missing-source document states", error))?;

  // If a snapshot arrived concurrently for any row, release its lease so it is
  // immediately re-indexed.
  sqlx::query(
    r#"UPDATE search_projection.document_states ds
       SET available_at=now(), lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
       FROM unnest($2::text[], $3::text[], $4::bigint[]) AS u(workspace_id, doc_id, fence)
       WHERE ds.generation_id=$1
         AND ds.workspace_id=u.workspace_id
         AND ds.doc_id=u.doc_id
         AND ds.claim_fence=u.fence"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&doc_ids)
  .bind(&fences)
  .execute(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("release concurrently populated document states", error))?;

  let deleted_count = deleted_rows.len() as u64;
  advance_workspace_permission_versions(&mut tx, generation_id, &deleted_rows).await?;

  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit missing source convergence", error))?;
  Ok(deleted_count)
}

async fn converge_non_ordinary_or_trashed_batch(
  pool: &PgPool,
  generation_id: Uuid,
  claims: &[BatchDocumentClaim],
) -> RuntimeResult<()> {
  if claims.is_empty() {
    return Ok(());
  }
  let ws_ids = claims.iter().map(|c| c.workspace_id.clone()).collect::<Vec<_>>();
  let doc_ids = claims.iter().map(|c| c.doc_id.clone()).collect::<Vec<_>>();
  let fences = claims.iter().map(|c| c.fence).collect::<Vec<_>>();
  let versions = claims.iter().map(|c| c.target_source_version).collect::<Vec<_>>();

  let mut tx = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin non-ordinary convergence", error))?;
  let updated_ws: Vec<(String, i64)> = sqlx::query_as(
    r#"UPDATE search_projection.document_states ds
       SET target_source_exists=false,
           published_source_version=ds.target_source_version,
           published_source_exists=false,
           published_permission_version=ds.target_permission_version,
           claim_fence=NULL, lease_owner=NULL, lease_expires_at=NULL, last_error=NULL, updated_at=now()
       FROM unnest($2::text[], $3::text[], $4::bigint[], $5::bigint[])
         AS u(workspace_id, doc_id, fence, source_version)
       WHERE ds.generation_id=$1
         AND ds.workspace_id=u.workspace_id
         AND ds.doc_id=u.doc_id
         AND ds.claim_fence=u.fence
         AND ds.target_source_version=u.source_version
       RETURNING ds.workspace_id, ds.target_permission_version"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&doc_ids)
  .bind(&fences)
  .bind(&versions)
  .fetch_all(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("converge non-ordinary or trashed documents", error))?;
  advance_workspace_permission_versions(&mut tx, generation_id, &updated_ws).await?;
  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit non-ordinary convergence", error))
}

async fn mark_documents_failed_batch(
  pool: &PgPool,
  generation_id: Uuid,
  claims: &[BatchDocumentClaim],
) -> RuntimeResult<()> {
  if claims.is_empty() {
    return Ok(());
  }
  let ws_ids = claims.iter().map(|c| c.workspace_id.clone()).collect::<Vec<_>>();
  let doc_ids = claims.iter().map(|c| c.doc_id.clone()).collect::<Vec<_>>();
  let fences = claims.iter().map(|c| c.fence).collect::<Vec<_>>();
  let source_versions = claims.iter().map(|c| c.target_source_version).collect::<Vec<_>>();
  let source_exists = claims.iter().map(|c| c.target_source_exists).collect::<Vec<_>>();
  let perm_versions = claims.iter().map(|c| c.target_permission_version).collect::<Vec<_>>();

  let mut tx = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin failed search document batch", error))?;
  let failed_ws: Vec<(String, i64)> = sqlx::query_as(
    r#"WITH updated AS (
         UPDATE search_projection.document_states ds
         SET last_error=CASE
               WHEN ds.target_source_version=u.source_version
                AND ds.target_source_exists=u.source_exists
                AND ds.target_permission_version=u.perm_version
               THEN $8 ELSE ds.last_error END,
             available_at=CASE
               WHEN ds.target_source_version=u.source_version
                AND ds.target_source_exists=u.source_exists
                AND ds.target_permission_version=u.perm_version
               THEN 'infinity'::timestamptz ELSE now() END,
             claim_fence=NULL, lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
         FROM unnest($2::text[], $3::text[], $4::bigint[], $5::bigint[], $6::bool[], $7::bigint[])
           AS u(workspace_id, doc_id, fence, source_version, source_exists, perm_version)
         WHERE ds.generation_id=$1
           AND ds.workspace_id=u.workspace_id
           AND ds.doc_id=u.doc_id
           AND ds.claim_fence=u.fence
         RETURNING ds.workspace_id, u.perm_version,
                   (ds.target_source_version=u.source_version
                     AND ds.target_source_exists=u.source_exists
                     AND ds.target_permission_version=u.perm_version) AS matched
       )
       SELECT workspace_id, max(perm_version)::bigint
       FROM updated
       WHERE matched
       GROUP BY workspace_id"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&doc_ids)
  .bind(&fences)
  .bind(&source_versions)
  .bind(&source_exists)
  .bind(&perm_versions)
  .bind(DOCUMENT_PROJECTION_FAILED)
  .fetch_all(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("mark search document batch failed", error))?;
  advance_workspace_permission_versions(&mut tx, generation_id, &failed_ws).await?;
  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit failed search document batch", error))
}

async fn release_document_claims_batch(
  pool: &PgPool,
  generation_id: Uuid,
  claims: &[BatchDocumentClaim],
  backoff_seconds: i64,
) -> RuntimeResult<()> {
  if claims.is_empty() {
    return Ok(());
  }
  let ws_ids = claims.iter().map(|c| c.workspace_id.clone()).collect::<Vec<_>>();
  let doc_ids = claims.iter().map(|c| c.doc_id.clone()).collect::<Vec<_>>();
  let fences = claims.iter().map(|c| c.fence).collect::<Vec<_>>();

  sqlx::query(
    r#"UPDATE search_projection.document_states ds
       SET available_at=CASE WHEN $5 > 0 THEN now()+make_interval(secs=>$5) ELSE ds.available_at END,
           lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
       FROM unnest($2::text[], $3::text[], $4::bigint[]) AS u(workspace_id, doc_id, fence)
       WHERE ds.generation_id=$1
         AND ds.workspace_id=u.workspace_id
         AND ds.doc_id=u.doc_id
         AND ds.claim_fence=u.fence"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&doc_ids)
  .bind(&fences)
  .bind(backoff_seconds)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("release search document batch claims", error))?;
  Ok(())
}

fn change(
  input: ProjectionInput,
  generation: &ActiveGeneration,
  source_version: i64,
  permission_version: i64,
  table: ProviderTable,
) -> RuntimeResult<SearchChange> {
  let mut payload = provider_payload(&input.payload);
  payload["generation_id"] = serde_json::json!(generation.id.to_string());
  payload["source_version"] = serde_json::json!(source_version);
  payload["permission_version"] = serde_json::json!(permission_version);
  let block_id = payload.get("block_id").and_then(serde_json::Value::as_str);
  let external_id = projection_external_id(
    table,
    &generation.id.to_string(),
    &input.workspace_id,
    &input.doc_id,
    block_id,
    source_version,
    permission_version,
  )?;
  Ok(SearchChange {
    table,
    external_id,
    workspace_id: input.workspace_id,
    doc_id: input.doc_id,
    source_version,
    permission_version,
    payload,
  })
}

async fn apply_changes(
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  changes: Vec<SearchChange>,
) -> RuntimeResult<()> {
  if changes.is_empty() {
    return Ok(());
  }
  let result = apply_changes_multi(embedded, remote, generation, &changes).await?;
  if result.provider_unavailable {
    return Err(RuntimeError::SearchProviderUnavailable);
  }
  if let Some((_, (_, reason))) = result.permanent_failures.into_iter().next() {
    return Err(RuntimeError::SearchSourceInvalid(reason));
  }
  if !result.retryable_failures.is_empty() {
    return Err(RuntimeError::SearchProviderUnavailable);
  }
  Ok(())
}

async fn apply_changes_multi(
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  generation: &ActiveGeneration,
  changes: &[SearchChange],
) -> RuntimeResult<BulkBatchResult> {
  if changes.is_empty() {
    return Ok(BulkBatchResult::default());
  }
  if let Some(remote) = remote {
    let doc_table = generation.physical_table(ProviderTable::Doc)?;
    let block_table = generation.physical_table(ProviderTable::Block)?;
    return remote.apply_multi(doc_table, block_table, changes).await;
  }
  let mut doc_upserts = Vec::new();
  let mut block_upserts = Vec::new();
  let mut result = BulkBatchResult {
    bulk_items: changes.len() as u64,
    ..Default::default()
  };
  for change in changes {
    result
      .succeeded
      .insert((change.workspace_id.clone(), change.doc_id.clone()));
    match change.table {
      ProviderTable::Doc => doc_upserts.push(change.payload.clone()),
      ProviderTable::Block => block_upserts.push(change.payload.clone()),
    }
  }
  if !doc_upserts.is_empty() {
    result.bulk_requests += 1;
    embedded
      .write_for_generation(
        generation.id,
        "doc".to_string(),
        serde_json::to_string(&doc_upserts).map_err(|error| RuntimeError::json("encode embedded changes", error))?,
      )
      .await?;
  }
  if !block_upserts.is_empty() {
    result.bulk_requests += 1;
    embedded
      .write_for_generation(
        generation.id,
        "block".to_string(),
        serde_json::to_string(&block_upserts).map_err(|error| RuntimeError::json("encode embedded changes", error))?,
      )
      .await?;
  }
  Ok(result)
}

#[cfg(test)]
mod tests {
  use sqlx::PgPool;
  use uuid::Uuid;

  use super::{BatchDocumentClaim, claim_documents_batch, complete_documents_batch};
  use crate::runtime::{backend_runtime::search::SEARCH_TEST_LOCK, migrations::migrate_search_tables};

  #[tokio::test]
  async fn document_completion_only_advances_document_scoped_permission_work() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();

    let generation_id = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version)
         VALUES($1,'embedded','failed',decode(repeat('00',32),'hex'),1)"#,
    )
    .bind(generation_id)
    .execute(&pool)
    .await
    .unwrap();

    for (workspace_id, pending_scope) in [("workspace-scope", "workspace"), ("document-scope", "none")] {
      sqlx::query(
        r#"INSERT INTO search_projection.workspace_states(
             generation_id,workspace_id,covered,required_permission_version,
             applied_permission_version,pending_scope
           ) VALUES($1,$2,true,5,4,$3)"#,
      )
      .bind(generation_id)
      .bind(workspace_id)
      .bind(pending_scope)
      .execute(&pool)
      .await
      .unwrap();
      for (doc_id, fence) in [("first", 101_i64), ("second", 102_i64)] {
        sqlx::query(
          r#"INSERT INTO search_projection.document_states(
               generation_id,workspace_id,doc_id,target_source_version,target_source_exists,
               target_permission_version,claim_fence
             ) VALUES($1,$2,$3,1,true,5,$4)"#,
        )
        .bind(generation_id)
        .bind(workspace_id)
        .bind(doc_id)
        .bind(fence)
        .execute(&pool)
        .await
        .unwrap();
      }

      complete_documents_batch(
        &pool,
        generation_id,
        &[BatchDocumentClaim {
          workspace_id: workspace_id.to_string(),
          doc_id: "first".to_string(),
          fence: 101,
          target_source_version: 1,
          target_source_exists: true,
          target_permission_version: 5,
        }],
      )
      .await
      .unwrap();
      let applied: i64 = sqlx::query_scalar(
        "SELECT applied_permission_version FROM search_projection.workspace_states WHERE generation_id=$1 AND \
         workspace_id=$2",
      )
      .bind(generation_id)
      .bind(workspace_id)
      .fetch_one(&pool)
      .await
      .unwrap();
      assert_eq!(applied, 4);

      complete_documents_batch(
        &pool,
        generation_id,
        &[BatchDocumentClaim {
          workspace_id: workspace_id.to_string(),
          doc_id: "second".to_string(),
          fence: 102,
          target_source_version: 1,
          target_source_exists: true,
          target_permission_version: 5,
        }],
      )
      .await
      .unwrap();
      let applied: i64 = sqlx::query_scalar(
        "SELECT applied_permission_version FROM search_projection.workspace_states WHERE generation_id=$1 AND \
         workspace_id=$2",
      )
      .bind(generation_id)
      .bind(workspace_id)
      .fetch_one(&pool)
      .await
      .unwrap();
      assert_eq!(applied, if pending_scope == "none" { 5 } else { 4 });
    }

    sqlx::query("UPDATE search_projection.generations SET scan_high_water_sid=0,scan_cursor_sid=0 WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "UPDATE search_projection.workspace_states SET last_error='search_workspace_reconcile_failed' WHERE \
       generation_id=$1 AND workspace_id='workspace-scope'",
    )
    .bind(generation_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO search_projection.document_states(
           generation_id,workspace_id,doc_id,target_source_version,target_source_exists,
           target_permission_version,published_source_version,published_source_exists,
           published_permission_version,last_error,available_at
         ) VALUES($1,'document-scope','failed',2,true,5,1,true,4,
           'search_document_projection_failed','infinity')"#,
    )
    .bind(generation_id)
    .execute(&pool)
    .await
    .unwrap();
    let build_complete: bool = sqlx::query_scalar("SELECT search_projection.generation_build_complete($1)")
      .bind(generation_id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert!(build_complete);

    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn document_claim_skips_locked_rows_and_global_fence_prevents_aba_completion() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let generation_id = Uuid::new_v4();
    let workspace_id = format!("claim-document-{}", Uuid::new_v4().simple());
    sqlx::query(
      r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version)
         VALUES($1,'embedded','failed',decode(repeat('00',32),'hex'),1)"#,
    )
    .bind(generation_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO search_projection.workspace_states(generation_id,workspace_id,pending_scope) VALUES($1,$2,'none')",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO \
       search_projection.document_states(generation_id,workspace_id,doc_id,target_source_version,\
       target_source_exists) VALUES($1,$2,'doc',1,true)",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();

    let key = [(workspace_id.clone(), "doc".to_string())];
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query(
      "SELECT 1 FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND doc_id='doc' \
       FOR UPDATE",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&mut *blocker)
    .await
    .unwrap();
    assert!(
      claim_documents_batch(&pool, generation_id, &key)
        .await
        .unwrap()
        .is_empty()
    );
    blocker.rollback().await.unwrap();

    let first_claim = claim_documents_batch(&pool, generation_id, &key)
      .await
      .unwrap()
      .into_iter()
      .next()
      .unwrap();
    complete_documents_batch(&pool, generation_id, std::slice::from_ref(&first_claim))
      .await
      .unwrap();
    sqlx::query(
      "UPDATE search_projection.document_states SET target_source_version=2, claim_fence=NULL, lease_owner=NULL, \
       lease_expires_at=NULL WHERE generation_id=$1 AND workspace_id=$2 AND doc_id='doc'",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let second_claim = claim_documents_batch(&pool, generation_id, &key)
      .await
      .unwrap()
      .into_iter()
      .next()
      .unwrap();
    assert!(second_claim.fence > first_claim.fence);

    complete_documents_batch(&pool, generation_id, &[first_claim])
      .await
      .unwrap();
    let remaining_fence: i64 = sqlx::query_scalar(
      "SELECT claim_fence FROM search_projection.document_states WHERE generation_id=$1 AND workspace_id=$2 AND \
       doc_id='doc'",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_fence, second_claim.fence);

    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
  }
}

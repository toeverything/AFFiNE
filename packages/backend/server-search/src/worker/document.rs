use std::collections::VecDeque;

use server_db::{begin_pool_tx, commit_pool_tx};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::workspace_state::renew_workspace_lease;
use super::{DOCUMENT_LEASE_SECONDS, WorkspaceReconcileContext};
use crate::error::{SearchError, SearchResult};
use crate::generation::ActiveGeneration;
use crate::projection::{ProjectionInput, project_document};
use crate::provider::{BulkItemResult, SearchChange, SearchProvider, projection_external_id};
use crate::types::SearchTable;
use crate::{DOCUMENT_PROJECTION_FAILED, is_ordinary_workspace_doc, provider_payload};

struct DocumentClaim {
  fence: i64,
  target_source_version: i64,
  target_source_exists: bool,
  target_permission_version: i64,
}

struct ClaimedDocument {
  id: String,
  claim: DocumentClaim,
  changes: Vec<SearchChange>,
}

pub(super) async fn upsert_documents(
  context: &WorkspaceReconcileContext<'_>,
  doc_ids: Vec<String>,
  repair_published: bool,
) -> SearchResult<()> {
  if doc_ids.is_empty() {
    return Ok(());
  }
  let mut claimed = VecDeque::with_capacity(doc_ids.len());
  let result = upsert_documents_inner(context, doc_ids, repair_published, &mut claimed).await;
  for (doc_id, fence) in claimed {
    let _ = release_document_claim(
      context.pool,
      context.generation.id,
      context.workspace_id,
      &doc_id,
      fence,
    )
    .await;
  }
  result
}

async fn upsert_documents_inner(
  context: &WorkspaceReconcileContext<'_>,
  doc_ids: Vec<String>,
  repair_published: bool,
  claimed: &mut VecDeque<(String, i64)>,
) -> SearchResult<()> {
  let mut documents = Vec::with_capacity(doc_ids.len());
  let renew_every = std::time::Duration::from_secs(15);
  let mut last_renewal = tokio::time::Instant::now();
  renew_claims(context, &documents).await?;
  for doc_id in doc_ids {
    if last_renewal.elapsed() >= renew_every {
      renew_claims(context, &documents).await?;
      last_renewal = tokio::time::Instant::now();
    }
    enqueue_document(context.pool, context.generation, context.workspace_id, &doc_id).await?;
    let Some(claim) = claim_document(context, &doc_id, repair_published).await? else {
      continue;
    };
    claimed.push_back((doc_id.clone(), claim.fence));
    match projection_changes(context, &doc_id, &claim).await {
      Ok(changes) => documents.push(ClaimedDocument {
        id: doc_id,
        claim,
        changes,
      }),
      Err(error) if error.is_permanent_search_source() => {
        mark_document_failed(
          context.pool,
          context.generation.id,
          context.workspace_id,
          &doc_id,
          &claim,
        )
        .await?;
        claimed.pop_back();
      }
      Err(error) => return Err(error),
    }
  }
  if documents.is_empty() {
    return Ok(());
  }

  renew_claims(context, &documents).await?;
  let results = {
    let apply = apply_documents(context, &documents);
    tokio::pin!(apply);
    loop {
      tokio::select! {
        results = &mut apply => break results?,
        () = tokio::time::sleep(renew_every) => renew_claims(context, &documents).await?,
      }
    }
  };

  let mut retry = false;
  for (document, result) in documents.iter().zip(results) {
    let WorkspaceReconcileContext {
      pool,
      generation,
      workspace_id,
      ..
    } = context;
    match result {
      BulkItemResult::Applied => {
        complete_document(pool, generation.id, workspace_id, &document.id, &document.claim).await?;
        claimed.pop_front();
      }
      BulkItemResult::Rejected => {
        mark_document_failed(pool, generation.id, workspace_id, &document.id, &document.claim).await?;
        claimed.pop_front();
      }
      BulkItemResult::Retry => {
        retry = true;
        release_document_claim(pool, generation.id, workspace_id, &document.id, document.claim.fence).await?;
        claimed.pop_front();
      }
    }
  }
  if retry {
    return Err(SearchError::ProviderUnavailable);
  }
  Ok(())
}

async fn enqueue_document(
  pool: &PgPool,
  generation: &ActiveGeneration,
  workspace_id: &str,
  doc_id: &str,
) -> SearchResult<()> {
  let ordinary = is_ordinary_workspace_doc(workspace_id, doc_id);
  let mut transaction = begin_pool_tx(pool)
    .await
    .map_err(|error| SearchError::database("begin search document enqueue", error))?;
  sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('search-projection-ws:' || $1, 0))")
    .bind(workspace_id)
    .execute(&mut *transaction)
    .await
    .map_err(|error| SearchError::database("lock search document enqueue", error))?;

  let updated = sqlx::query(
    r#"UPDATE search_projection.document_states state
       SET target_source_exists = state.target_source_exists AND $4,
           target_permission_version = GREATEST(state.target_permission_version, workspace.required_permission_version),
           available_at = CASE WHEN state.last_error IS NULL THEN now() ELSE state.available_at END,
           updated_at = now()
       FROM search_projection.workspace_states workspace
       WHERE state.generation_id = $1 AND state.workspace_id = $2 AND state.doc_id = $3
         AND workspace.generation_id = state.generation_id AND workspace.workspace_id = state.workspace_id"#,
  )
  .bind(generation.id)
  .bind(workspace_id)
  .bind(doc_id)
  .bind(ordinary)
  .execute(&mut *transaction)
  .await
  .map_err(|error| SearchError::database("refresh search document target", error))?
  .rows_affected();

  if updated == 0 {
    sqlx::query(
      r#"INSERT INTO search_projection.document_states
         (generation_id, workspace_id, doc_id, target_source_version, target_source_exists, target_permission_version)
         SELECT $1, $2, $3, nextval('search_projection.source_mutation_version'),
                $4 AND (EXISTS(SELECT 1 FROM snapshots WHERE workspace_id = $2 AND guid = $3)
                  OR EXISTS(SELECT 1 FROM updates WHERE workspace_id = $2 AND guid = $3)),
                required_permission_version
         FROM search_projection.workspace_states
         WHERE generation_id = $1 AND workspace_id = $2
         ON CONFLICT (generation_id, workspace_id, doc_id) DO NOTHING"#,
    )
    .bind(generation.id)
    .bind(workspace_id)
    .bind(doc_id)
    .bind(ordinary)
    .execute(&mut *transaction)
    .await
    .map_err(|error| SearchError::database("enqueue search document", error))?;
  }
  commit_pool_tx(transaction)
    .await
    .map_err(|error| SearchError::database("commit search document enqueue", error))
}

async fn projection_changes(
  context: &WorkspaceReconcileContext<'_>,
  doc_id: &str,
  claim: &DocumentClaim,
) -> SearchResult<Vec<SearchChange>> {
  if !claim.target_source_exists {
    return Ok(Vec::new());
  }
  let Some((document, blocks)) = project_document(context.pool, context.workspace_id, doc_id).await? else {
    return Err(SearchError::SourceInvalid("Document source is unavailable".to_owned()));
  };
  let generation = context.generation;
  let mut changes = Vec::with_capacity(blocks.len() + 1);
  changes.push(change(
    document,
    generation,
    claim.target_source_version,
    claim.target_permission_version,
    SearchTable::Doc,
  )?);
  for block in blocks {
    changes.push(change(
      block,
      generation,
      claim.target_source_version,
      claim.target_permission_version,
      SearchTable::Block,
    )?);
  }
  Ok(changes)
}

async fn mark_document_failed(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
  doc_id: &str,
  claim: &DocumentClaim,
) -> SearchResult<()> {
  sqlx::query(
    r#"UPDATE search_projection.document_states
       SET last_error = $7, available_at = 'infinity'::timestamptz,
           claim_fence = NULL, lease_owner = NULL, lease_expires_at = NULL, updated_at = now()
       WHERE generation_id = $1 AND workspace_id = $2 AND doc_id = $3
         AND target_source_version = $4 AND target_source_exists = $5
         AND target_permission_version = $6 AND claim_fence = $8 AND lease_expires_at > now()"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(doc_id)
  .bind(claim.target_source_version)
  .bind(claim.target_source_exists)
  .bind(claim.target_permission_version)
  .bind(DOCUMENT_PROJECTION_FAILED)
  .bind(claim.fence)
  .execute(pool)
  .await
  .map_err(|error| SearchError::database("mark search document projection failed", error))?;
  Ok(())
}

async fn renew_claims(context: &WorkspaceReconcileContext<'_>, documents: &[ClaimedDocument]) -> SearchResult<()> {
  let WorkspaceReconcileContext {
    pool,
    generation,
    workspace_id,
    fence,
    ..
  } = context;
  if !renew_workspace_lease(pool, generation.id, workspace_id, *fence).await? {
    return Err(SearchError::IndexNotReady);
  }
  if documents.is_empty() {
    return Ok(());
  }
  let fences = documents
    .iter()
    .map(|document| document.claim.fence)
    .collect::<Vec<_>>();
  let renewed = sqlx::query(
    r#"UPDATE search_projection.document_states
       SET lease_expires_at = now() + make_interval(secs => $4), updated_at = now()
       WHERE generation_id = $1 AND workspace_id = $2 AND claim_fence = ANY($3)
         AND lease_expires_at > now()"#,
  )
  .bind(generation.id)
  .bind(workspace_id)
  .bind(&fences)
  .bind(DOCUMENT_LEASE_SECONDS)
  .execute(*pool)
  .await
  .map_err(|error| SearchError::database("renew search document claims", error))?;
  if renewed.rows_affected() != documents.len() as u64 {
    return Err(SearchError::IndexNotReady);
  }
  Ok(())
}

async fn release_document_claim(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
  doc_id: &str,
  fence: i64,
) -> SearchResult<()> {
  sqlx::query(
    r#"UPDATE search_projection.document_states
       SET claim_fence = NULL, lease_owner = NULL, lease_expires_at = NULL, updated_at = now()
       WHERE generation_id = $1 AND workspace_id = $2 AND doc_id = $3 AND claim_fence = $4"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(doc_id)
  .bind(fence)
  .execute(pool)
  .await
  .map_err(|error| SearchError::database("release search document claim", error))?;
  Ok(())
}

async fn claim_document(
  context: &WorkspaceReconcileContext<'_>,
  doc_id: &str,
  repair_published: bool,
) -> SearchResult<Option<DocumentClaim>> {
  let row = sqlx::query(
    r#"WITH candidate AS (
         SELECT target_source_version = published_source_version
           AND target_source_exists = published_source_exists
           AND target_permission_version = published_permission_version AS published
         FROM search_projection.document_states
         WHERE generation_id = $1 AND workspace_id = $2 AND doc_id = $3
           AND available_at <= now() AND last_error IS NULL
           AND (lease_expires_at IS NULL OR lease_expires_at <= now())
         FOR UPDATE SKIP LOCKED
       )
       UPDATE search_projection.document_states state
       SET claim_fence = nextval('search_projection.claim_fence'),
           lease_owner = $5, lease_expires_at = now() + make_interval(secs => $6),
           target_source_version = CASE WHEN candidate.published
             THEN nextval('search_projection.source_mutation_version') ELSE state.target_source_version END,
           attempt_count = state.attempt_count + 1, updated_at = now()
       FROM candidate
       WHERE state.generation_id = $1 AND state.workspace_id = $2 AND state.doc_id = $3
         AND (NOT candidate.published OR ($4 AND state.target_source_exists))
       RETURNING claim_fence, target_source_version, target_source_exists, target_permission_version"#,
  )
  .bind(context.generation.id)
  .bind(context.workspace_id)
  .bind(doc_id)
  .bind(repair_published)
  .bind(format!("server-search-{}", std::process::id()))
  .bind(DOCUMENT_LEASE_SECONDS)
  .fetch_optional(context.pool)
  .await
  .map_err(|error| SearchError::database("claim search document publication", error))?;
  row
    .map(|row| {
      Ok(DocumentClaim {
        fence: row.try_get("claim_fence")?,
        target_source_version: row.try_get("target_source_version")?,
        target_source_exists: row.try_get("target_source_exists")?,
        target_permission_version: row.try_get("target_permission_version")?,
      })
    })
    .transpose()
    .map_err(|error| SearchError::database("decode search document claim", error))
}

async fn complete_document(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
  doc_id: &str,
  claim: &DocumentClaim,
) -> SearchResult<()> {
  let mut tx = begin_pool_tx(pool)
    .await
    .map_err(|error| SearchError::database("begin search document completion", error))?;
  let completed = sqlx::query(
    r#"UPDATE search_projection.document_states
       SET published_source_version = $5, published_source_exists = $6,
           published_permission_version = $7, claim_fence = NULL, lease_owner = NULL,
           lease_expires_at = NULL, last_error = NULL, updated_at = now()
       WHERE generation_id = $1 AND workspace_id = $2 AND doc_id = $3 AND claim_fence = $4
         AND target_source_version = $5 AND target_source_exists = $6
         AND target_permission_version = $7 AND lease_expires_at > now()"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(doc_id)
  .bind(claim.fence)
  .bind(claim.target_source_version)
  .bind(claim.target_source_exists)
  .bind(claim.target_permission_version)
  .execute(&mut *tx)
  .await
  .map_err(|error| SearchError::database("publish search document state", error))?
  .rows_affected();
  if completed == 0 {
    sqlx::query(
      r#"UPDATE search_projection.document_states
         SET available_at = now(), claim_fence = NULL, lease_owner = NULL, lease_expires_at = NULL, updated_at = now()
         WHERE generation_id = $1 AND workspace_id = $2 AND doc_id = $3 AND claim_fence = $4
           AND lease_expires_at > now()"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(doc_id)
    .bind(claim.fence)
    .execute(&mut *tx)
    .await
    .map_err(|error| SearchError::database("reschedule changed search document state", error))?;
  } else {
    sqlx::query(
      r#"UPDATE search_projection.workspace_states state
         SET applied_permission_version = GREATEST(state.applied_permission_version, state.required_permission_version),
             updated_at = now()
         WHERE state.generation_id = $1 AND state.workspace_id = $2
           AND state.required_permission_version <= $3
           AND state.pending_scope = 'none'
           AND NOT EXISTS(
             SELECT 1 FROM search_projection.document_states document
             WHERE document.generation_id = state.generation_id AND document.workspace_id = state.workspace_id
               AND document.last_error IS NULL
               AND document.target_permission_version <> document.published_permission_version
           )"#,
    )
    .bind(generation_id)
    .bind(workspace_id)
    .bind(claim.target_permission_version)
    .execute(&mut *tx)
    .await
    .map_err(|error| SearchError::database("advance search permission state", error))?;
  }
  commit_pool_tx(tx)
    .await
    .map_err(|error| SearchError::database("commit search document completion", error))
}

fn change(
  input: ProjectionInput,
  generation: &ActiveGeneration,
  source_version: i64,
  permission_version: i64,
  table: SearchTable,
) -> SearchResult<SearchChange> {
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

async fn apply_documents(
  context: &WorkspaceReconcileContext<'_>,
  documents: &[ClaimedDocument],
) -> SearchResult<Vec<BulkItemResult>> {
  let WorkspaceReconcileContext {
    embedded,
    remote,
    generation,
    ..
  } = context;
  if let Some(provider @ SearchProvider::Elasticsearch(_)) = remote {
    let changes = documents
      .iter()
      .flat_map(|document| &document.changes)
      .map(|change| Ok((generation.physical_table(change.table)?, change)))
      .collect::<SearchResult<Vec<_>>>()?;
    let items = provider.apply_bulk(&changes).await?;
    let mut offset = 0;
    return Ok(
      documents
        .iter()
        .map(|document| {
          let end = offset + document.changes.len();
          let items = &items[offset..end];
          offset = end;
          if items.contains(&BulkItemResult::Rejected) {
            BulkItemResult::Rejected
          } else if items.contains(&BulkItemResult::Retry) {
            BulkItemResult::Retry
          } else {
            BulkItemResult::Applied
          }
        })
        .collect(),
    );
  }

  let mut outcomes = Vec::with_capacity(documents.len());
  for document in documents {
    let mut outcome = BulkItemResult::Applied;
    for table in [SearchTable::Doc, SearchTable::Block] {
      let changes = document
        .changes
        .iter()
        .filter(|change| change.table == table)
        .collect::<Vec<_>>();
      if changes.is_empty() {
        continue;
      }
      if let Some(provider) = remote {
        let changes = changes.into_iter().cloned().collect::<Vec<_>>();
        match provider.apply(generation.physical_table(table)?, &changes).await {
          Ok(()) => {}
          Err(SearchError::ProviderUnavailable) => {
            outcome = BulkItemResult::Retry;
            break;
          }
          Err(error) => return Err(error),
        }
      } else {
        let upserts = changes.into_iter().map(|change| change.payload.clone()).collect();
        embedded
          .write_for_generation(generation.id, table.as_str(), upserts)
          .await?;
      }
    }
    outcomes.push(outcome);
  }
  Ok(outcomes)
}

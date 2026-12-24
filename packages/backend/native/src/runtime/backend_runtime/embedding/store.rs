use std::fmt::Write;

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{
  ChunkLocator, EmbeddingFailure, EmbeddingGcResult, FailureClass, IndexProbeClaim, MaterializedChunk, ProjectionClaim,
  RuntimeError, RuntimeResult,
  claim::{SQL_NOT_PAUSED, with_pause_gate},
  validate_vectors,
};

pub(super) async fn queue_sample(pool: &PgPool) -> RuntimeResult<(i64, i64)> {
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin embedding queue sample failed", error))?;
  sqlx::query("SET LOCAL statement_timeout = '3s'")
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("set embedding queue sample timeout failed", error))?;
  let sample = sqlx::query_as(
    r#"SELECT
      (SELECT count(*)::bigint FROM embedding_projections
        WHERE status='running' AND lease_until<=(SELECT clock_timestamp())),
      coalesce((
        SELECT extract(epoch FROM clock_timestamp()-projection.updated_at)::bigint
        FROM embedding_projections projection JOIN embedding_sources source ON source.id=projection.source_id
        WHERE projection.status IN ('pending','retry_wait','running') AND source.deleted_at IS NULL
          AND NOT (source.source_kind='document' AND EXISTS(
            SELECT 1 FROM ai_workspace_ignored_docs ignored
            WHERE ignored.workspace_id=source.workspace_id AND ignored.doc_id=source.source_key))
        ORDER BY projection.updated_at ASC LIMIT 1
      ),0)::bigint"#,
  )
  .fetch_one(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("sample embedding queue failed", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding queue sample failed", error))?;
  Ok(sample)
}

pub(super) async fn workspace_progress(pool: &PgPool, workspace_id: &str) -> RuntimeResult<(i64, i64)> {
  sqlx::query_as(
    r#"SELECT
      count(*)::bigint AS total,
      count(*) FILTER (WHERE projection.status='ready')::bigint AS embedded
    FROM embedding_sources source
    JOIN embedding_workspace_states state ON state.workspace_id=source.workspace_id
    LEFT JOIN embedding_projections projection
      ON projection.source_id=source.id AND projection.index_id=state.active_index_id
    WHERE source.workspace_id=$1
      AND source.deleted_at IS NULL
      AND state.runtime_state='active'
      AND state.active_index_id IS NOT NULL
      AND (
        source.source_kind<>'document'
        OR (
          source.document_projection->>'skipReason' IS NULL
          AND NOT EXISTS(
            SELECT 1 FROM ai_workspace_ignored_docs ignored
            WHERE ignored.workspace_id=source.workspace_id AND ignored.doc_id=source.source_key
          )
        )
      )
      AND (projection.status IS NULL OR projection.status<>'failed')"#,
  )
  .bind(workspace_id)
  .fetch_one(pool)
  .await
  .map_err(|error| RuntimeError::database("load embedding workspace progress failed", error))
}

async fn begin_probe_update(pool: &PgPool) -> RuntimeResult<Transaction<'_, Postgres>> {
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin embedding probe update failed", error))?;
  sqlx::query("SET LOCAL statement_timeout = '5s'")
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("set embedding probe update timeout failed", error))?;
  Ok(transaction)
}

pub(super) async fn complete_index_probe(pool: &PgPool, claim: &IndexProbeClaim) -> RuntimeResult<()> {
  let mut transaction = begin_probe_update(pool).await?;
  sqlx::query(
    r#"WITH completed AS (
      UPDATE embedding_indexes SET health_status='ready',failure_count=0,next_probe_at=NULL,
        probe_lease_owner=NULL,probe_lease_until=NULL,last_error_code=NULL,updated_at=now()
      WHERE id=$1 AND probe_lease_owner=$2 AND probe_lease_until>statement_timestamp()
      RETURNING id,route_source,fingerprint
    ), peers AS MATERIALIZED (
      SELECT peer.id FROM embedding_indexes peer JOIN completed
        ON peer.fingerprint=completed.fingerprint AND peer.id<>completed.id
      WHERE $3 AND completed.route_source='managed' AND peer.route_source='managed'
        AND peer.health_status='retry_wait'
        AND (peer.probe_lease_until IS NULL OR peer.probe_lease_until<=statement_timestamp())
      FOR UPDATE OF peer SKIP LOCKED LIMIT 5000
    )
    UPDATE embedding_indexes peer SET health_status='ready',failure_count=0,next_probe_at=NULL,
      probe_lease_owner=NULL,probe_lease_until=NULL,last_error_code=NULL,updated_at=now()
    FROM peers WHERE peer.id=peers.id"#,
  )
  .bind(claim.id)
  .bind(&claim.probe_lease_owner)
  .bind(claim.route_source == "managed")
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("complete embedding index probe failed", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding probe completion failed", error))
}

pub(super) async fn fail_index_probe(
  pool: &PgPool,
  claim: &IndexProbeClaim,
  code: &str,
  fanout_peers: bool,
) -> RuntimeResult<()> {
  let mut transaction = begin_probe_update(pool).await?;
  sqlx::query(
    r#"WITH failed AS (
      UPDATE embedding_indexes SET health_status='retry_wait',failure_count=failure_count+1,
        next_probe_at=clock_timestamp()+least(interval '6 hours',interval '5 seconds'*
          power(2,least(failure_count,12))*(0.8+(abs(hashtext(id::text)::bigint)%41)/100.0))
          +CASE WHEN $4 AND route_source='managed' THEN interval '1 millisecond' ELSE interval '0' END,
        probe_lease_owner=NULL,probe_lease_until=NULL,last_error_code=$3,updated_at=now()
      WHERE id=$1 AND probe_lease_owner=$2 AND probe_lease_until>statement_timestamp()
      RETURNING id,route_source,fingerprint,next_probe_at
    ), peers AS MATERIALIZED (
      SELECT peer.id,failed.next_probe_at FROM embedding_indexes peer JOIN failed
        ON peer.fingerprint=failed.fingerprint AND peer.id<>failed.id
      WHERE $4 AND failed.route_source='managed' AND peer.route_source='managed'
        AND peer.health_status='retry_wait'
        AND (peer.next_probe_at IS NULL OR peer.next_probe_at<failed.next_probe_at)
        AND (peer.probe_lease_until IS NULL OR peer.probe_lease_until<=statement_timestamp())
      FOR UPDATE OF peer SKIP LOCKED LIMIT 5000
    )
    UPDATE embedding_indexes peer SET next_probe_at=peers.next_probe_at-interval '1 millisecond',
      probe_lease_owner=NULL,probe_lease_until=NULL,last_error_code=$3,updated_at=now()
    FROM peers WHERE peer.id=peers.id"#,
  )
  .bind(claim.id)
  .bind(&claim.probe_lease_owner)
  .bind(code)
  .bind(fanout_peers && claim.route_source == "managed")
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("fail embedding index probe failed", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding probe failure failed", error))
}

pub(super) async fn commit_token(
  pool: &PgPool,
  claim: &ProjectionClaim,
  chunks: &[MaterializedChunk],
) -> RuntimeResult<String> {
  if chunks.is_empty() || chunks.len() > 2048 || !validate_vectors(chunks) {
    return Err(RuntimeError::invalid_input("invalid embedding token"));
  }
  for (index, chunk) in chunks.iter().enumerate() {
    if chunk.index != index as i32 || !locator_matches_claim(&chunk.locator, claim) {
      return Err(RuntimeError::invalid_input("invalid embedding chunk locator"));
    }
  }
  let token = Uuid::new_v4();
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("embedding token transaction failed", error))?;
  let current: bool = sqlx::query_scalar(
    r#"SELECT EXISTS (
      SELECT 1 FROM embedding_workspace_states state
      JOIN embedding_sources source ON source.id=$4 AND source.workspace_id=state.workspace_id
      JOIN embedding_projections projection ON projection.source_id=source.id AND projection.index_id=$2
      WHERE state.workspace_id=$1 AND state.active_index_id=$2 AND state.index_epoch=$3
        AND state.runtime_state='active' AND source.deleted_at IS NULL
        AND source.content_revision=$5 AND source.descriptor_revision=$6 AND source.recipe_revision=$7
        AND projection.status='running' AND projection.lease_token=$8 AND projection.lease_until>clock_timestamp()
    )"#,
  )
  .bind(&claim.workspace_id)
  .bind(claim.index_id)
  .bind(claim.index_epoch)
  .bind(claim.source_id)
  .bind(&claim.content_revision)
  .bind(&claim.descriptor_revision)
  .bind(&claim.recipe_revision)
  .bind(claim.lease_token)
  .fetch_one(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("precheck embedding commit failed", error))?;
  if !current {
    return Err(RuntimeError::invalid_state("stale_embedding_commit"));
  }
  for batch in chunks.chunks(64) {
    insert_chunk_batch(&mut transaction, token, claim, batch).await?;
  }
  let state = sqlx::query_scalar::<_, bool>(
    "SELECT true FROM embedding_workspace_states WHERE workspace_id=$1 AND active_index_id=$2
     AND index_epoch=$3 AND runtime_state='active' FOR UPDATE",
  )
  .bind(&claim.workspace_id)
  .bind(claim.index_id)
  .bind(claim.index_epoch)
  .fetch_optional(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("lock embedding workspace commit fence failed", error))?;
  if state.is_none() {
    return Err(RuntimeError::invalid_state("stale_embedding_commit"));
  }
  let source = sqlx::query_scalar::<_, bool>(
    "SELECT true FROM embedding_sources WHERE id=$1 AND workspace_id=$2 AND deleted_at IS NULL
     AND content_revision=$3 AND descriptor_revision=$4 AND recipe_revision=$5 FOR UPDATE",
  )
  .bind(claim.source_id)
  .bind(&claim.workspace_id)
  .bind(&claim.content_revision)
  .bind(&claim.descriptor_revision)
  .bind(&claim.recipe_revision)
  .fetch_optional(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("lock embedding source commit fence failed", error))?;
  if source.is_none() {
    return Err(RuntimeError::invalid_state("stale_embedding_commit"));
  }
  let previous = sqlx::query_scalar::<_, Option<Uuid>>(
    "SELECT active_generation_token FROM embedding_projections WHERE source_id=$1 AND index_id=$2
     AND status='running' AND lease_token=$3 AND lease_until>clock_timestamp() FOR UPDATE",
  )
  .bind(claim.source_id)
  .bind(claim.index_id)
  .bind(claim.lease_token)
  .fetch_optional(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("lock embedding projection commit fence failed", error))?;
  let Some(previous) = previous else {
    return Err(RuntimeError::invalid_state("stale_embedding_commit"));
  };
  sqlx::query(
    r#"UPDATE embedding_projections SET status='ready',applied_content_revision=$3,
      applied_descriptor_revision=$4,applied_recipe_revision=$5,active_generation_token=$6,
      attempt_count=0,next_attempt_at=NULL,lease_owner=NULL,lease_until=NULL,
      last_error_code=NULL,last_error_detail=NULL,updated_at=now()
    WHERE source_id=$1 AND index_id=$2"#,
  )
  .bind(claim.source_id)
  .bind(claim.index_id)
  .bind(&claim.content_revision)
  .bind(&claim.descriptor_revision)
  .bind(&claim.recipe_revision)
  .bind(token)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("activate embedding token failed", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("embedding token commit failed", error))?;
  if let Some(previous) = previous
    && std::env::var("AFFINE_EMBEDDING_IMMEDIATE_CHUNK_CLEANUP").as_deref() == Ok("1")
    && let Err(error) =
      sqlx::query("DELETE FROM embedding_chunks WHERE generation_token=$1 AND source_id=$2 AND index_id=$3")
        .bind(previous)
        .bind(claim.source_id)
        .bind(claim.index_id)
        .execute(pool)
        .await
  {
    eprintln!("embedding previous generation cleanup failed: {error}");
  }
  Ok(token.to_string())
}

async fn insert_chunk_batch(
  transaction: &mut Transaction<'_, Postgres>,
  token: Uuid,
  claim: &ProjectionClaim,
  batch: &[MaterializedChunk],
) -> RuntimeResult<()> {
  let mut indexes = Vec::with_capacity(batch.len());
  let mut contents = Vec::with_capacity(batch.len());
  let mut vectors = Vec::with_capacity(batch.len());
  let mut doc_ids = Vec::with_capacity(batch.len());
  let mut artifact_ids = Vec::with_capacity(batch.len());
  let mut unit_ids = Vec::with_capacity(batch.len());
  let mut visibilities = Vec::with_capacity(batch.len());
  let mut block_ids = Vec::with_capacity(batch.len());
  let mut element_ids = Vec::with_capacity(batch.len());
  let mut frame_ids = Vec::with_capacity(batch.len());
  for chunk in batch {
    indexes.push(chunk.index);
    contents.push(chunk.content.as_str());
    vectors.push(vector_literal(&chunk.embedding));
    let (doc, artifact, unit, visibility, block, element, frame) = match &chunk.locator {
      ChunkLocator::Document {
        doc_id,
        unit_id,
        visibility,
        block_id,
        element_id,
        frame_id,
      } => (
        Some(doc_id.as_str()),
        None,
        Some(unit_id.as_str()),
        Some(visibility.as_str()),
        block_id.as_deref(),
        element_id.as_deref(),
        frame_id.as_deref(),
      ),
      ChunkLocator::Artifact { artifact_id } => (None, Some(*artifact_id), None, None, None, None, None),
    };
    doc_ids.push(doc);
    artifact_ids.push(artifact);
    unit_ids.push(unit);
    visibilities.push(visibility);
    block_ids.push(block);
    element_ids.push(element);
    frame_ids.push(frame);
  }
  sqlx::query(
    r#"INSERT INTO embedding_chunks(
      generation_token,workspace_id,index_id,source_id,source_kind,chunk_index,content,embedding,
      doc_id,artifact_id,unit_id,visibility,block_id,element_id,frame_id
    )
    SELECT $1,$2,$3,$4,$5,chunk_index,content,embedding::vector,doc_id,artifact_id,
      unit_id,visibility,block_id,element_id,frame_id
    FROM unnest($6::int[],$7::text[],$8::text[],$9::text[],$10::uuid[],$11::text[],$12::text[],
      $13::text[],$14::text[],$15::text[]) AS batch(
      chunk_index,content,embedding,doc_id,artifact_id,unit_id,visibility,block_id,element_id,frame_id
    )"#,
  )
  .bind(token)
  .bind(&claim.workspace_id)
  .bind(claim.index_id)
  .bind(claim.source_id)
  .bind(&claim.source_kind)
  .bind(indexes)
  .bind(contents)
  .bind(vectors)
  .bind(doc_ids)
  .bind(artifact_ids)
  .bind(unit_ids)
  .bind(visibilities)
  .bind(block_ids)
  .bind(element_ids)
  .bind(frame_ids)
  .execute(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("insert embedding chunk batch failed", error))?;
  Ok(())
}

pub(super) async fn fail_projection(
  pool: &PgPool,
  claim: &ProjectionClaim,
  failure: EmbeddingFailure,
) -> RuntimeResult<()> {
  if failure.code == "lease_expired" {
    return super::release_projection(pool, claim).await;
  }
  if failure.class == FailureClass::RetryableIndex {
    let mut transaction = pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin embedding index failure transaction failed", error))?;
    let count_attempt = failure.code == "provider_unavailable";
    let updated: Option<String> = sqlx::query_scalar(
      r#"UPDATE embedding_projections SET
        status=CASE WHEN $4 AND attempt_count+1>=10 THEN 'failed' ELSE 'pending' END,
        attempt_count=CASE WHEN $4 THEN attempt_count+1 ELSE attempt_count END,
        next_attempt_at=NULL,
        lease_owner=NULL,lease_until=NULL,
        last_error_code=$5,last_error_detail=$6,updated_at=now()
      WHERE source_id=$1 AND index_id=$2 AND lease_token=$3 AND status='running'
      RETURNING status"#,
    )
    .bind(claim.source_id)
    .bind(claim.index_id)
    .bind(claim.lease_token)
    .bind(count_attempt)
    .bind(failure.code)
    .bind(failure.detail)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("release embedding projection after index failure failed", error))?;
    let Some(next_status) = updated else {
      return Ok(());
    };
    if next_status != "failed" {
      sqlx::query(
        r#"UPDATE embedding_indexes SET health_status='retry_wait',failure_count=failure_count+1,
        next_probe_at=clock_timestamp()+least(interval '6 hours',interval '5 seconds'*
          power(2,least(failure_count,12))),
        probe_lease_owner=CASE WHEN probe_lease_until>statement_timestamp() THEN probe_lease_owner END,
        probe_lease_until=CASE WHEN probe_lease_until>statement_timestamp() THEN probe_lease_until END,
        last_error_code=$2,updated_at=now() WHERE id=$1"#,
      )
      .bind(claim.index_id)
      .bind(failure.code)
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("update embedding index retry gate failed", error))?;
    }
    transaction
      .commit()
      .await
      .map_err(|error| RuntimeError::database("commit embedding index failure transaction failed", error))?;
    return Ok(());
  }
  let retryable = failure.class == FailureClass::RetryableProjection;
  sqlx::query(
    r#"UPDATE embedding_projections SET
      status=CASE WHEN $4 AND attempt_count+1<10 THEN 'retry_wait' ELSE 'failed' END,
      attempt_count=attempt_count+1,
      next_attempt_at=CASE WHEN $4 AND attempt_count+1<10 THEN
        clock_timestamp()+least(interval '6 hours',interval '5 seconds'*power(2,least(attempt_count,12))) ELSE NULL END,
      lease_owner=NULL,lease_until=NULL,last_error_code=$5,last_error_detail=$6,updated_at=now()
    WHERE source_id=$1 AND index_id=$2 AND lease_token=$3 AND status='running'"#,
  )
  .bind(claim.source_id)
  .bind(claim.index_id)
  .bind(claim.lease_token)
  .bind(retryable)
  .bind(failure.code)
  .bind(failure.detail)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("fail embedding projection failed", error))?;
  Ok(())
}

pub(in crate::runtime::backend_runtime) async fn database_paused(pool: &PgPool) -> RuntimeResult<bool> {
  sqlx::query_scalar::<_, bool>(SQL_NOT_PAUSED)
    .fetch_one(pool)
    .await
    .map(|not_paused| !not_paused)
    .map_err(|error| RuntimeError::database("load embedding pause failed", error))
}

pub(super) async fn gc(pool: &PgPool, reconcile: bool, normalize_managed: bool) -> RuntimeResult<EmbeddingGcResult> {
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin embedding gc failed", error))?;
  sqlx::query("SET LOCAL statement_timeout = '5s'")
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("set embedding gc timeout failed", error))?;
  let acquired: bool = sqlx::query_scalar(with_pause_gate!("SELECT pg_try_advisory_xact_lock($1) AND ", ""))
    .bind(0x4146_4649_4e45_0047i64)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("acquire embedding gc lock failed", error))?;
  if !acquired {
    return Ok(EmbeddingGcResult::default());
  }

  let (chunks, more) = gc_chunk_generations(&mut transaction).await?;
  let (indexes, inactive_chunks, inactive_backlog) = gc_inactive_indexes(&mut transaction).await?;
  let normalized = if normalize_managed {
    Some(
      sqlx::query(
        r#"WITH pending AS (
      SELECT id FROM embedding_indexes
      WHERE route_source='managed' AND health_status='pending'
      FOR UPDATE SKIP LOCKED LIMIT 5000
    )
    UPDATE embedding_indexes index_fact SET health_status='ready',failure_count=0,next_probe_at=NULL,
      probe_lease_owner=NULL,probe_lease_until=NULL,last_error_code=NULL,updated_at=now()
    FROM pending WHERE index_fact.id=pending.id"#,
      )
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("normalize pending managed embedding indexes failed", error))?
      .rows_affected(),
    )
  } else {
    None
  };
  if reconcile {
    super::source::reconcile_artifacts(&mut transaction).await?;
  }
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding gc failed", error))?;
  Ok(EmbeddingGcResult {
    indexes,
    chunks: chunks + inactive_chunks,
    normalized,
    backlog: more || inactive_backlog || normalized == Some(5000),
  })
}

async fn gc_chunk_generations(transaction: &mut Transaction<'_, Postgres>) -> RuntimeResult<(u64, bool)> {
  let (cursor, deleted): (Option<Uuid>, i64) = sqlx::query_as(
    r#"WITH RECURSIVE position AS (
      SELECT (
        SELECT (payload->>'token')::uuid FROM runtime_states WHERE purpose='embedding:gc' AND token_hash='chunk_cursor'
      ) AS cursor
    ), tokens(generation_token, visited) AS (
      SELECT first.generation_token, 1 FROM position
      CROSS JOIN LATERAL (
        (
          SELECT generation_token FROM embedding_chunks
          WHERE position.cursor IS NULL ORDER BY generation_token LIMIT 1
        ) UNION ALL (
          SELECT generation_token FROM embedding_chunks WHERE generation_token>position.cursor
          ORDER BY generation_token LIMIT 1
        )
      ) first
      UNION ALL
      SELECT next.generation_token, tokens.visited+1 FROM tokens
      CROSS JOIN LATERAL (
        SELECT generation_token FROM embedding_chunks WHERE generation_token>tokens.generation_token
        ORDER BY generation_token LIMIT 1
      ) next
      WHERE tokens.visited<256
    ), victims AS MATERIALIZED (
      SELECT chunk.ctid, tokens.generation_token FROM (SELECT * FROM tokens ORDER BY visited) tokens
      CROSS JOIN LATERAL (
        SELECT chunk.ctid FROM embedding_chunks chunk
        WHERE chunk.generation_token=tokens.generation_token
          AND chunk.created_at<statement_timestamp()-interval '1 hour'
          AND NOT EXISTS(
            SELECT 1 FROM embedding_projections projection WHERE projection.source_id=chunk.source_id
              AND projection.index_id=chunk.index_id AND projection.active_generation_token=chunk.generation_token)
        FOR UPDATE OF chunk SKIP LOCKED LIMIT 1000
      ) chunk
      ORDER BY tokens.visited LIMIT 1000
    ), removed AS (
      DELETE FROM embedding_chunks WHERE ctid=ANY(ARRAY(SELECT ctid FROM victims))
      RETURNING 1
    ), summary AS (
      SELECT (SELECT count(*) FROM removed) AS deleted,
        (SELECT generation_token FROM victims ORDER BY generation_token DESC LIMIT 1) AS last_victim,
        (SELECT count(*) FROM tokens) AS scanned
    )
    SELECT CASE
        WHEN deleted=1000 THEN coalesce(
          (SELECT generation_token FROM tokens WHERE generation_token<last_victim
            ORDER BY generation_token DESC LIMIT 1),
          (SELECT cursor FROM position))
        WHEN scanned=256 THEN (SELECT generation_token FROM tokens ORDER BY visited DESC LIMIT 1)
      END, deleted
    FROM summary"#,
  )
  .fetch_one(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("delete orphan embedding chunks failed", error))?;
  let more = deleted > 0;
  sqlx::query(
    r#"INSERT INTO runtime_states(purpose,token_hash,payload,expires_at)
       SELECT 'embedding:gc','chunk_cursor',jsonb_build_object('token',$1::uuid),'infinity'::timestamptz
       ON CONFLICT(purpose,token_hash) DO UPDATE SET payload=excluded.payload,updated_at=now()"#,
  )
  .bind(cursor)
  .execute(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("save embedding gc cursor failed", error))?;
  Ok((deleted as u64, more))
}

async fn gc_inactive_indexes(transaction: &mut Transaction<'_, Postgres>) -> RuntimeResult<(u64, u64, bool)> {
  let batches: Vec<(Uuid, String)> = sqlx::query_as(
    r#"SELECT id,workspace_id FROM embedding_indexes index_fact
      WHERE inactive_at<statement_timestamp()-interval '7 days'
        AND NOT EXISTS(SELECT 1 FROM embedding_workspace_states state WHERE state.active_index_id=index_fact.id)
      ORDER BY inactive_at LIMIT 2 FOR UPDATE OF index_fact SKIP LOCKED"#,
  )
  .fetch_all(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("claim inactive embedding indexes failed", error))?;
  let mut index_count = 0;
  let mut chunk_count = 0;
  for (index, workspace) in &batches {
    chunk_count += sqlx::query(
      r#"DELETE FROM embedding_chunks WHERE ctid=ANY(ARRAY(
        SELECT chunk.ctid FROM embedding_chunks chunk
        WHERE chunk.workspace_id=$1 AND chunk.index_id=$2
          AND chunk.created_at<statement_timestamp()-interval '1 hour'
        FOR UPDATE OF chunk SKIP LOCKED LIMIT 1000
      ))"#,
    )
    .bind(workspace)
    .bind(index)
    .execute(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("drain inactive embedding chunks failed", error))?
    .rows_affected();
    sqlx::query(
      r#"DELETE FROM embedding_projections WHERE ctid=ANY(ARRAY(
        SELECT p.ctid FROM embedding_projections p WHERE p.index_id=$2
          AND NOT EXISTS(SELECT 1 FROM embedding_chunks chunk WHERE chunk.workspace_id=$1 AND chunk.index_id=$2)
        FOR UPDATE OF p SKIP LOCKED LIMIT 2000
      ))"#,
    )
    .bind(workspace)
    .bind(index)
    .execute(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("drain inactive embedding projections failed", error))?;
    index_count += sqlx::query(
      r#"DELETE FROM embedding_indexes WHERE id=$2
        AND NOT EXISTS(SELECT 1 FROM embedding_chunks chunk WHERE chunk.workspace_id=$1 AND chunk.index_id=$2)
        AND NOT EXISTS(SELECT 1 FROM embedding_projections projection WHERE projection.index_id=$2)"#,
    )
    .bind(workspace)
    .bind(index)
    .execute(&mut **transaction)
    .await
    .map_err(|error| RuntimeError::database("delete drained embedding index failed", error))?
    .rows_affected();
  }
  Ok((
    index_count,
    chunk_count,
    batches.len() == 2 || index_count < batches.len() as u64,
  ))
}

fn locator_matches_claim(locator: &ChunkLocator, claim: &ProjectionClaim) -> bool {
  matches!(
    (claim.source_kind.as_str(), locator),
    ("document", ChunkLocator::Document { .. }) | ("artifact", ChunkLocator::Artifact { .. })
  )
}

fn vector_literal(vector: &[f32]) -> String {
  let mut literal = String::with_capacity(vector.len() * 8 + 2);
  literal.push('[');
  for (index, value) in vector.iter().enumerate() {
    if index > 0 {
      literal.push(',');
    }
    write!(literal, "{value}").expect("write vector literal to a string");
  }
  literal.push(']');
  literal
}

#[cfg(test)]
mod tests {
  use super::{super::claim_projection, *};

  #[tokio::test]
  async fn embedding_gc_resumes_capped_generations_and_slows_after_active_only_windows() -> anyhow::Result<()> {
    use crate::runtime::migrations::{
      EMBEDDING_TEST_LOCK, embedding_test_schema, migrate_embedding_tables, migrate_runtime_tables,
    };

    let Ok(url) = std::env::var("DATABASE_URL") else {
      return Ok(());
    };
    let _guard = EMBEDDING_TEST_LOCK.lock().await;
    let (admin, pool, schema) = embedding_test_schema(&url).await?;
    migrate_runtime_tables(&pool).await?;
    assert!(migrate_embedding_tables(&pool).await.enabled);
    sqlx::raw_sql(
      "INSERT INTO embedding_indexes(id,workspace_id,fingerprint,route_source,provider,model_id,endpoint_fingerprint,
        contract_version,health_status) \
       VALUES(lpad('1',32,'0')::uuid,'gc','gc','managed','openai','test','test',1,'ready');
      INSERT INTO embedding_sources(id,workspace_id,source_kind,source_key,content_revision,descriptor_revision,
        recipe_revision,document_projection)
        SELECT lpad(to_hex(n),32,'0')::uuid,'gc','document',n::text,'1','1','1','{}' FROM generate_series(1,257) n;
      INSERT INTO embedding_projections(source_id,index_id,status,active_generation_token)
        SELECT id,lpad('1',32,'0')::uuid,'ready',lpad(to_hex(3+source_key::int),32,'0')::uuid FROM embedding_sources;
      INSERT INTO embedding_chunks(generation_token,workspace_id,index_id,source_id,chunk_index,content,embedding,
        source_kind,doc_id,created_at)
        SELECT token,'gc',index_id,source_id,chunk,'content',array_fill(0.1::real,ARRAY[1024])::vector,
          'document','doc',now()-interval '2 hours' FROM (
          SELECT active_generation_token token,index_id,source_id,0 chunk FROM embedding_projections
          UNION ALL SELECT lpad('3',32,'0')::uuid,lpad('1',32,'0')::uuid,lpad('1',32,'0')::uuid,n
            FROM generate_series(1,1001) n
        ) fixture;
      INSERT INTO runtime_states(purpose,token_hash,payload,expires_at)
        VALUES('embedding:gc','chunk_cursor',jsonb_build_object('token',lpad('2',32,'0')::uuid),'infinity');",
    )
    .execute(&pool)
    .await?;
    let cursor = || {
      sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT (payload->>'token')::uuid FROM runtime_states WHERE purpose='embedding:gc' AND \
         token_hash='chunk_cursor'",
      )
      .fetch_one(&pool)
    };
    let first = gc(&pool, false, false).await?;
    assert_eq!((first.chunks, first.backlog, first.normalized), (1000, true, None));
    assert_eq!(cursor().await?, Some(Uuid::from_u128(2)));
    sqlx::raw_sql(
      "CREATE FUNCTION pause_after_chunk_delete() RETURNS trigger LANGUAGE plpgsql AS $$
       BEGIN
         INSERT INTO runtime_states(purpose,token_hash,payload,expires_at)
         VALUES('embedding:control','pause','{}','infinity') ON CONFLICT DO NOTHING;
         RETURN NULL;
       END $$;
       CREATE TRIGGER pause_after_chunk_delete AFTER DELETE ON embedding_chunks
       FOR EACH ROW EXECUTE FUNCTION pause_after_chunk_delete();",
    )
    .execute(&pool)
    .await?;
    let second = gc(&pool, false, false).await?;
    assert_eq!((second.chunks, second.backlog), (1, true));
    assert!(cursor().await?.is_some_and(|token| token > Uuid::from_u128(2)));
    assert!(database_paused(&pool).await?);
    sqlx::query("DELETE FROM runtime_states WHERE purpose IN ('embedding:gc','embedding:control')")
      .execute(&pool)
      .await?;
    let active_only = gc(&pool, false, false).await?;
    assert_eq!((active_only.chunks, active_only.backlog), (0, false));
    assert!(cursor().await?.is_some());
    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
      .execute(&admin)
      .await?;
    Ok(())
  }

  #[tokio::test]
  async fn source_reconciliation_fences_leases_and_gc_preserves_current_facts() {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let _guard = crate::runtime::migrations::EMBEDDING_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&database_url).await.unwrap();
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status) \
       VALUES('workspace_doc_lifecycle_activation','global','active') ON CONFLICT(kind,scope) DO UPDATE SET \
       status='active'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
      crate::runtime::migrations::migrate_embedding_tables(&pool)
        .await
        .enabled
    );
    for table in ["embedding_projections", "embedding_indexes"] {
      let mut blocker = pool.begin().await.unwrap();
      sqlx::query(&format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE"))
        .execute(&mut *blocker)
        .await
        .unwrap();
      let result = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        if table == "embedding_projections" {
          claim_projection(&pool, "blocked-worker").await.map(|_| ())
        } else {
          super::super::claim_index_probe(&pool, "blocked-worker")
            .await
            .map(|_| ())
        }
      })
      .await
      .expect("claim must be bounded by a database timeout");
      assert!(result.unwrap_err().to_string().contains("statement timeout"));
      blocker.rollback().await.unwrap();
    }
    let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(timeout, "0");
    sqlx::query("DELETE FROM embedding_workspace_states WHERE workspace_id LIKE 'rust-test-store-%'")
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM embedding_indexes WHERE workspace_id LIKE 'rust-test-store-%'")
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM embedding_sources WHERE workspace_id LIKE 'rust-test-store-%'")
      .execute(&pool)
      .await
      .unwrap();
    let workspace_id = format!("rust-test-store-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,'doc',decode('0000','hex'),to_timestamp(1))",
    )
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let index_id = Uuid::new_v4();
    let source_id = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO embedding_indexes(
        id,workspace_id,fingerprint,route_source,provider,model_id,
        endpoint_fingerprint,contract_version,health_status)
      VALUES($1,$2,'active','byok','openai','model','endpoint',1,'ready')"#,
    )
    .bind(index_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO embedding_workspace_states(workspace_id,active_index_id,runtime_state) VALUES($1,$2,'active')",
    )
    .bind(&workspace_id)
    .bind(index_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO embedding_sources(
        id,workspace_id,source_kind,source_key,content_revision,
        descriptor_revision,recipe_revision,document_projection)
      VALUES($1,$2,'document','doc','1000','descriptor','recipe','{}')"#,
    )
    .bind(source_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO embedding_projections(source_id,index_id,status,priority) VALUES($1,$2,'pending',2147483647)",
    )
    .bind(source_id)
    .bind(index_id)
    .execute(&pool)
    .await
    .unwrap();

    let cancelled = claim_projection(&pool, "cancelled-worker").await.unwrap().unwrap();
    super::super::release_projection(&pool, &cancelled).await.unwrap();
    let attempts: i32 = sqlx::query_scalar("SELECT attempt_count FROM embedding_projections WHERE source_id=$1")
      .bind(source_id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(attempts, 0);
    let stale = claim_projection(&pool, "worker-a").await.unwrap().unwrap();
    super::super::release_projection(&pool, &cancelled).await.unwrap();
    let lease_owner: Option<String> =
      sqlx::query_scalar("SELECT lease_owner FROM embedding_projections WHERE source_id=$1 AND index_id=$2")
        .bind(source_id)
        .bind(index_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(lease_owner.as_deref(), Some("worker-a"));
    sqlx::query("UPDATE embedding_projections SET lease_until=now()-interval '1 second' WHERE source_id=$1")
      .bind(source_id)
      .execute(&pool)
      .await
      .unwrap();
    let current = claim_projection(&pool, "worker-b").await.unwrap().unwrap();
    assert!(current.lease_token > stale.lease_token);
    let chunk = |content: &str| MaterializedChunk {
      index: 0,
      content: content.to_string(),
      embedding: vec![0.0; 1024],
      locator: ChunkLocator::Document {
        doc_id: "doc".to_string(),
        unit_id: "unit".to_string(),
        visibility: "page".to_string(),
        block_id: None,
        element_id: None,
        frame_id: None,
      },
    };
    assert!(commit_token(&pool, &stale, &[chunk("stale")]).await.is_err());
    fail_projection(
      &pool,
      &stale,
      EmbeddingFailure {
        code: "provider_unavailable",
        detail: None,
        class: FailureClass::RetryableIndex,
      },
    )
    .await
    .unwrap();
    let current_state: (String, Option<String>, String) = sqlx::query_as(
      r#"SELECT projection.status,projection.lease_owner,index.health_status
      FROM embedding_projections projection
      JOIN embedding_indexes index ON index.id=projection.index_id
      WHERE projection.source_id=$1 AND projection.index_id=$2"#,
    )
    .bind(source_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
      current_state,
      ("running".to_string(), Some("worker-b".to_string()), "ready".to_string())
    );
    let first_token = commit_token(&pool, &current, &[chunk("first")]).await.unwrap();
    let requested = [crate::runtime::types::DocumentEmbeddingProjectionInput {
      skip_reason: None,
      doc_id: "doc".to_string(),
      revision: "1000".to_string(),
      source_hash: "descriptor".to_string(),
      units: Vec::new(),
    }];
    assert_eq!(
      super::super::source::document_readiness(&pool, &workspace_id, &requested)
        .await
        .unwrap(),
      (1, 0)
    );
    sqlx::query("UPDATE embedding_projections SET status='failed' WHERE source_id=$1 AND index_id=$2")
      .bind(source_id)
      .bind(index_id)
      .execute(&pool)
      .await
      .unwrap();
    assert_eq!(
      super::super::source::document_readiness(&pool, &workspace_id, &requested)
        .await
        .unwrap(),
      (0, 1)
    );
    sqlx::query("UPDATE embedding_projections SET status='ready' WHERE source_id=$1 AND index_id=$2")
      .bind(source_id)
      .bind(index_id)
      .execute(&pool)
      .await
      .unwrap();
    let unavailable = [crate::runtime::types::DocumentEmbeddingProjectionInput {
      revision: "not-current".to_string(),
      ..requested[0].clone()
    }];
    assert!(
      super::super::source::document_readiness(&pool, &workspace_id, &unavailable)
        .await
        .unwrap_err()
        .to_string()
        .contains("embedding_selected_sources_processing")
    );

    sqlx::query("UPDATE embedding_sources SET content_revision=content_revision WHERE id=$1")
      .bind(source_id)
      .execute(&pool)
      .await
      .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM embedding_projections WHERE source_id=$1")
      .bind(source_id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(status, "ready");
    sqlx::query("UPDATE embedding_sources SET content_revision='2000' WHERE id=$1")
      .bind(source_id)
      .execute(&pool)
      .await
      .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM embedding_projections WHERE source_id=$1")
      .bind(source_id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(status, "pending");
    let refreshed = claim_projection(&pool, "worker-c").await.unwrap().unwrap();
    let second_token = commit_token(&pool, &refreshed, &[chunk("second")]).await.unwrap();
    assert_ne!(first_token, second_token);
    sqlx::query("UPDATE snapshots SET updated_at=to_timestamp(2) WHERE workspace_id=$1 AND guid='doc'")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let updated = [crate::runtime::types::DocumentEmbeddingProjectionInput {
      revision: "2000".to_string(),
      ..requested[0].clone()
    }];
    super::super::source::sync_documents(&pool, &workspace_id, &updated, i32::MAX)
      .await
      .unwrap();
    let recipe_changed = claim_projection(&pool, "worker-d").await.unwrap().unwrap();
    commit_token(&pool, &recipe_changed, &[chunk("updated recipe")])
      .await
      .unwrap();
    super::super::source::sync_documents(&pool, &workspace_id, &updated, i32::MAX)
      .await
      .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM embedding_projections WHERE source_id=$1")
      .bind(source_id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(status, "ready");
    sqlx::query("UPDATE embedding_chunks SET created_at=now()-interval '2 hours' WHERE generation_token=$1")
      .bind(Uuid::parse_str(&first_token).unwrap())
      .execute(&pool)
      .await
      .unwrap();
    let inactive_index = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO embedding_indexes(
        id,workspace_id,fingerprint,route_source,provider,model_id,
        endpoint_fingerprint,contract_version,health_status,inactive_at)
      VALUES($1,$2,'inactive','byok','openai','old','endpoint',1,'ready',now()-interval '8 days')"#,
    )
    .bind(inactive_index)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let result = gc(&pool, false, true).await.unwrap();
    assert_eq!(result.chunks, 1);
    assert_eq!(result.indexes, 1);

    sqlx::query("UPDATE snapshots SET updated_at=to_timestamp(3) WHERE workspace_id=$1 AND guid='doc'")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let skipped = [crate::runtime::types::DocumentEmbeddingProjectionInput {
      revision: "3000".to_string(),
      skip_reason: Some("document_contains_nul".to_string()),
      ..updated[0].clone()
    }];
    super::super::source::sync_documents(&pool, &workspace_id, &skipped, i32::MAX)
      .await
      .unwrap();
    let skipped_state: (String, Option<String>, String) = sqlx::query_as(
      "SELECT projection.status,projection.last_error_code,source.content_revision FROM embedding_projections \
       projection JOIN embedding_sources source ON source.id=projection.source_id WHERE source.id=$1",
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
      skipped_state,
      ("failed".into(), Some("document_contains_nul".into()), "3000".into())
    );
    assert!(claim_projection(&pool, "skip-check").await.unwrap().is_none());
    sqlx::query("UPDATE snapshots SET updated_at=to_timestamp(4) WHERE workspace_id=$1 AND guid='doc'")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let repaired = [crate::runtime::types::DocumentEmbeddingProjectionInput {
      revision: "4000".to_string(),
      ..updated[0].clone()
    }];
    super::super::source::sync_documents(&pool, &workspace_id, &repaired, i32::MAX)
      .await
      .unwrap();
    let stale_failure = [crate::runtime::types::DocumentEmbeddingProjectionInput {
      skip_reason: Some("invalid_document".into()),
      ..skipped[0].clone()
    }];
    super::super::source::sync_documents(&pool, &workspace_id, &stale_failure, i32::MAX)
      .await
      .unwrap();
    let current: (String, Option<String>) = sqlx::query_as(
      "SELECT source.content_revision,projection.last_error_code FROM embedding_sources source JOIN \
       embedding_projections projection ON projection.source_id=source.id WHERE source.id=$1",
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(current, ("4000".into(), Some("document_contains_nul".into())));
    let repaired_claim = claim_projection(&pool, "repaired-worker").await.unwrap().unwrap();
    assert_eq!(repaired_claim.content_revision, "4000");
    assert_eq!(repaired_claim.source_id, source_id);

    for root in [vec![0xffu8], vec![0u8, 0]] {
      sqlx::query(
        "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now()) ON \
         CONFLICT(workspace_id,guid) DO UPDATE SET blob=excluded.blob",
      )
      .bind(&workspace_id)
      .bind(root)
      .execute(&pool)
      .await
      .unwrap();
      super::super::source::sync_documents(&pool, &workspace_id, &repaired, i32::MAX)
        .await
        .unwrap();
      let deleted: bool = sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM embedding_sources WHERE id=$1")
        .bind(source_id)
        .fetch_one(&pool)
        .await
        .unwrap();
      assert!(!deleted);
    }
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();
    super::super::source::sync_documents(&pool, &workspace_id, &repaired, i32::MAX)
      .await
      .unwrap();
    let skipped_legacy: (String, Option<String>) = sqlx::query_as(
      "SELECT descriptor_revision,document_projection->>'skipReason' FROM embedding_sources WHERE id=$1",
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(skipped_legacy.1.as_deref(), Some("legacy_inactive"));
    let needs_membership_refresh = "SELECT split_part(source.descriptor_revision,':',1) <> ((extract(epoch FROM \
                                    root.updated_at)*1000)::bigint)::text FROM embedding_sources source JOIN \
                                    snapshots root ON root.workspace_id=source.workspace_id AND \
                                    root.guid=root.workspace_id WHERE source.id=$1";
    assert!(
      !sqlx::query_scalar::<_, bool>(needs_membership_refresh)
        .bind(source_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    let restored_root = affine_doc_loader::add_doc_to_root_doc(Vec::new(), "doc", None).unwrap();
    sqlx::query(
      "UPDATE snapshots SET blob=$2,updated_at=updated_at+interval '1 second' WHERE workspace_id=$1 AND guid=$1",
    )
    .bind(&workspace_id)
    .bind(restored_root)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
      sqlx::query_scalar::<_, bool>(needs_membership_refresh)
        .bind(source_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    super::super::source::sync_documents(&pool, &workspace_id, &repaired, i32::MAX)
      .await
      .unwrap();
    let restored_legacy: (String, Option<String>) = sqlx::query_as(
      "SELECT descriptor_revision,document_projection->>'skipReason' FROM embedding_sources WHERE id=$1",
    )
    .bind(source_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_ne!(skipped_legacy.0, restored_legacy.0);
    assert_eq!(restored_legacy.1, None);
    assert!(
      !sqlx::query_scalar::<_, bool>(needs_membership_refresh)
        .bind(source_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status) \
       VALUES('workspace_doc_lifecycle_activation','global','active')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut trash = pool.begin().await.unwrap();
    sqlx::query(
      "INSERT INTO workspace_pages(workspace_id,page_id,lifecycle_state,lifecycle_changed_at) \
       VALUES($1,'doc','trashed',now())",
    )
    .bind(&workspace_id)
    .execute(&mut *trash)
    .await
    .unwrap();
    sqlx::query("UPDATE embedding_sources SET deleted_at=now() WHERE id=$1")
      .bind(source_id)
      .execute(&mut *trash)
      .await
      .unwrap();
    trash.commit().await.unwrap();
    super::super::source::sync_documents(&pool, &workspace_id, &repaired, i32::MAX)
      .await
      .unwrap();
    assert!(
      sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NOT NULL FROM embedding_sources WHERE id=$1")
        .bind(source_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    sqlx::query(
      "UPDATE workspace_pages SET lifecycle_state=NULL,lifecycle_changed_at=now() WHERE workspace_id=$1 AND \
       page_id='doc'",
    )
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    super::super::source::sync_documents(&pool, &workspace_id, &requested, i32::MAX)
      .await
      .unwrap();
    assert!(
      sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NOT NULL FROM embedding_sources WHERE id=$1")
        .bind(source_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    super::super::source::sync_documents(&pool, &workspace_id, &repaired, i32::MAX)
      .await
      .unwrap();
    assert!(
      !sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NOT NULL FROM embedding_sources WHERE id=$1")
        .bind(source_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );

    let repaired_claim = claim_projection(&pool, "cleanup-worker").await.unwrap().unwrap();
    assert_eq!(repaired_claim.source_id, source_id);

    crate::runtime::migrations::migrate_runtime_tables(&pool).await.unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    let cleanup_claim = repaired_claim;
    let commit_pool = sqlx::postgres::PgPoolOptions::new()
      .max_connections(1)
      .connect(&database_url)
      .await
      .unwrap();
    let commit_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
      .fetch_one(&commit_pool)
      .await
      .unwrap();
    let mut state_blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT workspace_id FROM embedding_workspace_states WHERE workspace_id=$1 FOR UPDATE")
      .bind(&workspace_id)
      .execute(&mut *state_blocker)
      .await
      .unwrap();
    let claim = cleanup_claim.clone();
    let committing = tokio::spawn(async move {
      let result = commit_token(&commit_pool, &claim, &[chunk("finishing during workspace cleanup")]).await;
      commit_pool.close().await;
      result
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
      loop {
        let waiting: bool = sqlx::query_scalar("SELECT cardinality(pg_blocking_pids($1)) > 0")
          .bind(commit_pid)
          .fetch_one(&pool)
          .await
          .unwrap();
        if waiting {
          break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
      }
    })
    .await
    .expect("embedding commit must reach its state fence after inserting chunks");
    let config_dir = tempfile::tempdir().unwrap();
    let config_path = config_dir.path().join("config.json");
    let storage = |bucket: &str| {
      serde_json::json!({
        "provider": "fs", "bucket": bucket, "config": { "path": config_dir.path() }
      })
    };
    std::fs::write(
      &config_path,
      serde_json::to_vec(&serde_json::json!({
        "deployment": { "type": "cloud" },
        "db": { "datasourceUrl": database_url },
        "storages": { "blob.storage": storage("blobs"), "avatar.storage": storage("avatars") },
        "copilot": { "storage": storage("copilot") }
      }))
      .unwrap(),
    )
    .unwrap();
    let config =
      crate::runtime::config::ServerConfigHandle::new(config_path.to_string_lossy().into_owned(), None).unwrap();
    let runtime = crate::runtime::storage_runtime::StorageRuntime::new(&config).unwrap();
    runtime.start().await.unwrap();
    let cleanup_workspace = workspace_id.clone();
    let deleting = tokio::spawn(async move { runtime.delete_workspace_objects(cleanup_workspace, None).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
      loop {
        let waiting: bool = sqlx::query_scalar(
          "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE query LIKE 'DELETE FROM embedding_sources%' AND \
           $1=ANY(pg_blocking_pids(pid)))",
        )
        .bind(commit_pid)
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting {
          break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
      }
    })
    .await
    .expect("workspace cleanup must wait for the in-flight generation's source reference");
    state_blocker.rollback().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
      committing.await.unwrap().unwrap();
      deleting.await.unwrap().unwrap();
    })
    .await
    .expect("workspace cleanup and embedding commit must complete without a lock cycle");
    assert!(
      commit_token(&pool, &cleanup_claim, &[chunk("must not resurrect")])
        .await
        .is_err()
    );
    for table in [
      "embedding_sources",
      "embedding_projections",
      "embedding_chunks",
      "embedding_indexes",
      "embedding_workspace_states",
    ] {
      let (column, value) = if table == "embedding_projections" {
        ("source_id::text", source_id.to_string())
      } else {
        ("workspace_id", workspace_id.clone())
      };
      let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE {column}=$1"))
        .bind(value)
        .fetch_one(&pool)
        .await
        .unwrap();
      assert_eq!(count, 0, "workspace cleanup left rows in {table}");
    }
    let unavailable = [crate::runtime::types::DocumentEmbeddingProjectionInput {
      revision: "2000".to_string(),
      ..requested[0].clone()
    }];
    assert!(
      super::super::source::document_readiness(&pool, &workspace_id, &unavailable)
        .await
        .unwrap_err()
        .to_string()
        .contains("embedding_selected_sources_processing")
    );
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();
  }

  #[tokio::test]
  async fn claim_projection_preserves_priority_order_and_skips_ineligible_buckets_at_scale() {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let _guard = crate::runtime::migrations::EMBEDDING_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&database_url).await.unwrap();
    assert!(
      crate::runtime::migrations::migrate_embedding_tables(&pool)
        .await
        .enabled
    );
    let prefix = format!("claim-scale-{}", Uuid::new_v4().simple());

    async fn seed_bucket(pool: &PgPool, prefix: &str, kind: &str, count: i32, priority: i32) -> sqlx::Result<()> {
      sqlx::query(
        "WITH ws AS (
          SELECT $1 || '-' || $2 || CASE WHEN $3=1 THEN '' ELSE '-' || lpad(n::text,4,'0') END AS id
          FROM generate_series(1,$3) n
        ), ins_ws AS (
          INSERT INTO workspaces(id) SELECT id FROM ws
        ), indexes AS (
          INSERT INTO embedding_indexes(id,workspace_id,fingerprint,route_source,provider,model_id,
            endpoint_fingerprint,dimensions,contract_version,health_status)
          SELECT gen_random_uuid(),id,fingerprint,'managed','openai','text-embedding-3-small','ep',1024,1,'ready'
          FROM ws CROSS JOIN unnest(CASE WHEN $2='inactive' THEN ARRAY['active','old'] ELSE ARRAY['active'] END) \
         fingerprint
          RETURNING id,workspace_id,fingerprint
        ), state AS (
          INSERT INTO embedding_workspace_states(workspace_id,runtime_state,active_index_id)
          SELECT workspace_id,CASE WHEN $2='disabled' THEN 'disabled' ELSE 'active' END,id
          FROM indexes WHERE fingerprint='active'
        ), documents AS (
          SELECT * FROM (VALUES
            ('regular','doc-lo','pending',false), ('busy','doc-busy-running','running',false),
            ('busy','doc-busy-pending','pending',false), ('target','doc-deleted','pending',true),
            ('target','doc-ignored','pending',false), ('target','doc-retry-future','retry_wait',false),
            ('target','doc-claimable','pending',false)
          ) fixture(bucket,doc_id,status,deleted)
          WHERE bucket=CASE WHEN $2 IN ('busy','target') THEN $2 ELSE 'regular' END
        ), sources AS (
          INSERT INTO embedding_sources(id,workspace_id,source_kind,source_key,content_revision,descriptor_revision,
            recipe_revision,document_projection,deleted_at)
          SELECT gen_random_uuid(),ws.id,'document',doc_id,'1','1','1','{}',CASE WHEN deleted THEN now() END
          FROM ws CROSS JOIN documents
          RETURNING id,workspace_id,source_key
        ), ignored AS (
          INSERT INTO ai_workspace_ignored_docs(workspace_id,doc_id)
          SELECT workspace_id,source_key FROM sources WHERE source_key='doc-ignored'
        )
        INSERT INTO embedding_projections(source_id,index_id,status,priority,lease_owner,lease_until,next_attempt_at)
        SELECT sources.id,indexes.id,status,$4,
          CASE WHEN status='running' THEN 'other-worker' END,
          CASE WHEN status='running' THEN clock_timestamp()+interval '5 minutes' END,
          CASE WHEN status='retry_wait' THEN clock_timestamp()+interval '1 hour' END
        FROM sources JOIN indexes USING(workspace_id) JOIN documents ON documents.doc_id=sources.source_key
        WHERE fingerprint=CASE WHEN $2='inactive' THEN 'old' ELSE 'active' END",
      )
      .bind(prefix)
      .bind(kind)
      .bind(count)
      .bind(priority)
      .execute(pool)
      .await?;
      Ok(())
    }

    for (kind, count, priority) in [
      ("lo", 2050, 0),
      ("disabled", 1, 2000),
      ("inactive", 1, 1800),
      ("busy", 1, 1500),
      ("target", 1, 1000),
    ] {
      seed_bucket(&pool, &prefix, kind, count, priority).await.unwrap();
    }

    sqlx::query("ANALYZE embedding_indexes, embedding_workspace_states, embedding_sources, embedding_projections")
      .execute(&pool)
      .await
      .unwrap();

    let claimed = claim_projection(&pool, "scale-worker")
      .await
      .unwrap()
      .expect("high-priority claimable row must be claimed");
    assert_eq!(claimed.workspace_id, format!("{prefix}-target"));
    assert_eq!(claimed.source_key, "doc-claimable");

    // Next claim must skip ws_target (now busy) and claim one of the priority-0
    // workspaces.
    let next = claim_projection(&pool, "scale-worker")
      .await
      .unwrap()
      .expect("next claim must fall through to low-priority bucket");
    assert!(next.workspace_id.starts_with(&format!("{prefix}-lo-")));

    let pattern = format!("{prefix}-%");
    for (table, key) in [
      ("ai_workspace_ignored_docs", "workspace_id"),
      ("embedding_sources", "workspace_id"),
      ("embedding_workspace_states", "workspace_id"),
      ("embedding_indexes", "workspace_id"),
      ("workspaces", "id"),
    ] {
      sqlx::query(&format!("DELETE FROM {table} WHERE {key} LIKE $1"))
        .bind(&pattern)
        .execute(&pool)
        .await
        .unwrap();
    }
  }
}

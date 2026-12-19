use chrono::Utc;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{
  ChunkLocator, EmbeddingFailure, EmbeddingGcResult, EmbeddingQueueCounts, FailureClass, IndexProbeClaim,
  MaterializedChunk, ProjectionClaim, RuntimeError, RuntimeResult, validate_vectors,
};

pub(super) async fn queue_counts(pool: &PgPool) -> RuntimeResult<EmbeddingQueueCounts> {
  sqlx::query_as(
    r#"SELECT
      count(*) FILTER (
        WHERE projection.status='pending' AND source.deleted_at IS NULL AND NOT (
          source.source_kind='document' AND EXISTS(
            SELECT 1 FROM ai_workspace_ignored_docs ignored
            WHERE ignored.workspace_id=source.workspace_id AND ignored.doc_id=source.source_key
          )))::bigint AS pending,
      count(*) FILTER (WHERE projection.status='running')::bigint AS running,
      count(*) FILTER (
        WHERE projection.status='retry_wait' AND source.deleted_at IS NULL AND NOT (
          source.source_kind='document' AND EXISTS(
            SELECT 1 FROM ai_workspace_ignored_docs ignored
            WHERE ignored.workspace_id=source.workspace_id AND ignored.doc_id=source.source_key
          )))::bigint AS retry_wait,
      count(*) FILTER (WHERE projection.status='ready' AND source.deleted_at IS NULL)::bigint AS ready,
      count(*) FILTER (WHERE projection.status='failed' AND source.deleted_at IS NULL)::bigint AS failed,
      count(*) FILTER (WHERE projection.status='running' AND projection.lease_until<=clock_timestamp())::bigint AS expired_leases,
      coalesce(extract(epoch FROM clock_timestamp()-min(projection.updated_at) FILTER(
        WHERE projection.status IN('pending','retry_wait','running') AND source.deleted_at IS NULL AND NOT (
          source.source_kind='document' AND EXISTS(
            SELECT 1 FROM ai_workspace_ignored_docs ignored
            WHERE ignored.workspace_id=source.workspace_id AND ignored.doc_id=source.source_key
          )))),0)::bigint AS oldest_pending_seconds,
      (SELECT count(*)::bigint FROM embedding_chunks chunk
        JOIN embedding_workspace_states state ON state.workspace_id=chunk.workspace_id
          AND state.active_index_id=chunk.index_id AND state.runtime_state='active'
        JOIN embedding_projections projection ON projection.source_id=chunk.source_id
          AND projection.index_id=chunk.index_id
          AND projection.active_generation_token=chunk.generation_token) AS active_vector_rows,
      (SELECT count(*)::bigint FROM embedding_chunks chunk
        LEFT JOIN embedding_workspace_states state ON state.workspace_id=chunk.workspace_id
          AND state.active_index_id=chunk.index_id AND state.runtime_state='active'
        WHERE state.workspace_id IS NULL) AS inactive_vector_rows,
      pg_total_relation_size('embedding_chunks_hnsw')::bigint AS index_bytes,
      (SELECT count(*)::bigint FROM embedding_indexes WHERE health_status='retry_wait') AS retrying_indexes,
      (SELECT coalesce(max(extract(epoch FROM next_probe_at-clock_timestamp())),0)::bigint
        FROM embedding_indexes WHERE health_status='retry_wait') AS max_index_retry_seconds
    FROM embedding_projections projection
    JOIN embedding_sources source ON source.id=projection.source_id"#,
  )
  .fetch_one(pool)
  .await
  .map_err(|error| RuntimeError::database("load embedding queue counts failed", error))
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

pub(super) async fn complete_index_probe(pool: &PgPool, claim: &IndexProbeClaim) -> RuntimeResult<()> {
  sqlx::query(
    "UPDATE embedding_indexes SET \
     health_status='ready',failure_count=0,next_probe_at=NULL,probe_lease_owner=NULL,probe_lease_until=NULL,\
     last_error_code=NULL,updated_at=now() WHERE id=$1 AND probe_lease_owner=$2",
  )
  .bind(claim.id)
  .bind(&claim.probe_lease_owner)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("complete embedding index probe failed", error))?;
  Ok(())
}

pub(super) async fn fail_index_probe(pool: &PgPool, claim: &IndexProbeClaim, code: &str) -> RuntimeResult<()> {
  sqlx::query(
    r#"UPDATE embedding_indexes SET health_status='retry_wait',failure_count=failure_count+1,
    next_probe_at=clock_timestamp()+least(interval '6 hours',interval '5 seconds'*
      power(2,least(failure_count,12))*(0.8+(abs(hashtext(id::text))%41)/100.0)),
    probe_lease_owner=NULL,probe_lease_until=NULL,last_error_code=$3,updated_at=now()
    WHERE id=$1 AND probe_lease_owner=$2"#,
  )
  .bind(claim.id)
  .bind(&claim.probe_lease_owner)
  .bind(code)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("fail embedding index probe failed", error))?;
  Ok(())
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
  for chunk in chunks {
    insert_chunk(&mut transaction, token, claim, chunk).await?;
  }
  let state =
    sqlx::query("SELECT active_index_id,index_epoch FROM embedding_workspace_states WHERE workspace_id=$1 FOR UPDATE")
      .bind(&claim.workspace_id)
      .fetch_one(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("lock embedding workspace commit fence failed", error))?;
  let source = sqlx::query(
    "SELECT content_revision,descriptor_revision,recipe_revision,deleted_at FROM embedding_sources WHERE id=$1 FOR \
     UPDATE",
  )
  .bind(claim.source_id)
  .fetch_one(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("lock embedding source commit fence failed", error))?;
  let projection = sqlx::query(
    "SELECT lease_token,lease_until FROM embedding_projections WHERE source_id=$1 AND index_id=$2 FOR UPDATE",
  )
  .bind(claim.source_id)
  .bind(claim.index_id)
  .fetch_one(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("lock embedding projection commit fence failed", error))?;
  let state_matches = state.try_get::<Option<Uuid>, _>("active_index_id").ok().flatten() == Some(claim.index_id)
    && state.try_get::<i64, _>("index_epoch").ok() == Some(claim.index_epoch);
  let source_matches = source.try_get::<String, _>("content_revision").ok().as_deref()
    == Some(claim.content_revision.as_str())
    && source.try_get::<String, _>("descriptor_revision").ok().as_deref() == Some(claim.descriptor_revision.as_str())
    && source.try_get::<String, _>("recipe_revision").ok().as_deref() == Some(claim.recipe_revision.as_str())
    && source
      .try_get::<Option<chrono::DateTime<Utc>>, _>("deleted_at")
      .ok()
      .flatten()
      .is_none();
  let lease_matches = projection.try_get::<i64, _>("lease_token").ok() == Some(claim.lease_token)
    && projection
      .try_get::<Option<chrono::DateTime<Utc>>, _>("lease_until")
      .ok()
      .flatten()
      .is_some_and(|until| until > Utc::now());
  if !state_matches || !source_matches || !lease_matches {
    return Err(RuntimeError::invalid_state("stale_embedding_commit"));
  }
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
  Ok(token.to_string())
}

async fn insert_chunk(
  transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  token: Uuid,
  claim: &ProjectionClaim,
  chunk: &MaterializedChunk,
) -> RuntimeResult<()> {
  let vector = vector_literal(&chunk.embedding);
  let (doc_id, artifact_id, unit_id, visibility, block_id, element_id, frame_id) = match &chunk.locator {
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
  sqlx::query(
    r#"INSERT INTO embedding_chunks(
      generation_token,workspace_id,index_id,source_id,chunk_index,content,embedding,
      source_kind,doc_id,artifact_id,unit_id,visibility,block_id,element_id,frame_id
    ) VALUES($1,$2,$3,$4,$5,$6,$7::vector,$8,$9,$10,$11,$12,$13,$14,$15)"#,
  )
  .bind(token)
  .bind(&claim.workspace_id)
  .bind(claim.index_id)
  .bind(claim.source_id)
  .bind(chunk.index)
  .bind(&chunk.content)
  .bind(vector)
  .bind(&claim.source_kind)
  .bind(doc_id)
  .bind(artifact_id)
  .bind(unit_id)
  .bind(visibility)
  .bind(block_id)
  .bind(element_id)
  .bind(frame_id)
  .execute(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("insert embedding chunk failed", error))?;
  Ok(())
}

pub(super) async fn fail_projection(
  pool: &PgPool,
  claim: &ProjectionClaim,
  failure: EmbeddingFailure,
) -> RuntimeResult<()> {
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
          power(2,least(failure_count,12))),last_error_code=$2,updated_at=now() WHERE id=$1"#,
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

pub(super) async fn gc(pool: &PgPool) -> RuntimeResult<EmbeddingGcResult> {
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin embedding gc failed", error))?;
  sqlx::query("SET LOCAL statement_timeout = '5s'")
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("set embedding gc timeout failed", error))?;
  let chunks = sqlx::query(
    r#"DELETE FROM embedding_chunks
    WHERE ctid IN (
      SELECT chunk.ctid
      FROM embedding_chunks chunk
      WHERE chunk.created_at<clock_timestamp()-interval '1 hour'
        AND NOT EXISTS(SELECT 1 FROM embedding_projections projection
          WHERE projection.source_id=chunk.source_id AND projection.index_id=chunk.index_id
            AND projection.active_generation_token=chunk.generation_token)
      LIMIT 5000
    )"#,
  )
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("delete inactive embedding chunks failed", error))?
  .rows_affected();
  let indexes = sqlx::query(
    r#"DELETE FROM embedding_indexes
    WHERE id IN (
      SELECT index_fact.id
      FROM embedding_indexes index_fact
      WHERE index_fact.inactive_at<clock_timestamp()-interval '7 days'
        AND NOT EXISTS(SELECT 1 FROM embedding_workspace_states state WHERE state.active_index_id=index_fact.id)
      LIMIT 10
    )"#,
  )
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("delete inactive embedding indexes failed", error))?
  .rows_affected();
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding gc failed", error))?;
  Ok(EmbeddingGcResult { indexes, chunks })
}

fn locator_matches_claim(locator: &ChunkLocator, claim: &ProjectionClaim) -> bool {
  matches!(
    (claim.source_kind.as_str(), locator),
    ("document", ChunkLocator::Document { .. }) | ("artifact", ChunkLocator::Artifact { .. })
  )
}

fn vector_literal(vector: &[f32]) -> String {
  format!(
    "[{}]",
    vector.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
  )
}

#[cfg(test)]
mod tests {
  use super::{super::claim_projection, *};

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
    let result = gc(&pool).await.unwrap();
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

    // Bulk-insert 2,050 low-priority workspaces/indexes so PG planner sees
    // >=2000 buckets.
    sqlx::query(
      r#"WITH ws AS (
        SELECT $1 || '-lo-' || lpad(g::text, 4, '0') AS workspace_id, g
        FROM generate_series(1, 2050) g
      ),
      ins_ws AS (
        INSERT INTO workspaces(id) SELECT workspace_id FROM ws
      ),
      ins_idx AS (
        INSERT INTO embedding_indexes(
          id,workspace_id,fingerprint,route_source,provider,model_id,endpoint_fingerprint,dimensions,contract_version,health_status
        )
        SELECT gen_random_uuid(),workspace_id,'fp','managed','openai','text-embedding-3-small','ep',1024,1,'ready'
        FROM ws
        RETURNING id, workspace_id
      ),
      ins_state AS (
        INSERT INTO embedding_workspace_states(workspace_id,runtime_state,active_index_id)
        SELECT workspace_id,'active',id FROM ins_idx
      ),
      ins_src AS (
        INSERT INTO embedding_sources(
          id,workspace_id,source_kind,source_key,content_revision,descriptor_revision,recipe_revision,document_projection
        )
        SELECT gen_random_uuid(),workspace_id,'document','doc-lo','1','1','1','{}'::jsonb FROM ins_idx
        RETURNING id, workspace_id
      )
      INSERT INTO embedding_projections(source_id,index_id,status,priority)
      SELECT s.id, i.id, 'pending', 0
      FROM ins_src s JOIN ins_idx i ON i.workspace_id = s.workspace_id"#,
    )
    .bind(&prefix)
    .execute(&pool)
    .await
    .unwrap();

    // Create high-priority ineligible head buckets: disabled, inactive index,
    // busy workspace.
    let ws_disabled = format!("{prefix}-hi-disabled");
    let ws_inactive = format!("{prefix}-hi-inactive");
    let ws_busy = format!("{prefix}-hi-busy");
    let ws_target = format!("{prefix}-hi-target");
    for ws in [&ws_disabled, &ws_inactive, &ws_busy, &ws_target] {
      sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
        .bind(ws)
        .execute(&pool)
        .await
        .unwrap();
    }

    // Disabled workspace at priority 2000.
    let disabled_idx: Uuid = sqlx::query_scalar(
      "INSERT INTO \
       embedding_indexes(id,workspace_id,fingerprint,route_source,provider,model_id,endpoint_fingerprint,dimensions,\
       contract_version,health_status) \
       VALUES(gen_random_uuid(),$1,'fp','managed','openai','text-embedding-3-small','ep',1024,1,'ready') RETURNING id",
    )
    .bind(&ws_disabled)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO embedding_workspace_states(workspace_id,runtime_state,active_index_id) VALUES($1,'disabled',$2)",
    )
    .bind(&ws_disabled)
    .bind(disabled_idx)
    .execute(&pool)
    .await
    .unwrap();
    let disabled_src: Uuid = sqlx::query_scalar(
      "INSERT INTO \
       embedding_sources(id,workspace_id,source_kind,source_key,content_revision,descriptor_revision,recipe_revision,\
       document_projection) VALUES(gen_random_uuid(),$1,'document','doc-disabled','1','1','1','{}'::jsonb) RETURNING \
       id",
    )
    .bind(&ws_disabled)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO embedding_projections(source_id,index_id,status,priority) VALUES($1,$2,'pending',2000)")
      .bind(disabled_src)
      .bind(disabled_idx)
      .execute(&pool)
      .await
      .unwrap();

    // Non-active index at priority 1800.
    let inactive_idx: Uuid = sqlx::query_scalar(
      "INSERT INTO \
       embedding_indexes(id,workspace_id,fingerprint,route_source,provider,model_id,endpoint_fingerprint,dimensions,\
       contract_version,health_status) \
       VALUES(gen_random_uuid(),$1,'fp-old','managed','openai','text-embedding-3-small','ep',1024,1,'ready') \
       RETURNING id",
    )
    .bind(&ws_inactive)
    .fetch_one(&pool)
    .await
    .unwrap();
    let active_other_idx: Uuid = sqlx::query_scalar(
      "INSERT INTO \
       embedding_indexes(id,workspace_id,fingerprint,route_source,provider,model_id,endpoint_fingerprint,dimensions,\
       contract_version,health_status) \
       VALUES(gen_random_uuid(),$1,'fp-new','managed','openai','text-embedding-3-small','ep',1024,1,'ready') \
       RETURNING id",
    )
    .bind(&ws_inactive)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO embedding_workspace_states(workspace_id,runtime_state,active_index_id) VALUES($1,'active',$2)",
    )
    .bind(&ws_inactive)
    .bind(active_other_idx)
    .execute(&pool)
    .await
    .unwrap();
    let inactive_src: Uuid = sqlx::query_scalar(
      "INSERT INTO \
       embedding_sources(id,workspace_id,source_kind,source_key,content_revision,descriptor_revision,recipe_revision,\
       document_projection) VALUES(gen_random_uuid(),$1,'document','doc-inactive','1','1','1','{}'::jsonb) RETURNING \
       id",
    )
    .bind(&ws_inactive)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO embedding_projections(source_id,index_id,status,priority) VALUES($1,$2,'pending',1800)")
      .bind(inactive_src)
      .bind(inactive_idx)
      .execute(&pool)
      .await
      .unwrap();

    // Busy workspace (active running lease) at priority 1500.
    let busy_idx: Uuid = sqlx::query_scalar(
      "INSERT INTO \
       embedding_indexes(id,workspace_id,fingerprint,route_source,provider,model_id,endpoint_fingerprint,dimensions,\
       contract_version,health_status) \
       VALUES(gen_random_uuid(),$1,'fp','managed','openai','text-embedding-3-small','ep',1024,1,'ready') RETURNING id",
    )
    .bind(&ws_busy)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO embedding_workspace_states(workspace_id,runtime_state,active_index_id) VALUES($1,'active',$2)",
    )
    .bind(&ws_busy)
    .bind(busy_idx)
    .execute(&pool)
    .await
    .unwrap();
    for (doc_key, status, lease_live) in [
      ("doc-busy-running", "running", true),
      ("doc-busy-pending", "pending", false),
    ] {
      let src_id: Uuid = sqlx::query_scalar(
        "INSERT INTO \
         embedding_sources(id,workspace_id,source_kind,source_key,content_revision,descriptor_revision,\
         recipe_revision,document_projection) VALUES(gen_random_uuid(),$1,'document',$2,'1','1','1','{}'::jsonb) \
         RETURNING id",
      )
      .bind(&ws_busy)
      .bind(doc_key)
      .fetch_one(&pool)
      .await
      .unwrap();
      sqlx::query(
        "INSERT INTO embedding_projections(source_id,index_id,status,priority,lease_owner,lease_until) \
         VALUES($1,$2,$3,1500,CASE WHEN $4 THEN 'other-worker' ELSE NULL END,CASE WHEN $4 THEN \
         clock_timestamp()+interval '5 minutes' ELSE NULL END)",
      )
      .bind(src_id)
      .bind(busy_idx)
      .bind(status)
      .bind(lease_live)
      .execute(&pool)
      .await
      .unwrap();
    }

    // Target high-priority bucket (priority 1000) containing 3 blocked rows + 1
    // claimable row.
    let target_idx: Uuid = sqlx::query_scalar(
      "INSERT INTO \
       embedding_indexes(id,workspace_id,fingerprint,route_source,provider,model_id,endpoint_fingerprint,dimensions,\
       contract_version,health_status) \
       VALUES(gen_random_uuid(),$1,'fp','managed','openai','text-embedding-3-small','ep',1024,1,'ready') RETURNING id",
    )
    .bind(&ws_target)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO embedding_workspace_states(workspace_id,runtime_state,active_index_id) VALUES($1,'active',$2)",
    )
    .bind(&ws_target)
    .bind(target_idx)
    .execute(&pool)
    .await
    .unwrap();

    for (doc_key, deleted, ignored, retry_future) in [
      ("doc-deleted", true, false, false),
      ("doc-ignored", false, true, false),
      ("doc-retry-future", false, false, true),
      ("doc-claimable", false, false, false),
    ] {
      let src_id: Uuid = sqlx::query_scalar(
        "INSERT INTO \
         embedding_sources(id,workspace_id,source_kind,source_key,content_revision,descriptor_revision,\
         recipe_revision,document_projection,deleted_at) \
         VALUES(gen_random_uuid(),$1,'document',$2,'1','1','1','{}'::jsonb,CASE WHEN $3 THEN now() ELSE NULL END) \
         RETURNING id",
      )
      .bind(&ws_target)
      .bind(doc_key)
      .bind(deleted)
      .fetch_one(&pool)
      .await
      .unwrap();
      if ignored {
        sqlx::query("INSERT INTO ai_workspace_ignored_docs(workspace_id,doc_id) VALUES($1,$2)")
          .bind(&ws_target)
          .bind(doc_key)
          .execute(&pool)
          .await
          .unwrap();
      }
      sqlx::query(
        "INSERT INTO embedding_projections(source_id,index_id,status,priority,next_attempt_at) VALUES($1,$2,CASE WHEN \
         $3 THEN 'retry_wait' ELSE 'pending' END,1000,CASE WHEN $3 THEN clock_timestamp()+interval '1 hour' ELSE NULL \
         END)",
      )
      .bind(src_id)
      .bind(target_idx)
      .bind(retry_future)
      .execute(&pool)
      .await
      .unwrap();
    }

    sqlx::query("ANALYZE embedding_indexes, embedding_workspace_states, embedding_sources, embedding_projections")
      .execute(&pool)
      .await
      .unwrap();

    let claimed = claim_projection(&pool, "scale-worker")
      .await
      .unwrap()
      .expect("high-priority claimable row must be claimed");
    assert_eq!(claimed.workspace_id, ws_target);
    assert_eq!(claimed.source_key, "doc-claimable");

    // Next claim must skip ws_target (now busy) and claim one of the priority-0
    // workspaces.
    let next = claim_projection(&pool, "scale-worker")
      .await
      .unwrap()
      .expect("next claim must fall through to low-priority bucket");
    assert!(next.workspace_id.starts_with(&format!("{prefix}-lo-")));

    // Clean up all test rows.
    let pattern = format!("{prefix}-%");
    sqlx::query("DELETE FROM ai_workspace_ignored_docs WHERE workspace_id LIKE $1")
      .bind(&pattern)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM embedding_sources WHERE workspace_id LIKE $1")
      .bind(&pattern)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM embedding_workspace_states WHERE workspace_id LIKE $1")
      .bind(&pattern)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM embedding_indexes WHERE workspace_id LIKE $1")
      .bind(&pattern)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id LIKE $1")
      .bind(&pattern)
      .execute(&pool)
      .await
      .unwrap();
  }
}

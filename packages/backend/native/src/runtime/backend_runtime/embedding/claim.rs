use sqlx::{PgPool, Postgres, Transaction};

use super::{IndexProbeClaim, ProjectionClaim, RuntimeError, RuntimeResult};

macro_rules! with_pause_gate {
  ($before:literal, $after:literal $(,)?) => {
    concat!(
      $before,
      "NOT EXISTS (SELECT 1 FROM runtime_states WHERE purpose='embedding:control' AND token_hash='pause'        AND \
       consumed_at IS NULL AND expires_at>statement_timestamp())",
      $after,
    )
  };
}
pub(super) use with_pause_gate;
pub(super) const SQL_NOT_PAUSED: &str = with_pause_gate!("SELECT ", "");

async fn begin_claim(pool: &PgPool) -> RuntimeResult<Transaction<'_, Postgres>> {
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin embedding claim failed", error))?;
  sqlx::query("SET LOCAL statement_timeout = '5s'")
    .execute(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("set embedding claim timeout failed", error))?;
  Ok(transaction)
}

pub(super) async fn claim_projection(pool: &PgPool, owner: &str) -> RuntimeResult<Option<ProjectionClaim>> {
  let mut transaction = begin_claim(pool).await?;
  let claim = sqlx::query_as(with_pause_gate!(
    r#"WITH RECURSIVE busy_workspaces AS MATERIALIZED (
      SELECT DISTINCT idx.workspace_id
      FROM embedding_projections r
      JOIN embedding_indexes idx ON idx.id=r.index_id
      WHERE r.status='running' AND r.lease_until>statement_timestamp()
    ),
    buckets(priority,index_id) AS (
      (
        SELECT p.priority,p.index_id
        FROM embedding_projections p
        WHERE p.status IN ('pending','retry_wait','running')
          AND "#,
    r#"
        ORDER BY p.priority DESC,p.index_id ASC
        LIMIT 1
      )
      UNION ALL
      SELECT next_bucket.priority,next_bucket.index_id
      FROM buckets prev
      CROSS JOIN LATERAL (
        SELECT candidate_bucket.priority,candidate_bucket.index_id
        FROM (
          (
            SELECT p.priority,p.index_id
            FROM embedding_projections p
            WHERE p.status IN ('pending','retry_wait','running')
              AND p.priority=prev.priority
              AND p.index_id>prev.index_id
            ORDER BY p.priority DESC,p.index_id ASC
            LIMIT 1
          )
          UNION ALL
          (
            SELECT p.priority,p.index_id
            FROM embedding_projections p
            WHERE p.status IN ('pending','retry_wait','running')
              AND p.priority<prev.priority
            ORDER BY p.priority DESC,p.index_id ASC
            LIMIT 1
          )
        ) candidate_bucket
        ORDER BY candidate_bucket.priority DESC,candidate_bucket.index_id ASC
        LIMIT 1
      ) next_bucket
    ),
    candidate AS (
      SELECT picked.source_id,picked.index_id
      FROM buckets bucket
      CROSS JOIN LATERAL (
        SELECT index_fact.workspace_id
        FROM embedding_indexes index_fact
        JOIN embedding_workspace_states state
          ON state.workspace_id=index_fact.workspace_id
          AND state.active_index_id=index_fact.id
          AND state.runtime_state='active'
        WHERE index_fact.id=bucket.index_id
          AND (index_fact.health_status='ready'
            OR (index_fact.route_source='managed' AND index_fact.health_status='pending'))
          AND NOT EXISTS (
            SELECT 1 FROM busy_workspaces busy
            WHERE busy.workspace_id=index_fact.workspace_id
          )
        LIMIT 1
      ) eligible
      CROSS JOIN LATERAL (
        SELECT projection.source_id,projection.index_id
        FROM embedding_projections projection
        JOIN embedding_sources source ON source.id=projection.source_id
        WHERE projection.priority=bucket.priority
          AND projection.index_id=bucket.index_id
          AND projection.status IN ('pending','retry_wait','running')
          AND source.deleted_at IS NULL
          AND NOT (
            source.source_kind='document' AND EXISTS (
              SELECT 1 FROM ai_workspace_ignored_docs ignored
              WHERE ignored.workspace_id=source.workspace_id AND ignored.doc_id=source.source_key
            )
          )
          AND (
            projection.status='pending'
            OR (projection.status='retry_wait' AND projection.next_attempt_at<=statement_timestamp())
            OR (projection.status='running' AND projection.lease_until<=statement_timestamp())
          )
        ORDER BY projection.priority DESC,projection.index_id ASC,
          projection.next_attempt_at NULLS FIRST,projection.updated_at
        FOR UPDATE OF projection SKIP LOCKED LIMIT 1
      ) picked
      LIMIT 1
    ),
    claimed AS (
      UPDATE embedding_projections projection SET
        status='running',lease_owner=$1,lease_token=projection.lease_token+1,
        lease_until=clock_timestamp()+interval '5 minutes',updated_at=now()
      FROM candidate WHERE projection.source_id=candidate.source_id AND projection.index_id=candidate.index_id
      RETURNING projection.*
    ) SELECT claimed.source_id,claimed.index_id,source.workspace_id,state.index_epoch,
      source.source_kind,source.source_key,source.content_revision,source.descriptor_revision,source.recipe_revision,
      source.storage_scope,source.storage_key,source.file_name,source.mime_type,
      source.document_projection::text AS document_projection,
      claimed.lease_token,claimed.lease_until,index_fact.fingerprint AS index_fingerprint,
      index_fact.route_source AS index_route_source,
      index_fact.provider AS index_provider,index_fact.model_id AS index_model_id
    FROM claimed JOIN embedding_sources source ON source.id=claimed.source_id
    JOIN embedding_workspace_states state ON state.workspace_id=source.workspace_id
    JOIN embedding_indexes index_fact ON index_fact.id=claimed.index_id"#,
  ))
  .bind(owner)
  .fetch_optional(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("claim embedding projection failed", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding claim failed", error))?;
  Ok(claim)
}

pub(super) const CLAIM_INDEX_PROBE_SQL: &str = with_pause_gate!(
  r#"WITH candidate AS (
      SELECT index_fact.id FROM embedding_indexes index_fact
      JOIN (
        WITH ranked AS MATERIALIZED (
          SELECT index_fact.id,index_fact.route_source,index_fact.health_status,index_fact.next_probe_at,
            bool_or(coalesce(index_fact.probe_lease_until>statement_timestamp(),false)) OVER managed_route AS leased,
            row_number() OVER (
              managed_route ORDER BY index_fact.next_probe_at NULLS FIRST,index_fact.failure_count,
                index_fact.updated_at,index_fact.id
            ) AS position
          FROM embedding_indexes index_fact
          LEFT JOIN embedding_workspace_states state ON state.workspace_id=index_fact.workspace_id
            AND state.active_index_id=index_fact.id
          WHERE ((index_fact.route_source='byok' AND index_fact.health_status='pending')
              OR index_fact.health_status='retry_wait')
            AND (
              (index_fact.route_source='managed' AND index_fact.probe_lease_until>statement_timestamp())
              OR (state.runtime_state='active'
                AND (index_fact.probe_lease_until IS NULL OR index_fact.probe_lease_until<=statement_timestamp())
                AND ((index_fact.route_source='byok' AND index_fact.health_status='pending')
                  OR (index_fact.health_status='retry_wait'
                    AND (index_fact.next_probe_at IS NULL OR index_fact.next_probe_at<=statement_timestamp()))))
            )
          WINDOW managed_route AS (PARTITION BY index_fact.route_source,index_fact.fingerprint)
        )
        SELECT id,health_status,next_probe_at FROM ranked
        WHERE route_source='byok' OR (position=1 AND NOT leased)
      ) ranked ON ranked.id=index_fact.id
      WHERE index_fact.inactive_at IS NULL
        AND "#,
  r#"
        AND index_fact.health_status=ranked.health_status
        AND index_fact.next_probe_at IS NOT DISTINCT FROM ranked.next_probe_at
        AND (index_fact.probe_lease_until IS NULL OR index_fact.probe_lease_until<=statement_timestamp())
      ORDER BY index_fact.next_probe_at NULLS FIRST,index_fact.updated_at,index_fact.id
      FOR UPDATE OF index_fact SKIP LOCKED LIMIT 1
    ) UPDATE embedding_indexes index_fact SET probe_lease_owner=$1,
      probe_lease_until=clock_timestamp()+interval '2 minutes',updated_at=now()
    FROM candidate WHERE index_fact.id=candidate.id
    RETURNING index_fact.id,index_fact.workspace_id,index_fact.fingerprint,index_fact.route_source,
      index_fact.probe_lease_owner"#
);

pub(super) async fn claim_index_probe(pool: &PgPool, owner: &str) -> RuntimeResult<Option<IndexProbeClaim>> {
  let mut transaction = begin_claim(pool).await?;
  // Workers must contend for the same due row when several workspaces share a
  // managed route.
  // Keep the locking SELECT near the start so it appears in pg_stat_activity.
  let claim = sqlx::query_as(CLAIM_INDEX_PROBE_SQL)
    .bind(owner)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("claim embedding index probe failed", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding claim failed", error))?;
  Ok(claim)
}

pub(super) async fn release_index_probe(pool: &PgPool, claim: &IndexProbeClaim) -> RuntimeResult<()> {
  let mut transaction = begin_claim(pool).await?;
  sqlx::query(
    "UPDATE embedding_indexes SET probe_lease_owner=NULL,probe_lease_until=NULL
     WHERE id=$1 AND probe_lease_owner=$2 AND probe_lease_until>statement_timestamp()",
  )
  .bind(claim.id)
  .bind(&claim.probe_lease_owner)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("release embedding probe failed", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding probe release failed", error))
}

pub(super) async fn release_projection(pool: &PgPool, claim: &ProjectionClaim) -> RuntimeResult<()> {
  let mut transaction = begin_claim(pool).await?;
  sqlx::query(
    "UPDATE embedding_projections SET status='pending',lease_owner=NULL,lease_until=NULL,next_attempt_at=NULL WHERE \
     source_id=$1 AND index_id=$2 AND lease_token=$3 AND status='running'",
  )
  .bind(claim.source_id)
  .bind(claim.index_id)
  .bind(claim.lease_token)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("release embedding projection failed", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit embedding projection release failed", error))
}

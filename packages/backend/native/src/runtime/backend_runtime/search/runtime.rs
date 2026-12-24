use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sqlx::{PgPool, Row};
use tokio::{
  sync::Mutex,
  time::{Duration, Instant},
};
use uuid::Uuid;

use super::{
  ActiveGeneration, DOCUMENT_PROJECTION_FAILED, PermissionAuthorizer, PermissionTelemetry, SearchProvider,
  WORKSPACE_RECONCILE_FAILED, activate,
  backoff::{
    Attempt, FailedOp, ProbeOwnerGuard, ReconcileFailure, ReconcileOutcome, SearchBackoff, refresh_candidate_heartbeat,
  },
  cleanup_retired_generation, config_hash, ensure, fail,
  generation::{RECOVERABLE_FAILURES, latest_permanent_failure, load_provisioned},
  load_active, reconcile_workspace, sweep_generation_orphans,
  worker::WorkspaceReconcileOutcome,
};
use crate::{
  runtime::{Deployment, RuntimeError, RuntimeResult, SearchRuntimeConfig},
  search_index::EmbeddedSearchIndex,
};

#[derive(Default)]
pub(super) struct SearchObservability {
  pub(super) provider_requests: AtomicU64,
  pub(super) provider_latency_micros: AtomicU64,
  pub(super) missing_published: AtomicU64,
  pub(super) projection_mismatch: AtomicU64,
  pub(super) canonical_permission: AtomicU64,
  pub(super) generation_gc_failures: AtomicU64,
}

#[derive(Default)]
struct RetiredGc {
  retry_at_ms: i64,
  failures: u32,
}

pub(in crate::runtime::backend_runtime) struct SearchRuntime {
  pub(super) pool: PgPool,
  pub(super) authorizer: PermissionAuthorizer,
  pub(super) embedded: EmbeddedSearchIndex,
  pub(super) remote: Option<SearchProvider>,
  pub(super) config: SearchRuntimeConfig,
  lifecycle: Mutex<Option<ActiveGeneration>>,
  retired_gc: Mutex<RetiredGc>,
  pub(super) backoff: Option<SearchBackoff>,
  pub(super) provider_needs_recheck: AtomicBool,
  pub(super) observability: SearchObservability,
}

const RECONCILE_PENDING_SQL: &str = r#"WITH scheduled AS NOT MATERIALIZED (
  SELECT state.workspace_id,state.available_at,state.pending_scope,state.progress
  FROM search_projection.workspace_states state
  WHERE state.generation_id=$1
    AND state.last_error IS DISTINCT FROM 'search_workspace_reconcile_failed'
    AND (state.lease_expires_at IS NULL OR state.lease_expires_at<=now())
    AND (NOT EXISTS(
        SELECT 1 FROM storage_reconciliation_checkpoints activation
        WHERE activation.kind='workspace_doc_lifecycle_activation' AND activation.scope='global'
          AND activation.status='active')
      OR NOT EXISTS(SELECT 1 FROM workspaces workspace WHERE workspace.id=state.workspace_id)
      OR EXISTS(
        SELECT 1 FROM storage_reconciliation_checkpoints checkpoint
        WHERE checkpoint.kind='workspace_doc_lifecycle' AND checkpoint.scope=state.workspace_id
          AND checkpoint.status='completed'))
), due_documents AS MATERIALIZED (
  SELECT DISTINCT due.workspace_id FROM (
    SELECT document.workspace_id FROM search_projection.document_states document
    WHERE document.generation_id=$1 AND document.available_at<=now()
      AND document.last_error IS NULL
      AND document.last_error IS DISTINCT FROM 'search_document_projection_failed'
      AND (document.target_source_version<>document.published_source_version
        OR document.target_source_exists<>document.published_source_exists
        OR document.target_permission_version<>document.published_permission_version)
    ORDER BY document.available_at,document.workspace_id,document.doc_id
    LIMIT GREATEST($2 * 8,500)
  ) due
), candidates AS (
  (SELECT workspace_id,available_at,0 AS priority_rank FROM scheduled
    WHERE pending_scope<>'none' AND available_at<=now()
    ORDER BY available_at,workspace_id LIMIT $2)
  UNION ALL
  (SELECT state.workspace_id,state.available_at,0 AS priority_rank
    FROM due_documents due
    CROSS JOIN LATERAL (
      SELECT workspace_id,available_at FROM scheduled
      WHERE workspace_id=due.workspace_id
        AND (available_at<=now() OR COALESCE(progress->>'kind','')<>'deleted')
      LIMIT 1
    ) state
    ORDER BY state.available_at,state.workspace_id LIMIT $2)
  UNION ALL
  (SELECT workspace_id,available_at,1 AS priority_rank FROM scheduled
    WHERE available_at<=now() ORDER BY available_at,workspace_id LIMIT $2)
)
SELECT workspace_id FROM (
  SELECT DISTINCT ON (workspace_id) workspace_id,available_at,priority_rank
  FROM candidates ORDER BY workspace_id,priority_rank,available_at
) ordered ORDER BY priority_rank,available_at,workspace_id LIMIT $2"#;

impl SearchRuntime {
  #[cfg(test)]
  pub(in crate::runtime::backend_runtime) fn new(
    pool: PgPool,
    config: SearchRuntimeConfig,
    deployment: Deployment,
  ) -> RuntimeResult<Self> {
    Self::with_telemetry(pool, config, deployment, PermissionTelemetry::default())
  }

  pub(in crate::runtime::backend_runtime) fn with_telemetry(
    pool: PgPool,
    config: SearchRuntimeConfig,
    deployment: Deployment,
    telemetry: PermissionTelemetry,
  ) -> RuntimeResult<Self> {
    if !matches!(
      config.provider.as_str(),
      "embedded" | "elasticsearch" | "manticoresearch"
    ) {
      return Err(RuntimeError::config("unsupported search provider"));
    }
    let remote = (config.provider != "embedded")
      .then(|| SearchProvider::new(&config))
      .transpose()?;
    Ok(Self {
      authorizer: PermissionAuthorizer::with_telemetry(pool.clone(), deployment, telemetry),
      embedded: EmbeddedSearchIndex::new(),
      backoff: remote.as_ref().map(|_| SearchBackoff::new(&config)),
      remote,
      config,
      lifecycle: Mutex::new(None),
      retired_gc: Mutex::default(),
      provider_needs_recheck: AtomicBool::new(false),
      observability: SearchObservability::default(),
      pool,
    })
  }

  pub(in crate::runtime::backend_runtime) async fn initialize(&self) -> RuntimeResult<()> {
    if self.remote.is_some() {
      return Ok(());
    }
    let mut lifecycle = self.lifecycle.lock().await;
    let current = lifecycle.take();
    let schema_ready: bool = sqlx::query_scalar("SELECT to_regclass('search_projection.generations') IS NOT NULL")
      .fetch_one(&self.pool)
      .await
      .map_err(|error| RuntimeError::database("check search projection schema", error))?;
    if !schema_ready {
      return Ok(());
    }
    let rebuild_embedded = match current {
      Some(generation) => !self.embedded.has_generation(generation.id).await,
      None => true,
    };
    let generation = match ensure(&self.pool, &self.config, None, rebuild_embedded, None, None).await {
      Ok(generation) => generation,
      Err(
        RuntimeError::SearchIndexFailed(_)
        | RuntimeError::SearchIndexNotReady
        | RuntimeError::SearchGenerationInvalid(_),
      ) => return Ok(()),
      Err(error) => return Err(error),
    };
    self.embedded.prepare_generation(generation.id).await;
    *lifecycle = Some(generation);
    Ok(())
  }

  async fn candidate_or_active(&self, attempt: Option<&Attempt>) -> RuntimeResult<ActiveGeneration> {
    if matches!(attempt, Some(Attempt::Parallel)) {
      return load_provisioned(&self.pool, &self.config).await;
    }
    let guard = attempt.and_then(Attempt::guard);
    let now = self.backoff.as_ref().and_then(SearchBackoff::now_override_ms);
    let mut generation = ensure(&self.pool, &self.config, self.remote.as_ref(), false, guard, now).await?;
    if self.config.provider == "embedded" && !self.embedded.has_generation(generation.id).await {
      generation = ensure(&self.pool, &self.config, None, true, None, None).await?;
    }
    if self.config.provider == "embedded" {
      self.embedded.prepare_generation(generation.id).await;
    }
    Ok(generation)
  }

  pub(super) async fn active_generation(&self) -> RuntimeResult<ActiveGeneration> {
    let generation = load_active(&self.pool, &self.config).await?;
    let Some(generation) = generation else {
      let building: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
             SELECT 1 FROM search_projection.generations
             WHERE state='building' AND provider=$1 AND config_hash=$2 AND schema_version=$3
           )"#,
      )
      .bind(&self.config.provider)
      .bind(config_hash(&self.config))
      .bind(super::SCHEMA_FINGERPRINT)
      .fetch_one(&self.pool)
      .await
      .map_err(|error| RuntimeError::database("load building search generation", error))?;
      if building {
        return Err(RuntimeError::SearchIndexNotReady);
      }
      if let Some(error) =
        latest_permanent_failure(&self.pool, &self.config.provider, &config_hash(&self.config)).await?
      {
        return Err(RuntimeError::SearchIndexFailed(error));
      }
      return Err(RuntimeError::SearchIndexNotReady);
    };
    if self.config.provider == "embedded" && !self.embedded.has_generation(generation.id).await {
      return Err(RuntimeError::SearchIndexNotReady);
    }
    Ok(generation)
  }

  pub(in crate::runtime::backend_runtime) async fn reconcile_pending(&self, limit: i32) -> RuntimeResult<usize> {
    let mut lifecycle = self.lifecycle.lock().await;
    let Some(backoff) = &self.backoff else {
      return self
        .reconcile_generation(limit, &mut lifecycle, None)
        .await
        .map(|outcome| outcome.reconciled)
        .map_err(|failure| failure.error);
    };
    let Some(attempt) = backoff.enter(&self.pool, &self.config).await? else {
      return Ok(0);
    };
    let result = self.reconcile_generation(limit, &mut lifecycle, Some(&attempt)).await;
    let finished = backoff.finish(&self.pool, attempt, &result).await;
    let outcome = result.map_err(|failure| failure.error)?;
    finished?;
    Ok(outcome.reconciled)
  }

  async fn reconcile_generation(
    &self,
    limit: i32,
    lifecycle: &mut Option<ActiveGeneration>,
    attempt: Option<&Attempt>,
  ) -> Result<ReconcileOutcome, ReconcileFailure> {
    const TIME_BUDGET: Duration = Duration::from_secs(20);
    let guard = attempt.and_then(Attempt::guard);
    let cached = lifecycle.take();
    let started_at = Instant::now();
    let needs_recheck = self.provider_needs_recheck.swap(false, Ordering::Relaxed);
    let limit = i64::from(limit.clamp(1, 1000));
    let (generation, scan) = if let Some(cached) = cached
      && !needs_recheck
      && self.is_steady_generation(&cached).await?
    {
      (cached, None)
    } else {
      let generation = match self.candidate_or_active(attempt).await {
        Err(error @ RuntimeError::SearchIndexFailed(_)) => {
          self.cleanup_retired().await;
          return Err(error.into());
        }
        result => result?,
      };
      let scan = self.seed_generation(generation.id, limit, guard).await?;
      (generation, Some(scan))
    };

    let workspaces = sqlx::query(RECONCILE_PENDING_SQL)
      .bind(generation.id)
      .bind(limit)
      .fetch_all(&self.pool)
      .await
      .map_err(|error| RuntimeError::database("load pending search workspaces", error))?;
    let mut reconciled = 0;
    let mut processed = false;
    for row in workspaces {
      if processed && started_at.elapsed() >= TIME_BUDGET {
        break;
      }
      processed = true;
      let workspace_id: String = row
        .try_get("workspace_id")
        .map_err(|error| RuntimeError::database("decode pending search workspace", error))?;
      match reconcile_workspace(
        &self.pool,
        &self.embedded,
        self.remote.as_ref(),
        &generation,
        &workspace_id,
      )
      .await
      {
        Ok(WorkspaceReconcileOutcome::Progress) => {
          if reconciled == 0 && scan.is_some() {
            let mut conn = self
              .pool
              .acquire()
              .await
              .map_err(|error| RuntimeError::database("connect for search candidate heartbeat", error))?;
            refresh_candidate_heartbeat(
              &mut conn,
              generation.id,
              self.backoff.as_ref().and_then(SearchBackoff::now_override_ms),
            )
            .await?;
          }
          reconciled += 1;
        }
        Ok(WorkspaceReconcileOutcome::Unclaimed) => {}
        Ok(WorkspaceReconcileOutcome::DeferredDelete) => {
          self
            .observability
            .generation_gc_failures
            .fetch_add(1, Ordering::Relaxed);
        }
        Err(error) if error.is_permanent_search_generation() => {
          fail(&self.pool, &generation, &error.to_string(), guard).await?;
          return Err(ReconcileFailure::new(error, FailedOp::Write));
        }
        Err(error) => return Err(ReconcileFailure::new(error, FailedOp::Write)),
      }
    }

    if let Some((high_water, true)) = scan {
      self.promote_generation(&generation, high_water, guard).await?;
    }
    let has_pending_workspaces = if reconciled == 0 && attempt.is_some_and(Attempt::checks_pending_writes) {
      self.has_pending_workspaces(generation.id).await?
    } else {
      false
    };

    let sweep = sweep_generation_orphans(&self.pool, &self.embedded, self.remote.as_ref(), &generation).await;
    let sweep_error = match sweep {
      Ok(failures) => {
        self
          .observability
          .generation_gc_failures
          .fetch_add(failures, Ordering::Relaxed);
        None
      }
      Err(error) => {
        self
          .observability
          .generation_gc_failures
          .fetch_add(1, Ordering::Relaxed);
        Some(error)
      }
    };
    self.cleanup_retired().await;
    *lifecycle = Some(generation);
    if reconciled == 0
      && let Some(error @ RuntimeError::SearchProviderUnavailable) = sweep_error
    {
      return Err(ReconcileFailure::new(error, FailedOp::Sweep));
    }
    Ok(ReconcileOutcome {
      reconciled,
      has_pending_workspaces,
    })
  }

  async fn has_pending_workspaces(&self, generation_id: Uuid) -> RuntimeResult<bool> {
    sqlx::query_scalar(
      r#"SELECT EXISTS(SELECT 1 FROM search_projection.workspace_states
              WHERE generation_id=$1 AND last_error IS DISTINCT FROM $2
                AND (pending_scope<>'none' OR NOT covered OR progress IS NOT NULL))
         OR EXISTS(SELECT 1 FROM search_projection.document_states document WHERE generation_id=$1
              AND last_error IS NULL AND NOT EXISTS (
                SELECT 1 FROM search_projection.workspace_states workspace
                WHERE workspace.generation_id=document.generation_id AND workspace.workspace_id=document.workspace_id
                  AND workspace.last_error=$2)
              AND (target_source_version<>published_source_version
                OR target_source_exists<>published_source_exists
                OR target_permission_version<>published_permission_version))"#,
    )
    .bind(generation_id)
    .bind(WORKSPACE_RECONCILE_FAILED)
    .fetch_one(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("check pending writes after search probe", error))
  }

  async fn cleanup_retired(&self) {
    let now = match &self.backoff {
      Some(backoff) => match backoff.now_ms(&self.pool).await {
        Ok(now) => Some(now),
        Err(_) => {
          self
            .observability
            .generation_gc_failures
            .fetch_add(1, Ordering::Relaxed);
          return;
        }
      },
      None => None,
    };
    let mut gc = self.retired_gc.lock().await;
    if now.is_some_and(|now| now < gc.retry_at_ms) {
      return;
    }
    let result = cleanup_retired_generation(&self.pool, &self.embedded, self.remote.as_ref(), &self.config, now).await;
    if result.is_ok() {
      *gc = RetiredGc::default();
    } else {
      self
        .observability
        .generation_gc_failures
        .fetch_add(1, Ordering::Relaxed);
      if let Some(now) = now {
        gc.retry_at_ms = now + (60_000 << gc.failures.min(4)).min(900_000);
        gc.failures = gc.failures.saturating_add(1);
      }
    }
  }

  async fn is_steady_generation(&self, generation: &ActiveGeneration) -> RuntimeResult<bool> {
    if self.config.provider == "embedded" && !self.embedded.has_generation(generation.id).await {
      return Ok(false);
    }
    // Only compatible candidates can be reconciled by this runtime.
    sqlx::query_scalar(
      r#"SELECT EXISTS (
           SELECT 1 FROM search_projection.generations
           WHERE id=$1 AND state='active' AND provider=$2 AND config_hash=$3 AND schema_version=$4
             AND manifest=$5 AND scan_cursor_sid >= scan_high_water_sid
             AND NOT EXISTS (
               SELECT 1 FROM search_projection.generations
               WHERE state='building' AND provider=$2 AND config_hash=$3 AND schema_version=$4
             )
         )"#,
    )
    .bind(generation.id)
    .bind(&self.config.provider)
    .bind(config_hash(&self.config))
    .bind(super::SCHEMA_FINGERPRINT)
    .bind(&generation.manifest)
    .fetch_one(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("check cached search generation", error))
  }

  async fn promote_generation(
    &self,
    generation: &ActiveGeneration,
    high_water: i32,
    guard: Option<&ProbeOwnerGuard>,
  ) -> RuntimeResult<()> {
    let building: bool = sqlx::query_scalar(
      "SELECT EXISTS (SELECT 1 FROM search_projection.generations WHERE id=$1 AND state='building')",
    )
    .bind(generation.id)
    .fetch_one(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("load search generation state", error))?;
    if !building {
      return Ok(());
    }

    let seeded: i64 =
      sqlx::query_scalar("SELECT count(*) FROM search_projection.workspace_states WHERE generation_id=$1")
        .bind(generation.id)
        .fetch_one(&self.pool)
        .await
        .map_err(|error| RuntimeError::database("count seeded search workspaces", error))?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM workspaces WHERE sid <= $1")
      .bind(high_water)
      .fetch_one(&self.pool)
      .await
      .map_err(|error| RuntimeError::database("count search workspaces", error))?;
    let pending: bool = sqlx::query_scalar(
      "SELECT EXISTS (SELECT 1 FROM search_projection.workspace_states WHERE generation_id=$1 AND last_error IS \
       DISTINCT FROM $2 AND (NOT covered OR pending_scope <> 'none')) OR EXISTS (SELECT 1 FROM \
       search_projection.document_states document WHERE generation_id=$1 AND last_error IS DISTINCT FROM $3 AND NOT \
       EXISTS (SELECT 1 FROM search_projection.workspace_states workspace WHERE \
       workspace.generation_id=document.generation_id AND workspace.workspace_id=document.workspace_id AND \
       workspace.last_error=$2) AND (target_source_version <> published_source_version OR target_source_exists <> \
       published_source_exists OR target_permission_version <> published_permission_version))",
    )
    .bind(generation.id)
    .bind(WORKSPACE_RECONCILE_FAILED)
    .bind(DOCUMENT_PROJECTION_FAILED)
    .fetch_one(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("check pending search projection", error))?;
    if seeded >= total && !pending {
      activate(&self.pool, generation, &self.config, guard).await?;
      if self.config.provider == "embedded" {
        self.embedded.retain_generation(generation.id).await;
      }
    }
    Ok(())
  }

  async fn seed_generation(
    &self,
    generation_id: Uuid,
    limit: i64,
    guard: Option<&ProbeOwnerGuard>,
  ) -> RuntimeResult<(i32, bool)> {
    let mut transaction = self
      .pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("begin search generation scan", error))?;
    if let Some(guard) = guard
      && !guard.owns(&mut transaction).await?
    {
      return Err(RuntimeError::SearchIndexNotReady);
    }
    let row = sqlx::query(
      r#"SELECT COALESCE(scan_high_water_sid, (SELECT COALESCE(MAX(sid),0) FROM workspaces)) AS high_water,
                COALESCE(scan_cursor_sid,0) AS cursor,
                COALESCE(scan_cursor_sid >= scan_high_water_sid,false) AS scan_complete, state
         FROM search_projection.generations WHERE id=$1 AND state IN ('building','active') FOR NO KEY UPDATE"#,
    )
    .bind(generation_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| RuntimeError::database("load search generation scan", error))?;
    let Some(row) = row else {
      transaction
        .rollback()
        .await
        .map_err(|error| RuntimeError::database("release obsolete search generation scan", error))?;
      return Err(RuntimeError::SearchIndexNotReady);
    };
    let high_water: i32 = row
      .try_get("high_water")
      .map_err(|error| RuntimeError::database("decode search generation high water", error))?;
    let cursor: i32 = row
      .try_get("cursor")
      .map_err(|error| RuntimeError::database("decode search generation cursor", error))?;
    if row.get::<bool, _>("scan_complete") {
      transaction
        .commit()
        .await
        .map_err(|error| RuntimeError::database("commit completed search generation scan", error))?;
      return Ok((high_water, true));
    }
    let seeds = sqlx::query("SELECT id,sid FROM workspaces WHERE sid > $1 AND sid <= $2 ORDER BY sid LIMIT $3")
      .bind(cursor)
      .bind(high_water)
      .bind(limit)
      .fetch_all(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("load search workspace scan batch", error))?;
    let exhausted = seeds.len() < limit as usize;
    let mut next_cursor = cursor;
    for row in seeds {
      let workspace_id: String = row
        .try_get("id")
        .map_err(|error| RuntimeError::database("decode search workspace id", error))?;
      next_cursor = row
        .try_get("sid")
        .map_err(|error| RuntimeError::database("decode search workspace sid", error))?;
      sqlx::query(
        "INSERT INTO search_projection.workspace_states(generation_id,workspace_id,target_root_revision) VALUES \
         ($1,$2,nextval('search_projection.source_mutation_version')) ON CONFLICT DO NOTHING",
      )
      .bind(generation_id)
      .bind(workspace_id)
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("seed search workspace state", error))?;
    }
    if exhausted {
      next_cursor = high_water;
    }
    sqlx::query("UPDATE search_projection.generations SET scan_high_water_sid=$2, scan_cursor_sid=$3 WHERE id=$1")
      .bind(generation_id)
      .bind(high_water)
      .bind(next_cursor)
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("persist search generation scan progress", error))?;
    if row.get::<&str, _>("state") == "building" {
      refresh_candidate_heartbeat(
        &mut transaction,
        generation_id,
        self.backoff.as_ref().and_then(SearchBackoff::now_override_ms),
      )
      .await?;
    }
    transaction
      .commit()
      .await
      .map_err(|error| RuntimeError::database("commit search generation scan", error))?;
    Ok((high_water, next_cursor >= high_water))
  }

  pub(in crate::runtime::backend_runtime) async fn status(&self) -> RuntimeResult<serde_json::Value> {
    let schema_ready: bool = sqlx::query_scalar("SELECT to_regclass('search_projection.generations') IS NOT NULL")
      .fetch_one(&self.pool)
      .await
      .map_err(|error| RuntimeError::database("check search projection schema", error))?;
    if !schema_ready {
      return Ok(serde_json::json!({
        "ready": false,
        "provider": self.config.provider,
        "state": "missing"
      }));
    }
    let retrying = match &self.backoff {
      Some(backoff) => backoff.retrying(&self.pool).await?,
      None => false,
    };
    let row = sqlx::query(
      r#"SELECT id,provider,state,scan_cursor_sid,scan_high_water_sid,
                (SELECT count(*) FROM search_projection.document_states document
                 WHERE document.generation_id=generations.id
                   AND document.last_error IS DISTINCT FROM $5
                   AND NOT EXISTS (
                     SELECT 1 FROM search_projection.workspace_states workspace
                     WHERE workspace.generation_id=document.generation_id
                       AND workspace.workspace_id=document.workspace_id
                       AND (workspace.last_error=$4 OR workspace.progress->>'kind'='deleted')
                   )
                   AND (document.target_source_version <> document.published_source_version
                     OR document.target_source_exists <> document.published_source_exists
                     OR document.target_permission_version <> document.published_permission_version)) AS pending_publications,
                (SELECT count(*) FROM search_projection.workspace_states workspace
                 WHERE workspace.generation_id=generations.id
                   AND workspace.progress->>'kind' IN ('stale','deleted')) AS gc_backlog
         FROM search_projection.generations generations
         WHERE (state IN ('building','active') OR (state='failed' AND NOT COALESCE(last_error=ANY($6),false)))
           AND provider=$1 AND config_hash=$2 AND schema_version=$3
         ORDER BY (state='active') DESC, (state='building') DESC, created_at DESC,id DESC LIMIT 1"#,
    )
    .bind(&self.config.provider)
    .bind(config_hash(&self.config))
    .bind(super::SCHEMA_FINGERPRINT)
    .bind(WORKSPACE_RECONCILE_FAILED)
    .bind(DOCUMENT_PROJECTION_FAILED)
    .bind(RECOVERABLE_FAILURES)
    .fetch_optional(&self.pool)
    .await
    .map_err(|error| RuntimeError::database("load search projection status", error))?;
    let Some(row) = row else {
      return Ok(
        serde_json::json!({"ready":false,"provider":self.config.provider,"state":"missing","retrying":retrying}),
      );
    };
    let state: String = row
      .try_get("state")
      .map_err(|error| RuntimeError::database("decode search projection state", error))?;
    let provider: String = row
      .try_get("provider")
      .map_err(|error| RuntimeError::database("decode search provider", error))?;
    let memory_ready = provider != "embedded"
      || self
        .embedded
        .has_generation(
          row
            .try_get("id")
            .map_err(|error| RuntimeError::database("decode search generation id", error))?,
        )
        .await;
    let provider_requests = self.observability.provider_requests.load(Ordering::Relaxed);
    let provider_latency_micros = self.observability.provider_latency_micros.load(Ordering::Relaxed);
    Ok(serde_json::json!({
      "ready": state == "active" && memory_ready,
      "generationId": row.try_get::<Uuid,_>("id").map_err(|error| RuntimeError::database("decode search generation id", error))?.to_string(),
      "provider": provider,
      "state": state,
      "retrying": retrying,
      "metrics": {
        "scanCursor": row.try_get::<Option<i32>,_>("scan_cursor_sid").map_err(|error| RuntimeError::database("decode search scan cursor", error))?,
        "scanHighWater": row.try_get::<Option<i32>,_>("scan_high_water_sid").map_err(|error| RuntimeError::database("decode search scan high water", error))?,
        "pendingPublications": row.try_get::<i64,_>("pending_publications").map_err(|error| RuntimeError::database("decode pending search publications", error))?,
        "gcBacklog": row.try_get::<i64,_>("gc_backlog").map_err(|error| RuntimeError::database("decode search GC backlog", error))?,
        "providerRequests": provider_requests,
        "providerLatencyMicrosAvg": provider_latency_micros.checked_div(provider_requests).unwrap_or(0),
        "filterDrops": {
          "missingPublished": self.observability.missing_published.load(Ordering::Relaxed),
          "projectionMismatch": self.observability.projection_mismatch.load(Ordering::Relaxed),
          "canonicalPermission": self.observability.canonical_permission.load(Ordering::Relaxed),
        },
        "generationGcFailures": self.observability.generation_gc_failures.load(Ordering::Relaxed),
      }
    }))
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;
  use sqlx::PgPool;
  use uuid::Uuid;

  use super::SearchRuntime;
  use crate::runtime::{
    SearchRuntimeConfig,
    backend_runtime::{
      permission::{AuthorizedSearchScope, DocReadScope, SearchActor},
      search::{ActiveGeneration, SEARCH_TEST_LOCK, SearchTable, config_hash},
    },
    migrations::migrate_search_tables,
  };

  #[tokio::test]
  async fn reconcile_prioritizes_dirty_work_and_skips_steady_generation_lock_and_counts() -> anyhow::Result<()> {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(url) = std::env::var("DATABASE_URL") else {
      return Ok(());
    };
    let pool = PgPool::connect(&url).await?;
    migrate_search_tables(&pool).await?;
    let runtime = SearchRuntime::new(
      pool.clone(),
      SearchRuntimeConfig::default(),
      crate::runtime::Deployment::Cloud,
    )?;
    let generation = runtime.candidate_or_active(None).await?;
    let id = generation.id;
    sqlx::query("UPDATE search_projection.generations SET scan_cursor_sid=0,scan_high_water_sid=0 WHERE id=$1")
      .bind(id)
      .execute(&pool)
      .await?;
    super::activate(&pool, &generation, &runtime.config, None).await?;
    let counts = || {
      sqlx::query_scalar::<_, i64>(
        "SELECT coalesce(sum(calls),0)::bigint FROM pg_stat_statements
       WHERE dbid=(SELECT oid FROM pg_database WHERE datname=current_database()) AND query ILIKE ANY(ARRAY[
        'SELECT count(*) FROM search_projection.workspace_states WHERE generation_id=%',
        'SELECT count(*) FROM workspaces WHERE sid <= %','UPDATE search_projection.generations SET \
         scan_high_water_sid=%'])",
      )
      .fetch_one(&pool)
    };
    let before = counts().await.ok();
    assert_eq!(runtime.reconcile_pending(1).await?, 0);
    let mut shared = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('search-projection-generation', 0))")
      .execute(&mut *shared)
      .await?;
    assert_eq!(
      tokio::time::timeout(std::time::Duration::from_secs(2), runtime.reconcile_pending(1)).await??,
      0
    );
    shared.rollback().await?;
    if let Some(before) = before {
      assert_eq!(counts().await?, before);
    }

    let candidate = Uuid::new_v4();
    let schema = super::super::SCHEMA_FINGERPRINT;
    let delete = |id| {
      sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
        .bind(id)
        .execute(&pool)
    };
    sqlx::query(
      "INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version)
      VALUES($1,'embedded','building',$2,$3)",
    )
    .bind(candidate)
    .bind(config_hash(&runtime.config))
    .bind(schema + 1)
    .execute(&pool)
    .await?;
    assert!(runtime.is_steady_generation(&generation).await?);
    sqlx::query("UPDATE search_projection.generations SET schema_version=$2 WHERE id=$1")
      .bind(candidate)
      .bind(schema)
      .execute(&pool)
      .await?;
    assert!(!runtime.is_steady_generation(&generation).await?);
    delete(candidate).await?;

    let [idle, dirty, publication] = ["a-idle", "z-dirty", "z-publication"].map(|kind| format!("{kind}-{id}"));
    sqlx::query(
      "WITH workspaces AS (INSERT INTO workspaces(id) VALUES($2),($3),($4)),
      states AS (INSERT INTO \
       search_projection.workspace_states(generation_id,workspace_id,covered,pending_scope,available_at)
        VALUES($1,$2,true,'none',now()-interval '2 hours'), ($1,$3,false,'workspace',now()-interval '1 hour'),
              ($1,$4,true,'none',now()+interval '1 hour'))
      INSERT INTO \
       search_projection.document_states(generation_id,workspace_id,doc_id,target_source_version,target_source_exists)
        VALUES($1,$4,'doc',1,false)",
    )
    .bind(id)
    .bind(&idle)
    .bind(&dirty)
    .bind(&publication)
    .execute(&pool)
    .await?;
    assert_eq!(runtime.reconcile_pending(1).await?, 1);
    sqlx::query(
      "UPDATE search_projection.workspace_states SET available_at=now()+interval '1 hour'
      WHERE generation_id=$1 AND workspace_id=$2",
    )
    .bind(id)
    .bind(&dirty)
    .execute(&pool)
    .await?;
    assert_eq!(runtime.reconcile_pending(1).await?, 1);
    let attempts: Vec<i32> = sqlx::query_scalar(
      "SELECT attempt_count FROM search_projection.workspace_states WHERE generation_id=$1 ORDER BY workspace_id",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(attempts, [0, 1, 1]);
    delete(id).await?;
    sqlx::query("DELETE FROM workspaces WHERE id=ANY($1)")
      .bind([idle, dirty, publication])
      .execute(&pool)
      .await?;
    Ok(())
  }

  #[tokio::test]
  async fn visible_search_uses_the_bounded_candidate_page_budget() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let workspace_id = format!("candidate-pages-{suffix}");
    let generation_id = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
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
      "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) \
       VALUES($1,'e',decode('00','hex'),now()),($1,'f',decode('00','hex'),now())",
    )
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO search_projection.document_states(
           generation_id,workspace_id,doc_id,target_source_version,target_source_exists,
           target_permission_version,published_source_version,published_source_exists,published_permission_version
         ) VALUES($1,$2,'e',1,true,1,1,true,1),($1,$2,'f',1,true,1,1,true,1)"#,
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let runtime = SearchRuntime::new(
      pool.clone(),
      SearchRuntimeConfig::default(),
      crate::runtime::Deployment::Cloud,
    )
    .unwrap();
    runtime.embedded.prepare_generation(generation_id).await;
    let docs = ["a", "b", "c", "d", "e", "f"]
      .into_iter()
      .map(|doc_id| {
        json!({
          "generation_id":generation_id.to_string(),"workspace_id":workspace_id,"doc_id":doc_id,
          "source_version":1,"permission_version":1,"title":doc_id,"summary":doc_id,
          "created_by_user_id":"user","updated_by_user_id":"user","created_at":1,"updated_at":1
        })
      })
      .collect::<Vec<_>>();
    runtime
      .embedded
      .write_for_generation(generation_id, "doc".to_string(), serde_json::to_string(&docs).unwrap())
      .await
      .unwrap();
    let result = runtime
      .execute_visible_search(
        &ActiveGeneration {
          id: generation_id,
          manifest: json!({}),
        },
        "user",
        &AuthorizedSearchScope {
          workspace_id: workspace_id.clone(),
          docs: DocReadScope::All,
        },
        None,
        SearchTable::Doc,
        json!({
          "query":{"term":{"workspace_id":{"value":workspace_id}}},
          "fields":["doc_id","source_version","permission_version"],
          "sort":["doc_id"],"size":2
        }),
      )
      .await
      .unwrap();
    assert_eq!(result["total"], 2);
    assert_eq!(result["nodes"][0]["fields"]["doc_id"], json!(["e"]));
    assert_eq!(result["nodes"][1]["fields"]["doc_id"], json!(["f"]));

    sqlx::query(
      "UPDATE search_projection.document_states SET last_error='search_document_projection_failed' WHERE \
       generation_id=$1 AND workspace_id=$2 AND doc_id='e'",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let filtered = runtime
      .execute_visible_search(
        &ActiveGeneration {
          id: generation_id,
          manifest: json!({}),
        },
        "user",
        &AuthorizedSearchScope {
          workspace_id: workspace_id.clone(),
          docs: DocReadScope::All,
        },
        None,
        SearchTable::Doc,
        json!({
          "query":{"term":{"workspace_id":{"value":workspace_id}}},
          "fields":["doc_id","source_version","permission_version"],
          "sort":["doc_id"],"size":2
        }),
      )
      .await
      .unwrap();
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["nodes"][0]["fields"]["doc_id"], json!(["f"]));

    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let user_id = format!("candidate-owner-{suffix}");
    sqlx::query(
      "INSERT INTO users(id,name,email,registered,email_verified,disabled) VALUES($1,'Candidate \
       Owner',$2,true,now(),false)",
    )
    .bind(&user_id)
    .bind(format!("{suffix}@candidate.example.com"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'owner')")
      .bind(&workspace_id)
      .bind(&user_id)
      .execute(&pool)
      .await
      .unwrap();
    let root_bytes = affine_doc_loader::add_doc_to_root_doc(Vec::new(), "page-e", None).unwrap();
    let mut root = y_octo::Doc::new();
    root.apply_update_from_binary_v1(&root_bytes).unwrap();
    root
      .get_or_create_map("spaces")
      .unwrap()
      .insert(
        "page-e".to_string(),
        y_octo::Value::Doc(y_octo::DocOptions::new().with_guid("e".into()).build()),
      )
      .unwrap();
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,$2,now())")
      .bind(&workspace_id)
      .bind(root.encode_update_v1().unwrap())
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "UPDATE search_projection.document_states SET last_error=NULL WHERE generation_id=$1 AND workspace_id=$2",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "UPDATE search_projection.workspace_states SET \
       covered=true,required_permission_version=1,applied_permission_version=1 WHERE generation_id=$1 AND \
       workspace_id=$2",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE search_projection.generations SET state='draining' WHERE state='active'")
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "UPDATE search_projection.generations SET \
       state='building',config_hash=$2,scan_high_water_sid=0,scan_cursor_sid=0 WHERE id=$1",
    )
    .bind(generation_id)
    .bind(config_hash(&SearchRuntimeConfig::default()))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE search_projection.generations SET state='active' WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
    let request = super::super::types::RuntimeSearchRequest {
      table: SearchTable::Doc,
      queries: vec![super::super::types::RuntimeSearchQuery {
        query_type: "match".into(),
        field: Some("docId".into()),
        match_value: Some("page-e".into()),
        query: None,
        queries: None,
        occur: None,
        boost: None,
      }],
      root_query: 0,
      options: super::super::types::SearchOptions {
        fields: vec!["docId".into()],
        highlights: vec![],
        pagination: Default::default(),
      },
    };
    let legacy_result = runtime
      .search_authorized(&user_id, &workspace_id, request.clone())
      .await
      .unwrap();
    assert_eq!(legacy_result["total"], 1);
    assert_eq!(legacy_result["nodes"][0]["fields"]["doc_id"], json!(["e"]));
    let aggregate = runtime
      .aggregate_authorized(
        &user_id,
        &workspace_id,
        super::super::types::RuntimeAggregateRequest {
          table: SearchTable::Doc,
          queries: request.queries.clone(),
          root_query: 0,
          field: "docId".into(),
          options: super::super::types::AggregateOptions {
            hits: super::super::types::AggregateHitsOptions {
              fields: vec!["docId".into()],
              highlights: vec![],
              pagination: Default::default(),
            },
            pagination: Default::default(),
          },
        },
      )
      .await
      .unwrap();
    assert_eq!(aggregate["buckets"][0]["key"], "e");
    assert_eq!(
      aggregate["buckets"][0]["hits"]["nodes"][0]["fields"]["doc_id"],
      json!(["e"])
    );
    let pages = root.get_map("meta").unwrap().get("pages").unwrap().to_array().unwrap();
    let mut page = pages.get(0).unwrap().to_map().unwrap();
    page.insert("trash".into(), y_octo::Any::True).unwrap();
    sqlx::query("UPDATE snapshots SET blob=$2,updated_at=clock_timestamp() WHERE workspace_id=$1 AND guid=$1")
      .bind(&workspace_id)
      .bind(root.encode_update_v1().unwrap())
      .execute(&pool)
      .await
      .unwrap();
    let trashed = runtime
      .search_authorized(&user_id, &workspace_id, request.clone())
      .await
      .unwrap();
    assert_eq!(trashed["total"], 0);
    page.insert("trash".into(), y_octo::Any::False).unwrap();
    sqlx::query("UPDATE snapshots SET blob=$2,updated_at=clock_timestamp() WHERE workspace_id=$1 AND guid=$1")
      .bind(&workspace_id)
      .bind(root.encode_update_v1().unwrap())
      .execute(&pool)
      .await
      .unwrap();
    let restored = runtime
      .search_authorized(&user_id, &workspace_id, request)
      .await
      .unwrap();
    assert_eq!(restored["total"], 1);
    sqlx::query("DELETE FROM users WHERE id=$1")
      .bind(&user_id)
      .execute(&pool)
      .await
      .unwrap();

    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn generation_scan_finishes_when_the_high_water_workspace_was_deleted() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();

    let suffix = Uuid::new_v4().simple().to_string();
    let first_workspace = format!("scan-first-{suffix}");
    let last_workspace = format!("scan-last-{suffix}");
    let first_sid: i32 = sqlx::query_scalar("INSERT INTO workspaces(id) VALUES($1) RETURNING sid")
      .bind(&first_workspace)
      .fetch_one(&pool)
      .await
      .unwrap();
    let last_sid: i32 = sqlx::query_scalar("INSERT INTO workspaces(id) VALUES($1) RETURNING sid")
      .bind(&last_workspace)
      .fetch_one(&pool)
      .await
      .unwrap();
    let generation_id = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(
           id,provider,state,config_hash,schema_version,scan_high_water_sid,scan_cursor_sid
         ) VALUES($1,'embedded','building',decode(repeat('00',32),'hex'),1,$2,$3)"#,
    )
    .bind(generation_id)
    .bind(last_sid)
    .bind(first_sid)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&last_workspace)
      .execute(&pool)
      .await
      .unwrap();

    let runtime = SearchRuntime::new(
      pool.clone(),
      SearchRuntimeConfig::default(),
      crate::runtime::Deployment::Cloud,
    )
    .unwrap();
    let (_, complete) = runtime.seed_generation(generation_id, 100, None).await.unwrap();
    assert!(complete);
    let cursor: i32 = sqlx::query_scalar("SELECT scan_cursor_sid FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(cursor, last_sid);

    let failed_cursor = first_sid - 1;
    sqlx::query("UPDATE search_projection.generations SET state='failed',scan_cursor_sid=$2 WHERE id=$1")
      .bind(generation_id)
      .bind(failed_cursor)
      .execute(&pool)
      .await
      .unwrap();
    assert!(matches!(
      runtime.seed_generation(generation_id, 100, None).await,
      Err(crate::runtime::RuntimeError::SearchIndexNotReady)
    ));
    let cursor: i32 = sqlx::query_scalar("SELECT scan_cursor_sid FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .fetch_one(&pool)
      .await
      .unwrap();
    assert_eq!(cursor, failed_cursor);
    let seeded: i64 =
      sqlx::query_scalar("SELECT count(*) FROM search_projection.workspace_states WHERE generation_id=$1")
        .bind(generation_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(seeded, 0);

    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&first_workspace)
      .execute(&pool)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn failed_generation_errors_are_scoped_to_the_current_configuration() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let generation_id = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(
           id,provider,state,config_hash,schema_version,last_error
         ) VALUES($1,'manticoresearch','failed',decode(repeat('01',32),'hex'),1,'old provider failed')"#,
    )
    .bind(generation_id)
    .execute(&pool)
    .await
    .unwrap();
    let config = SearchRuntimeConfig {
      endpoint: Uuid::new_v4().to_string(),
      ..SearchRuntimeConfig::default()
    };
    let runtime = SearchRuntime::new(pool.clone(), config, crate::runtime::Deployment::Cloud).unwrap();
    assert!(matches!(
      runtime.active_generation().await,
      Err(crate::runtime::RuntimeError::SearchIndexNotReady)
    ));

    sqlx::query("DELETE FROM search_projection.generations WHERE state='building'")
      .execute(&pool)
      .await
      .unwrap();
    let failed_id = Uuid::new_v4();
    let building_id = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(
           id,provider,state,config_hash,schema_version,last_error,created_at
         ) VALUES($1,$3,'failed',$4,1,'current provider failed',now() - interval '1 minute'),
                 ($2,$3,'building',$4,1,NULL,now())"#,
    )
    .bind(failed_id)
    .bind(building_id)
    .bind(&runtime.config.provider)
    .bind(config_hash(&runtime.config))
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
      runtime.active_generation().await,
      Err(crate::runtime::RuntimeError::SearchIndexNotReady)
    ));
    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(building_id)
      .execute(&pool)
      .await
      .unwrap();
    assert!(matches!(
      runtime.active_generation().await,
      Err(crate::runtime::RuntimeError::SearchIndexFailed(error)) if error == "current provider failed"
    ));
    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(failed_id)
      .execute(&pool)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn query_snapshot_rejects_a_draining_generation() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let generation_id = Uuid::new_v4();
    let workspace_id = format!("query-fence-{}", Uuid::new_v4().simple());
    sqlx::query(
      r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version)
         VALUES($1,'embedded','draining',decode(repeat('00',32),'hex'),1)"#,
    )
    .bind(generation_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO search_projection.workspace_states(
           generation_id,workspace_id,covered,required_permission_version,applied_permission_version
         ) VALUES($1,$2,true,7,7)"#,
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let runtime = SearchRuntime::new(
      pool.clone(),
      SearchRuntimeConfig::default(),
      crate::runtime::Deployment::Cloud,
    )
    .unwrap();
    assert!(
      !runtime
        .query_snapshot_is_current(&workspace_id, generation_id, 7)
        .await
        .unwrap()
    );

    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn canonical_filter_removes_basic_provider_false_positives() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let user_id = format!("basic-filter-user-{suffix}");
    let workspace_id = format!("basic-filter-workspace-{suffix}");
    sqlx::query(
      "INSERT INTO users(id,name,email,registered,email_verified,disabled) VALUES($1,'Basic Filter \
       User',$2,true,now(),false)",
    )
    .bind(&user_id)
    .bind(format!("{user_id}@example.com"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspace_access_policies(workspace_id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("INSERT INTO workspace_members(workspace_id,user_id,role,state) VALUES($1,$2,'member','active')")
      .bind(&workspace_id)
      .bind(&user_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO entitlements(id,target_type,target_id,source,plan,status,validated_at) \
       VALUES($1,'workspace',$2,'admin_grant','team','active',now())",
    )
    .bind(format!("basic-filter-entitlement-{suffix}"))
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO doc_access_policies(workspace_id,doc_id,visibility,member_default_role) \
       VALUES($1,'allowed','private','none'),($1,'hidden','private','none'),($1,'pending','private','none')",
    )
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "INSERT INTO doc_grants(workspace_id,doc_id,principal_type,principal_id,role) \
       VALUES($1,'allowed','user',$2,'reader')",
    )
    .bind(&workspace_id)
    .bind(&user_id)
    .execute(&pool)
    .await
    .unwrap();
    let generation_id = Uuid::new_v4();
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
      "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) \
       VALUES($1,'allowed',decode('00','hex'),now()),($1,'hidden',decode('00','hex'),now()), \
       ($1,'history',decode('00','hex'),now()),($1,'old-permission',decode('00','hex'),now()), \
       ($1,'pending',decode('00','hex'),now())",
    )
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO search_projection.document_states(
           generation_id,workspace_id,doc_id,target_source_version,target_source_exists,
           target_permission_version,published_source_version,published_source_exists,published_permission_version
         ) VALUES($1,$2,'allowed',2,true,3,2,true,3),($1,$2,'hidden',2,true,3,2,true,3)"#,
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO search_projection.document_states(
           generation_id,workspace_id,doc_id,target_source_version,target_source_exists,
           target_permission_version,published_source_version,published_source_exists,published_permission_version
         ) VALUES($1,$2,'history',2,true,3,2,true,3),
                 ($1,$2,'old-permission',2,true,3,2,true,3),
                 ($1,$2,'pending',3,true,3,2,true,3),
                 ($1,$2,'deleted',4,false,3,4,false,3)"#,
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let runtime = SearchRuntime::new(
      pool.clone(),
      SearchRuntimeConfig::default(),
      crate::runtime::Deployment::Cloud,
    )
    .unwrap();
    let mut result = serde_json::json!({
      "total":8,
      "nodes":[
        {"id":"allowed","_source":{"doc_id":"allowed","source_version":2,"permission_version":3}},
        {"id":"allowed-history","_source":{"doc_id":"allowed","source_version":1,"permission_version":3}},
        {"id":"hidden","_source":{"doc_id":"hidden","source_version":2,"permission_version":3}},
        {"id":"history","_source":{"doc_id":"history","source_version":1,"permission_version":3}},
        {"id":"old-permission","_source":{"doc_id":"old-permission","source_version":2,"permission_version":2}},
        {"id":"pending","_source":{"doc_id":"pending","source_version":2,"permission_version":3}},
        {"id":"deleted","_source":{"doc_id":"deleted","source_version":4,"permission_version":3}},
        {"id":"missing","_source":{"doc_id":"missing","source_version":2,"permission_version":3}}
      ]
    });
    let reserved = format!("userdata$other${workspace_id}$favorite");
    sqlx::query("INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$2,decode('0000','hex'),now())")
      .bind(&workspace_id)
      .bind(&reserved)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO \
       search_projection.document_states(generation_id,workspace_id,doc_id,target_source_version,target_source_exists,\
       target_permission_version,published_source_version,published_source_exists,published_permission_version) \
       VALUES($1,$2,$3,2,true,3,2,true,3) ON CONFLICT(generation_id,workspace_id,doc_id) DO UPDATE SET \
       published_source_version=2,published_source_exists=true,published_permission_version=3,last_error=NULL",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .bind(&reserved)
    .execute(&pool)
    .await
    .unwrap();
    result["nodes"].as_array_mut().unwrap().push(
      serde_json::json!({"id":"reserved", "_source":{"doc_id":reserved,"source_version":2,"permission_version":3}}),
    );
    let all_scope_result = result.clone();
    let scope = runtime
      .authorizer
      .authorize_search(
        &SearchActor::User {
          user_id: user_id.clone(),
        },
        &workspace_id,
      )
      .await
      .unwrap();
    assert!(matches!(scope.docs, DocReadScope::ProjectedAcl(_)));
    runtime
      .retain_canonically_visible(
        &ActiveGeneration {
          id: generation_id,
          manifest: serde_json::json!({}),
        },
        &user_id,
        &scope,
        None,
        &mut result,
      )
      .await
      .unwrap();
    assert_eq!(result["total"], 1);
    assert_eq!(result["nodes"][0]["id"], "allowed");

    let mut result = all_scope_result.clone();
    runtime
      .retain_canonically_visible(
        &ActiveGeneration {
          id: generation_id,
          manifest: serde_json::json!({}),
        },
        &user_id,
        &AuthorizedSearchScope {
          workspace_id: workspace_id.clone(),
          docs: DocReadScope::All,
        },
        None,
        &mut result,
      )
      .await
      .unwrap();
    assert_eq!(result["total"], 3);
    assert_eq!(result["nodes"][0]["id"], "allowed");
    assert_eq!(result["nodes"][1]["id"], "hidden");
    assert_eq!(result["nodes"][2]["id"], "pending");

    sqlx::query(
      "INSERT INTO workspace_pages(workspace_id,page_id,lifecycle_state,lifecycle_changed_at) \
       VALUES($1,'allowed','trashed',now())",
    )
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let mut trashed = all_scope_result.clone();
    runtime
      .retain_canonically_visible(
        &ActiveGeneration {
          id: generation_id,
          manifest: serde_json::json!({}),
        },
        &user_id,
        &AuthorizedSearchScope {
          workspace_id: workspace_id.clone(),
          docs: DocReadScope::All,
        },
        None,
        &mut trashed,
      )
      .await
      .unwrap();
    assert!(
      !trashed["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|node| node["id"] == "allowed")
    );
    sqlx::query(
      "UPDATE workspace_pages SET lifecycle_state=NULL,lifecycle_changed_at=now() WHERE workspace_id=$1 AND \
       page_id='allowed'",
    )
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();

    let mut aggregate = serde_json::json!({
      "total":2,
      "buckets":[
        {"key":"visible","count":9,"hits":{"total":9,"nodes":[
          {"id":"allowed","_source":{"doc_id":"allowed","source_version":2,"permission_version":3}}
        ]}},
        {"key":"history","count":7,"hits":{"total":7,"nodes":[
          {"id":"allowed-history","_source":{"doc_id":"allowed","source_version":1,"permission_version":3}}
        ]}}
      ]
    });
    runtime
      .retain_canonically_visible(
        &ActiveGeneration {
          id: generation_id,
          manifest: serde_json::json!({}),
        },
        &user_id,
        &AuthorizedSearchScope {
          workspace_id: workspace_id.clone(),
          docs: DocReadScope::All,
        },
        None,
        &mut aggregate,
      )
      .await
      .unwrap();
    assert_eq!(aggregate["total"], 1);
    assert_eq!(aggregate["buckets"][0]["count"], 1);
    assert_eq!(aggregate["buckets"][0]["hits"]["total"], 1);

    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM users WHERE id=$1")
      .bind(&user_id)
      .execute(&pool)
      .await
      .unwrap();
  }
}

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{LEASE_SECONDS, SearchTable, WORKSPACE_RECONCILE_FAILED};
use crate::runtime::{RuntimeError, RuntimeResult};

const LEGACY_ANTI_ENTROPY_INTERVAL_SECONDS: i64 = 3600;
const ANTI_ENTROPY_INTERVAL_SECONDS: i64 = 24 * 3600;
const ANTI_ENTROPY_JITTER_SECONDS: i64 = 3600;

/// Timestamp lane boundaries within
/// `workspace_states_dirty_schedule(generation_id, available_at,
/// workspace_id)`:
/// - `available_at == PERMISSION_BOOST_AVAILABLE_AT`: covered
///   permission-syncing workspaces (highest P0)
/// - `available_at < P0_BOOST_UPPER`: on-demand boosted uncovered workspaces
///   (P0)
/// - `P0_BOOST_UPPER <= available_at < P1_SLICE_UPPER`: checkpointed in-flight
///   slices (P1, FIFO rotation)
/// - `available_at >= P1_SLICE_UPPER`: live mutations (right edge `DESC`) and
///   cold backfill (left edge `ASC`)
pub(in crate::runtime::backend_runtime::search) const PERMISSION_BOOST_AVAILABLE_AT: &str = "1970-01-01 00:00:00+00";
pub(in crate::runtime::backend_runtime::search) const BOOST_AVAILABLE_AT: &str = "1970-01-01 12:00:00+00";
pub(in crate::runtime::backend_runtime::search) const P0_BOOST_UPPER: &str = "1970-01-02 00:00:00+00";
pub(in crate::runtime::backend_runtime::search) const P1_SLICE_UPPER: &str = "1970-01-03 00:00:00+00";

#[derive(Clone, Debug)]
pub(in crate::runtime::backend_runtime::search) struct WorkspaceClaim {
  pub(in crate::runtime::backend_runtime::search) workspace_id: String,
  pub(in crate::runtime::backend_runtime::search) fence: i64,
  pub(super) progress: WorkspaceProgress,
  pub(super) covered: bool,
  pub(super) had_prior_publications: bool,
  pub(super) has_republish_or_delete_history: bool,
  pub(super) has_any_document_states: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WorkspaceProgress {
  version: u8,
  pub(super) captured_root_revision: i64,
  pub(super) captured_permission_version: i64,
  #[serde(flatten)]
  pub(super) phase: WorkspacePhase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum WorkspacePhase {
  Publications {
    after_publication_doc_id: Option<String>,
    resume_after_doc_id: Option<String>,
    scan_workspace: bool,
  },
  Documents {
    after_doc_id: Option<String>,
  },
  Source {
    after_doc_id: Option<String>,
  },
  Stale {
    table: SearchTable,
    cursor: Option<String>,
  },
  Deleted {
    table: SearchTable,
    quiet: bool,
  },
}

impl WorkspaceProgress {
  pub(super) fn new(captured_root_revision: i64, captured_permission_version: i64, phase: WorkspacePhase) -> Self {
    Self {
      version: 1,
      captured_root_revision,
      captured_permission_version,
      phase,
    }
  }

  fn from_value(progress: Value) -> RuntimeResult<Self> {
    let progress: Self =
      serde_json::from_value(progress).map_err(|_| RuntimeError::invalid_state("invalid search workspace progress"))?;
    if progress.version != 1 {
      return Err(RuntimeError::invalid_state(
        "unsupported search workspace progress version",
      ));
    }
    Ok(progress)
  }

  pub(super) fn with_phase(&self, phase: WorkspacePhase) -> Self {
    Self::new(self.captured_root_revision, self.captured_permission_version, phase)
  }

  pub(super) fn value(&self) -> Value {
    serde_json::to_value(self).expect("workspace progress is serializable")
  }
}

pub(super) async fn claim_workspace(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
) -> RuntimeResult<Option<WorkspaceClaim>> {
  let claims = claim_workspaces_batch(pool, generation_id, &[workspace_id.to_string()]).await?;
  Ok(claims.into_iter().next())
}

pub(in crate::runtime::backend_runtime::search) async fn claim_workspaces_batch(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_ids: &[String],
) -> RuntimeResult<Vec<WorkspaceClaim>> {
  if workspace_ids.is_empty() {
    return Ok(Vec::new());
  }
  let mut tx = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin search workspace claim", error))?;
  let rows = sqlx::query(
    r#"WITH requested AS (
         SELECT workspace_id, ord
         FROM unnest($2::text[]) WITH ORDINALITY AS t(workspace_id, ord)
       )
       SELECT state.workspace_id, state.covered, state.pending_scope, state.required_permission_version,
              state.progress, state.target_root_revision AS current_root_revision,
              EXISTS(
                SELECT 1 FROM search_projection.document_states document
                WHERE document.generation_id=state.generation_id
                  AND document.workspace_id=state.workspace_id
                  AND document.last_error IS NULL
                  AND document.available_at <= now()
                  AND (document.target_source_version <> document.published_source_version
                    OR document.target_source_exists <> document.published_source_exists
                    OR document.target_permission_version <> document.published_permission_version)
              ) AS has_due_publications,
              EXISTS(
                SELECT 1 FROM search_projection.document_states document
                WHERE document.generation_id=state.generation_id
                  AND document.workspace_id=state.workspace_id
                  AND document.published_source_version > 0
              ) AS had_prior_publications,
              EXISTS(
                SELECT 1 FROM search_projection.document_states document
                WHERE document.generation_id=state.generation_id
                  AND document.workspace_id=state.workspace_id
                  AND document.published_source_version > 0
                  AND (NOT document.published_source_exists OR document.attempt_count > 1)
              ) AS has_republish_or_delete_history,
              EXISTS(
                SELECT 1 FROM search_projection.document_states document
                WHERE document.generation_id=state.generation_id
                  AND document.workspace_id=state.workspace_id
              ) AS has_any_document_states
       FROM requested
       JOIN search_projection.workspace_states state
         ON state.generation_id=$1 AND state.workspace_id=requested.workspace_id
       WHERE state.last_error IS DISTINCT FROM 'search_workspace_reconcile_failed'
         AND (state.available_at <= now() OR (COALESCE(state.progress->>'kind','') <> 'deleted' AND EXISTS(
           SELECT 1 FROM search_projection.document_states document
           WHERE document.generation_id=state.generation_id
             AND document.workspace_id=state.workspace_id
             AND document.last_error IS NULL
             AND document.available_at <= now()
             AND (document.target_source_version <> document.published_source_version
               OR document.target_source_exists <> document.published_source_exists
               OR document.target_permission_version <> document.published_permission_version)
         )))
         AND (state.lease_expires_at IS NULL OR state.lease_expires_at <= now())
       ORDER BY requested.ord
       FOR UPDATE OF state SKIP LOCKED"#,
  )
  .bind(generation_id)
  .bind(workspace_ids)
  .fetch_all(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("claim search workspace batch", error))?;
  if rows.is_empty() {
    tx.rollback()
      .await
      .map_err(|error| RuntimeError::database("rollback empty search workspace claim", error))?;
    return Ok(Vec::new());
  }

  let fences: Vec<i64> =
    sqlx::query_scalar("SELECT nextval('search_projection.claim_fence') FROM generate_series(1, $1)")
      .bind(rows.len() as i64)
      .fetch_all(&mut *tx)
      .await
      .map_err(|error| RuntimeError::database("allocate search workspace fences", error))?;

  let mut claims = Vec::with_capacity(rows.len());
  let mut update_ws = Vec::with_capacity(rows.len());
  let mut update_fences = Vec::with_capacity(rows.len());
  let mut update_progress = Vec::with_capacity(rows.len());

  for (row, fence) in rows.into_iter().zip(fences) {
    let workspace_id: String = row
      .try_get("workspace_id")
      .map_err(|error| RuntimeError::database("decode claimed workspace id", error))?;
    let permission_version: i64 = row
      .try_get("required_permission_version")
      .map_err(|error| RuntimeError::database("decode search workspace permission version", error))?;
    let root_revision: i64 = row
      .try_get("current_root_revision")
      .map_err(|error| RuntimeError::database("decode search workspace root revision", error))?;
    let covered: bool = row
      .try_get("covered")
      .map_err(|error| RuntimeError::database("decode search workspace coverage", error))?;
    let pending_scope: String = row
      .try_get("pending_scope")
      .map_err(|error| RuntimeError::database("decode search workspace pending scope", error))?;
    let has_due_publications: bool = row
      .try_get("has_due_publications")
      .map_err(|error| RuntimeError::database("decode due search document publications", error))?;
    let had_prior_publications: bool = row
      .try_get("had_prior_publications")
      .map_err(|error| RuntimeError::database("decode search workspace prior publications", error))?;
    let has_republish_or_delete_history: bool = row
      .try_get("has_republish_or_delete_history")
      .map_err(|error| RuntimeError::database("decode search workspace republish history", error))?;
    let has_any_document_states: bool = row
      .try_get("has_any_document_states")
      .map_err(|error| RuntimeError::database("decode search workspace document existence", error))?;
    let progress: Option<Value> = row
      .try_get("progress")
      .map_err(|error| RuntimeError::database("decode search workspace progress", error))?;
    let progress = match progress {
      Some(progress) => WorkspaceProgress::from_value(progress)?,
      None if covered && pending_scope == "none" => WorkspaceProgress::new(
        root_revision,
        permission_version,
        if has_due_publications {
          WorkspacePhase::Publications {
            after_publication_doc_id: None,
            resume_after_doc_id: None,
            scan_workspace: false,
          }
        } else {
          WorkspacePhase::Source { after_doc_id: None }
        },
      ),
      None => WorkspaceProgress::new(
        root_revision,
        permission_version,
        WorkspacePhase::Documents { after_doc_id: None },
      ),
    };
    update_ws.push(workspace_id.clone());
    update_fences.push(fence);
    update_progress.push(progress.value());
    claims.push(WorkspaceClaim {
      workspace_id,
      fence,
      progress,
      covered,
      had_prior_publications,
      has_republish_or_delete_history,
      has_any_document_states,
    });
  }

  let lease_owner = format!("native-search-{}", std::process::id());
  sqlx::query(
    r#"UPDATE search_projection.workspace_states state
       SET claim_fence=u.fence,
           lease_owner=$2,
           lease_expires_at=now()+make_interval(secs=>$3),
           progress=u.progress,
           attempt_count=state.attempt_count+1,
           updated_at=now()
       FROM unnest($4::text[], $5::bigint[], $6::jsonb[]) AS u(workspace_id, fence, progress)
       WHERE state.generation_id=$1 AND state.workspace_id=u.workspace_id"#,
  )
  .bind(generation_id)
  .bind(&lease_owner)
  .bind(LEASE_SECONDS)
  .bind(&update_ws)
  .bind(&update_fences)
  .bind(&update_progress)
  .execute(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("write search workspace claim batch", error))?;
  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit search workspace claim batch", error))?;
  Ok(claims)
}

pub(super) async fn checkpoint_workspace(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
  fence: i64,
  progress: Value,
) -> RuntimeResult<()> {
  // Keep in-flight checkpoints in the P1 timestamp band (1970-01-02 + monotonic
  // fractional seconds) so large-workspace slices rotate fairly within P1
  // without getting kicked to the cold P2 tail.
  sqlx::query(
    r#"UPDATE search_projection.workspace_states
       SET progress=$4,
           available_at='1970-01-02 00:00:00+00'::timestamptz
             + make_interval(secs => GREATEST(0.0, EXTRACT(EPOCH FROM clock_timestamp()) - 1700000000.0) / 1000000.0),
           lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
       WHERE generation_id=$1 AND workspace_id=$2 AND claim_fence=$3"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(fence)
  .bind(progress)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("checkpoint search workspace reconcile", error))?;
  Ok(())
}

pub(super) async fn checkpoint_workspace_after(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
  fence: i64,
  progress: Value,
  delay_seconds: i64,
) -> RuntimeResult<()> {
  sqlx::query(
    r#"UPDATE search_projection.workspace_states
       SET progress=$4, pending_scope='workspace', available_at=now()+make_interval(secs=>$5),
           lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
       WHERE generation_id=$1 AND workspace_id=$2 AND claim_fence=$3"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(fence)
  .bind(progress)
  .bind(delay_seconds)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("checkpoint deleted search workspace quiet period", error))?;
  Ok(())
}

pub(super) async fn delete_workspace_state(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
  fence: i64,
) -> RuntimeResult<()> {
  sqlx::query(
    r#"DELETE FROM search_projection.workspace_states state
       WHERE state.generation_id=$1 AND state.workspace_id=$2 AND state.claim_fence=$3
         AND NOT EXISTS (SELECT 1 FROM workspaces WHERE id=$2)"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(fence)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("delete completed search workspace state", error))?;
  Ok(())
}

pub(in crate::runtime::backend_runtime::search) async fn release_workspace_leases_batch(
  pool: &PgPool,
  generation_id: Uuid,
  leases: &[(String, i64)],
) -> RuntimeResult<()> {
  if leases.is_empty() {
    return Ok(());
  }
  let ws_ids = leases.iter().map(|(ws, _)| ws.clone()).collect::<Vec<_>>();
  let fences = leases.iter().map(|(_, fence)| *fence).collect::<Vec<_>>();
  sqlx::query(
    r#"UPDATE search_projection.workspace_states state
       SET lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
       FROM unnest($2::text[], $3::bigint[]) AS u(workspace_id, fence)
       WHERE state.generation_id=$1 AND state.workspace_id=u.workspace_id AND state.claim_fence=u.fence"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&fences)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("release search workspace leases batch", error))?;
  Ok(())
}

pub(super) async fn renew_workspace_lease(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
  fence: i64,
) -> RuntimeResult<bool> {
  let renewed = sqlx::query(
    r#"UPDATE search_projection.workspace_states
       SET lease_expires_at=now()+make_interval(secs=>$4), updated_at=now()
       WHERE generation_id=$1 AND workspace_id=$2 AND claim_fence=$3
         AND lease_expires_at > now()"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(fence)
  .bind(LEASE_SECONDS)
  .execute(pool)
  .await
  .map_err(|error| RuntimeError::database("renew search workspace lease", error))?;
  Ok(renewed.rows_affected() == 1)
}

pub(in crate::runtime::backend_runtime::search) async fn is_lifecycle_activation_active(
  pool: &PgPool,
) -> RuntimeResult<bool> {
  let has_table: bool =
    sqlx::query_scalar("SELECT to_regclass('public.storage_reconciliation_checkpoints') IS NOT NULL")
      .fetch_one(pool)
      .await
      .map_err(|error| RuntimeError::database("check search lifecycle checkpoint table", error))?;
  if !has_table {
    return Ok(false);
  }
  sqlx::query_scalar(
    r#"SELECT EXISTS(
         SELECT 1 FROM storage_reconciliation_checkpoints
         WHERE kind='workspace_doc_lifecycle_activation' AND scope='global' AND status='active'
       )"#,
  )
  .fetch_one(pool)
  .await
  .map_err(|error| RuntimeError::database("check search lifecycle activation", error))
}

pub(in crate::runtime::backend_runtime::search) async fn complete_workspaces_batch(
  pool: &PgPool,
  generation_id: Uuid,
  items: &[(String, i64, i64, i64)],
) -> RuntimeResult<u64> {
  if items.is_empty() {
    return Ok(0);
  }
  let ws_ids = items.iter().map(|(ws, _, _, _)| ws.clone()).collect::<Vec<_>>();
  let root_revs = items.iter().map(|(_, rev, _, _)| *rev).collect::<Vec<_>>();
  let perm_vers = items.iter().map(|(_, _, perm, _)| *perm).collect::<Vec<_>>();
  let fences = items.iter().map(|(_, _, _, fence)| *fence).collect::<Vec<_>>();
  let lifecycle_active = is_lifecycle_activation_active(pool).await?;
  let migrated_ws: Vec<String> = if lifecycle_active {
    sqlx::query_scalar(
      r#"SELECT scope FROM storage_reconciliation_checkpoints
         WHERE kind='workspace_doc_lifecycle' AND scope = ANY($1) AND status='completed'"#,
    )
    .bind(&ws_ids)
    .fetch_all(pool)
    .await
    .map_err(|error| RuntimeError::database("load migrated search workspaces", error))?
  } else {
    Vec::new()
  };
  let converged: Vec<bool> = sqlx::query_scalar(
    r#"WITH target AS (
         SELECT u.workspace_id, u.root_revision, u.permission_version, u.fence,
                (
                  SELECT MIN(document.available_at) FROM search_projection.document_states document
                  WHERE document.generation_id=$1 AND document.workspace_id=u.workspace_id
                    AND document.last_error IS NULL
                    AND (document.target_source_version <> document.published_source_version
                      OR document.target_source_exists <> document.published_source_exists
                      OR document.target_permission_version <> document.published_permission_version)
                ) AS min_pending_available_at,
                EXISTS (
                  SELECT 1 FROM search_projection.document_states document
                  WHERE document.generation_id=$1 AND document.workspace_id=u.workspace_id
                    AND document.last_error IS NULL
                    AND document.target_permission_version <> document.published_permission_version
                ) AS has_pending_perm_docs
         FROM unnest($2::text[], $3::bigint[], $4::bigint[], $5::bigint[])
           AS u(workspace_id, root_revision, permission_version, fence)
       )
       UPDATE search_projection.workspace_states state
       SET target_root_revision=GREATEST(state.target_root_revision, target.root_revision),
           applied_root_revision=CASE
             WHEN state.target_root_revision <= target.root_revision
              AND state.required_permission_version <= target.permission_version
              AND target.min_pending_available_at IS NULL
             THEN GREATEST(state.applied_root_revision, target.root_revision)
             ELSE state.applied_root_revision END,
           covered=CASE
             WHEN state.target_root_revision <= target.root_revision
              AND state.required_permission_version <= target.permission_version
              AND target.min_pending_available_at IS NULL
             THEN true ELSE state.covered END,
           applied_permission_version=CASE
             WHEN state.required_permission_version <= target.permission_version
              AND NOT target.has_pending_perm_docs
             THEN GREATEST(state.applied_permission_version, state.required_permission_version)
             ELSE state.applied_permission_version END,
           pending_scope=CASE
             WHEN state.required_permission_version > target.permission_version THEN 'permission'
             WHEN state.target_root_revision > target.root_revision THEN 'workspace'
             WHEN target.min_pending_available_at IS NOT NULL THEN 'workspace'
             ELSE 'none' END,
           progress=CASE
             WHEN state.target_root_revision <= target.root_revision
              AND state.required_permission_version <= target.permission_version
              AND target.min_pending_available_at IS NOT NULL
             THEN jsonb_build_object(
               'version', 1,
               'captured_root_revision', target.root_revision,
               'captured_permission_version', target.permission_version,
               'kind', 'publications',
               'after_publication_doc_id', NULL,
               'resume_after_doc_id', NULL,
               'scan_workspace', false
             )
             ELSE NULL END,
           available_at=CASE
             WHEN state.required_permission_version <= target.permission_version
              AND state.target_root_revision <= target.root_revision
              AND target.min_pending_available_at IS NULL
             THEN now()+make_interval(secs=>CASE
               WHEN state.workspace_id = ANY($9)
               THEN $7::bigint + floor(random() * $8::bigint)::bigint ELSE $6::bigint END)
             WHEN state.required_permission_version <= target.permission_version
              AND state.target_root_revision <= target.root_revision
              AND target.min_pending_available_at IS NOT NULL
             THEN GREATEST(now(), target.min_pending_available_at)
             ELSE now() END,
           lease_owner=NULL, lease_expires_at=NULL, last_error=NULL, updated_at=now()
       FROM target
       WHERE state.generation_id=$1
         AND state.workspace_id=target.workspace_id
         AND state.claim_fence=target.fence
       RETURNING (state.pending_scope = 'none' AND state.covered)"#,
  )
  .bind(generation_id)
  .bind(&ws_ids)
  .bind(&root_revs)
  .bind(&perm_vers)
  .bind(&fences)
  .bind(LEGACY_ANTI_ENTROPY_INTERVAL_SECONDS)
  .bind(ANTI_ENTROPY_INTERVAL_SECONDS)
  .bind(ANTI_ENTROPY_JITTER_SECONDS)
  .bind(&migrated_ws)
  .fetch_all(pool)
  .await
  .map_err(|error| RuntimeError::database("complete search workspace batch", error))?;
  Ok(converged.into_iter().filter(|done| *done).count() as u64)
}

pub(super) async fn mark_workspace_failed(
  pool: &PgPool,
  generation_id: Uuid,
  workspace_id: &str,
  fence: i64,
) -> RuntimeResult<()> {
  let mut transaction = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin failed search workspace update", error))?;
  let updated = sqlx::query(
    r#"UPDATE search_projection.workspace_states
       SET covered=false, pending_scope='workspace', last_error=$4,
           progress=NULL, available_at='infinity'::timestamptz,
           lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
       WHERE generation_id=$1 AND workspace_id=$2 AND claim_fence=$3"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .bind(fence)
  .bind(WORKSPACE_RECONCILE_FAILED)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("mark search workspace failed", error))?;
  if updated.rows_affected() == 0 {
    transaction
      .commit()
      .await
      .map_err(|error| RuntimeError::database("commit empty search workspace update", error))?;
    return Ok(());
  }
  sqlx::query(
    r#"UPDATE search_projection.document_states
       SET available_at='infinity'::timestamptz, lease_owner=NULL, lease_expires_at=NULL, updated_at=now()
       WHERE generation_id=$1 AND workspace_id=$2"#,
  )
  .bind(generation_id)
  .bind(workspace_id)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("pause failed search document publications", error))?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit failed search workspace update", error))?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;
  use crate::runtime::{
    SearchRuntimeConfig,
    backend_runtime::search::{SEARCH_TEST_LOCK, SearchRuntime, config_hash},
    migrations::migrate_search_tables,
  };

  #[test]
  fn progress_round_trips_versioned_context_for_each_phase() {
    let phases = [
      WorkspacePhase::Publications {
        after_publication_doc_id: Some("doc-2".to_string()),
        resume_after_doc_id: Some("doc-7".to_string()),
        scan_workspace: true,
      },
      WorkspacePhase::Source {
        after_doc_id: Some("doc-7".to_string()),
      },
      WorkspacePhase::Stale {
        table: SearchTable::Block,
        cursor: Some("cursor".to_string()),
      },
      WorkspacePhase::Deleted {
        table: SearchTable::Doc,
        quiet: true,
      },
    ];
    for phase in phases {
      let progress = WorkspaceProgress::new(11, 13, phase);
      assert_eq!(WorkspaceProgress::from_value(progress.value()).unwrap(), progress);
    }
    assert!(WorkspaceProgress::from_value(json!({"kind":"unknown"})).is_err());
    assert!(
      WorkspaceProgress::from_value(json!({
        "version":2,
        "captured_root_revision":1,
        "captured_permission_version":1,
        "kind":"documents",
        "after_doc_id":null
      }))
      .is_err()
    );
  }

  #[tokio::test]
  async fn claim_preserves_captured_versions_and_failure_is_terminal() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status) \
       VALUES('workspace_doc_lifecycle_activation','global','active') ON CONFLICT(kind,scope) DO UPDATE SET \
       status='active'",
    )
    .execute(&pool)
    .await
    .unwrap();
    crate::runtime::migrations::migrate_runtime_tables(&pool).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let generation_id = Uuid::new_v4();
    let workspace_id = format!("claim-workspace-{}", Uuid::new_v4().simple());
    let config = SearchRuntimeConfig::default();
    sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "INSERT INTO snapshots(workspace_id,guid,blob,updated_at) VALUES($1,$1,decode('00','hex'),'2026-01-01 UTC')",
    )
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    let initial_root: i64 = sqlx::query_scalar(
      "SELECT floor(extract(epoch FROM updated_at) * 1000)::bigint FROM snapshots WHERE workspace_id=$1 AND guid=$1",
    )
    .bind(&workspace_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(
           id,provider,state,config_hash,schema_version,manifest,scan_high_water_sid,scan_cursor_sid
         ) VALUES($1,'embedded','building',$2,1,'{"doc":"doc","block":"block"}',0,0)"#,
    )
    .bind(generation_id)
    .bind(config_hash(&config))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      r#"INSERT INTO search_projection.workspace_states(
           generation_id,workspace_id,target_root_revision,required_permission_version,pending_scope
         ) VALUES($1,$2,$3,3,'workspace')"#,
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .bind(initial_root)
    .execute(&pool)
    .await
    .unwrap();

    let first = claim_workspace(&pool, generation_id, &workspace_id)
      .await
      .unwrap()
      .unwrap();
    assert!(
      renew_workspace_lease(&pool, generation_id, &workspace_id, first.fence)
        .await
        .unwrap()
    );
    sqlx::query(
      "UPDATE search_projection.workspace_states SET lease_expires_at=now()-interval '1 second' WHERE \
       generation_id=$1 AND workspace_id=$2",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
      !renew_workspace_lease(&pool, generation_id, &workspace_id, first.fence)
        .await
        .unwrap()
    );
    let checkpoint = first
      .progress
      .with_phase(WorkspacePhase::Documents {
        after_doc_id: Some("doc-7".to_string()),
      })
      .value();
    checkpoint_workspace(&pool, generation_id, &workspace_id, first.fence, checkpoint)
      .await
      .unwrap();
    sqlx::query(
      "UPDATE search_projection.workspace_states SET target_root_revision=target_root_revision+1, \
       required_permission_version=4 WHERE generation_id=$1 AND workspace_id=$2",
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();

    let second = claim_workspace(&pool, generation_id, &workspace_id)
      .await
      .unwrap()
      .unwrap();
    assert_eq!(second.progress.captured_root_revision, initial_root);
    assert_eq!(second.progress.captured_permission_version, 3);
    sqlx::query(
      r#"INSERT INTO search_projection.document_states(
           generation_id,workspace_id,doc_id,target_source_version,target_source_exists
         ) VALUES($1,$2,'pending-doc',1,true)"#,
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .execute(&pool)
    .await
    .unwrap();
    mark_workspace_failed(&pool, generation_id, &workspace_id, second.fence)
      .await
      .unwrap();
    let failed: (bool, Option<String>, Option<Value>, bool, String) = sqlx::query_as(
      r#"SELECT state.covered,state.last_error,state.progress,state.available_at='infinity'::timestamptz,
                generation.state
         FROM search_projection.workspace_states state
         JOIN search_projection.generations generation ON generation.id=state.generation_id
         WHERE state.generation_id=$1 AND state.workspace_id=$2"#,
    )
    .bind(generation_id)
    .bind(&workspace_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
      failed,
      (
        false,
        Some(WORKSPACE_RECONCILE_FAILED.to_string()),
        None,
        true,
        "building".to_string()
      )
    );

    let runtime = SearchRuntime::new(pool.clone(), config, crate::runtime::Deployment::Cloud).unwrap();
    runtime.embedded.prepare_generation(generation_id).await;
    assert_eq!(runtime.reconcile_pending(1).await.unwrap(), 0);
    assert_eq!(
      sqlx::query_scalar::<_, String>("SELECT state FROM search_projection.generations WHERE id=$1")
        .bind(generation_id)
        .fetch_one(&pool)
        .await
        .unwrap(),
      "active"
    );
    assert_eq!(runtime.status().await.unwrap()["metrics"]["pendingPublications"], 0);

    let pending_workspace = format!("!a-unmigrated-{generation_id}");
    let ready_workspace = format!("!b-migrated-{generation_id}");
    for id in [&pending_workspace, &ready_workspace] {
      sqlx::query("INSERT INTO workspaces(id) VALUES($1)")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
      sqlx::query("INSERT INTO search_projection.workspace_states(generation_id,workspace_id) VALUES($1,$2)")
        .bind(generation_id)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
      "INSERT INTO storage_reconciliation_checkpoints(kind,scope,status) \
       VALUES('workspace_doc_lifecycle',$1,'completed')",
    )
    .bind(&ready_workspace)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(runtime.reconcile_pending(1).await.unwrap(), 1);
    assert_eq!(runtime.reconcile_pending(1).await.unwrap(), 0);
    let coverage: Vec<(String, bool)> = sqlx::query_as(
      "SELECT workspace_id,covered FROM search_projection.workspace_states WHERE generation_id=$1 AND \
       workspace_id=ANY($2) ORDER BY workspace_id",
    )
    .bind(generation_id)
    .bind([pending_workspace.clone(), ready_workspace.clone()])
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
      coverage,
      vec![(pending_workspace.clone(), false), (ready_workspace.clone(), true)]
    );
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();
    for _ in 0..4 {
      runtime.reconcile_pending(1).await.unwrap();
    }
    assert!(
      sqlx::query_scalar::<_, bool>(
        "SELECT covered FROM search_projection.workspace_states WHERE generation_id=$1 AND workspace_id=$2"
      )
      .bind(generation_id)
      .bind(&pending_workspace)
      .fetch_one(&pool)
      .await
      .unwrap()
    );
    for id in [&pending_workspace, &ready_workspace] {
      sqlx::query("DELETE FROM storage_reconciliation_checkpoints WHERE scope=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
      sqlx::query("DELETE FROM workspaces WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    }

    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1")
      .bind(generation_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(&workspace_id)
      .execute(&pool)
      .await
      .unwrap();
    sqlx::query(
      "DELETE FROM storage_reconciliation_checkpoints WHERE kind='workspace_doc_lifecycle_activation' AND \
       scope='global'",
    )
    .execute(&pool)
    .await
    .unwrap();
  }
}

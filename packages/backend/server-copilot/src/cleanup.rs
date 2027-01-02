use std::time::Duration;

use chrono::{DateTime, Utc};
use server_db::WorkloadTier;
use sqlx::{Postgres, Transaction};

use std::sync::Arc;

use super::CopilotRuntime;
use server_types::DomainError;
use server_worker::WorkerSupervisor;

async fn try_acquire_cron_lock(tx: &mut Transaction<'_, Postgres>, job: &str) -> Result<bool, DomainError> {
  let key = format!("copilot-cron:{job}");
  sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
    .bind(&key)
    .fetch_one(&mut **tx)
    .await
    .map_err(|e| DomainError::Internal(format!("try acquire copilot cron lock {job}: {e}")))
}

impl CopilotRuntime {
  pub async fn reconcile_action_leases(
    &self,
    now: DateTime<Utc>,
    running_timeout: Duration,
    batch_limit: i64,
  ) -> Result<u64, DomainError> {
    let limit = batch_limit.clamp(1, 500);
    let stale_before = now - chrono::Duration::from_std(running_timeout).unwrap_or_else(|_| chrono::Duration::hours(1));
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::LongQuery)
      .await
      .map_err(|err| DomainError::Internal(format!("begin action lease cleanup: {err}")))?;
    if !try_acquire_cron_lock(tiered.tx_mut(), "reconcile_action_leases").await? {
      return Ok(0);
    }
    let stale_runs = sqlx::query(
      "WITH victims AS ( \
         SELECT id FROM ai_action_runs \
         WHERE status = 'running' AND updated_at < $1 \
         ORDER BY updated_at ASC LIMIT $2 \
       ) \
       UPDATE ai_action_runs AS r \
       SET status = 'failed', error_code = 'action_run_timed_out', updated_at = $3 \
       FROM victims \
       WHERE r.id = victims.id AND r.status = 'running'",
    )
    .bind(stale_before)
    .bind(limit)
    .bind(now)
    .execute(&mut **tiered.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("reclaim stale action runs: {e}")))?;

    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit action lease cleanup: {err}")))?;
    Ok(stale_runs.rows_affected())
  }

  /// Daily cycle: hard-deletes unused Copilot sessions and soft-deletes empty
  /// ones in bounded batches.
  pub async fn cleanup_empty_sessions(
    &self,
    now: DateTime<Utc>,
    empty_session_retention: Duration,
    batch_limit: i64,
  ) -> Result<DailyCleanupReport, DomainError> {
    let limit = batch_limit.clamp(1, 500);
    let session_cutoff =
      now - chrono::Duration::from_std(empty_session_retention).unwrap_or_else(|_| chrono::Duration::days(1));

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::LongQuery)
      .await
      .map_err(|e| DomainError::Internal(format!("begin daily copilot cleanup: {e}")))?;

    if !try_acquire_cron_lock(tiered.tx_mut(), "daily_cleanup").await? {
      return Ok(DailyCleanupReport::default());
    }

    let removed = sqlx::query(
      r#"WITH victims AS (
           SELECT s.id FROM ai_sessions_metadata s
           WHERE s."messageCost" = 0 AND s.deleted_at IS NULL AND s.updated_at < $1
             AND NOT EXISTS (SELECT 1 FROM ai_sessions_messages m WHERE m.session_id = s.id)
           ORDER BY s.updated_at ASC LIMIT $2 FOR UPDATE SKIP LOCKED
         )
         DELETE FROM ai_sessions_metadata AS s
         USING victims
         WHERE s.id = victims.id"#,
    )
    .bind(session_cutoff)
    .bind(limit)
    .execute(&mut **tiered.tx_mut())
    .await
    .map_err(|e| DomainError::Internal(format!("delete unused copilot sessions: {e}")))?
    .rows_affected();

    let remaining = (limit - removed as i64).max(0);
    let soft_deleted = if remaining > 0 {
      sqlx::query(
        "WITH victims AS ( \
           SELECT s.id FROM ai_sessions_metadata AS s \
           WHERE s.deleted_at IS NULL AND s.updated_at < $1 \
             AND NOT EXISTS (SELECT 1 FROM ai_sessions_messages AS m WHERE m.session_id = s.id) \
           ORDER BY s.updated_at ASC LIMIT $2 FOR UPDATE SKIP LOCKED \
         ) \
         UPDATE ai_sessions_metadata AS target \
         SET deleted_at = $3, pinned = false \
         FROM victims \
         WHERE target.id = victims.id AND target.deleted_at IS NULL",
      )
      .bind(session_cutoff)
      .bind(remaining)
      .bind(now)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|e| DomainError::Internal(format!("soft-delete empty copilot sessions: {e}")))?
      .rows_affected()
    } else {
      0
    };

    tiered
      .commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit daily copilot cleanup: {e}")))?;

    Ok(DailyCleanupReport {
      removed_unused_sessions: removed,
      soft_deleted_empty_sessions: soft_deleted,
    })
  }
}

#[derive(Clone, Debug, Default)]
pub struct DailyCleanupReport {
  pub removed_unused_sessions: u64,
  pub soft_deleted_empty_sessions: u64,
}

pub async fn spawn_copilot_cleanup(supervisor: &WorkerSupervisor, runtime: Arc<CopilotRuntime>) {
  supervisor
    .spawn(move |shutdown| async move {
      let minute = Duration::from_secs(60);
      let day = Duration::from_secs(86_400);
      let mut actions = tokio::time::interval_at(tokio::time::Instant::now() + minute, minute);
      let mut sessions = tokio::time::interval_at(tokio::time::Instant::now() + day, day);
      actions.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
      sessions.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
      loop {
        tokio::select! {
          _ = shutdown.cancelled() => break,
          _ = actions.tick() => {
            if let Err(err) = runtime.reconcile_action_leases(Utc::now(), Duration::from_secs(3600), 200).await {
              tracing::warn!(error = %err, "Copilot action lease cleanup failed");
            }
          }
          _ = sessions.tick() => {
            if let Err(err) = runtime.cleanup_empty_sessions(Utc::now(), day, 200).await {
              tracing::warn!(error = %err, "Copilot session cleanup failed");
            }
          }
        }
      }
    })
    .await;
}

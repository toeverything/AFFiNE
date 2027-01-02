//! Storage and activity overview of one self-hosted server.

use chrono::{DateTime, Duration, SubsecRound as _, Timelike as _, Utc};
use server_db::{ServerDb, WorkloadTier};
use server_spi::cloud_admin::{AdminDashboardData, AdminDashboardMinutePoint, AdminDashboardQuery};
use server_spi::doc_analytics::{AdminTimeBucket, AdminTimeWindow};
use server_types::DomainError;

const DEFAULT_SYNC_HISTORY_HOURS: i32 = 48;
const DEFAULT_STORAGE_HISTORY_DAYS: i32 = 30;
const DEFAULT_SHARED_LINK_WINDOW_DAYS: i32 = 28;
const DEFAULT_COPILOT_WINDOW_DAYS: i32 = 7;

/// Reads the current storage totals and the sync activity. Optional extension
/// statistics stay zero or empty when no provider is registered.
pub async fn load_instance_overview(
  db: &ServerDb,
  query: &AdminDashboardQuery,
) -> Result<AdminDashboardData, DomainError> {
  let internal = |err: sqlx::Error| DomainError::Internal(format!("load instance overview: {err}"));
  let mut conn = db
    .acquire_tiered(WorkloadTier::LongQuery)
    .await
    .map_err(|err| DomainError::Unavailable(format!("acquire instance overview: {err}")))?;
  let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
    .fetch_one(&mut *conn)
    .await
    .map_err(internal)?;
  let sync_requested = query.sync_history_hours.unwrap_or(DEFAULT_SYNC_HISTORY_HOURS);
  let sync_hours = sync_requested.clamp(1, 72);
  let sync_to = now.with_second(0).unwrap_or(now).trunc_subsecs(0);
  let sync_from = sync_to - Duration::hours(i64::from(sync_hours));
  let samples: Vec<(DateTime<Utc>, i32)> = sqlx::query_as(
    "SELECT minute_ts, active_users FROM sync_active_users_minutely \
     WHERE minute_ts BETWEEN $1 AND $2 ORDER BY minute_ts",
  )
  .bind(sync_from)
  .bind(sync_to)
  .fetch_all(&mut *conn)
  .await
  .map_err(internal)?;
  let (workspace_storage_bytes, blob_storage_bytes): (i64, i64) = sqlx::query_as(
    "SELECT (SELECT COALESCE(SUM(COALESCE(size, octet_length(blob))), 0) FROM snapshots)::bigint, \
            (SELECT COALESCE(SUM(size), 0) FROM blobs WHERE deleted_at IS NULL AND status = 'completed')::bigint",
  )
  .fetch_one(&mut *conn)
  .await
  .map_err(internal)?;

  let day_window = |requested: Option<i32>, default: i32| {
    let requested_size = requested.unwrap_or(default);
    let effective_size = requested_size.clamp(1, 90);
    AdminTimeWindow {
      from: now - Duration::days(i64::from(effective_size)),
      to: now,
      timezone: "UTC".to_owned(),
      bucket: AdminTimeBucket::Day,
      requested_size,
      effective_size,
    }
  };
  Ok(AdminDashboardData {
    sync_active_users: samples.last().map_or(0, |&(_, active_users)| active_users),
    sync_active_users_timeline: samples
      .into_iter()
      .map(|(minute, active_users)| AdminDashboardMinutePoint { minute, active_users })
      .collect(),
    sync_window: AdminTimeWindow {
      from: sync_from,
      to: sync_to,
      timezone: "UTC".to_owned(),
      bucket: AdminTimeBucket::Minute,
      requested_size: sync_requested,
      effective_size: sync_hours,
    },
    copilot_conversations: 0,
    copilot_window: day_window(query.copilot_window_days, DEFAULT_COPILOT_WINDOW_DAYS),
    workspace_storage_bytes,
    blob_storage_bytes,
    workspace_storage_history: Vec::new(),
    blob_storage_history: Vec::new(),
    storage_window: day_window(query.storage_history_days, DEFAULT_STORAGE_HISTORY_DAYS),
    top_shared_links: Vec::new(),
    top_shared_links_window: day_window(query.shared_link_window_days, DEFAULT_SHARED_LINK_WINDOW_DAYS),
    generated_at: now,
  })
}

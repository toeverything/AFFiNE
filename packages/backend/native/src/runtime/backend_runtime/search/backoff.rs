use std::sync::{
  Arc,
  atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering},
};

use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use super::{SCHEMA_FINGERPRINT, config_hash};
use crate::runtime::{RuntimeError, RuntimeResult, SearchRuntimeConfig};

pub(super) const PURPOSE: &str = "search_generation_backoff";
pub(super) const CANDIDATE_HEARTBEAT_PURPOSE: &str = "search_candidate_heartbeat";
pub(super) const PROBE_LEASE_MS: i64 = 60_000;
const DAY_MS: i64 = 86_400_000;

pub(super) trait SearchClock: Send + Sync {
  fn now_ms(&self) -> i64;
}

pub(super) struct SearchBackoffPolicy {
  pub(super) base_ms: i64,
  pub(super) max_ms: i64,
  pub(super) jitter: f64,
}

impl Default for SearchBackoffPolicy {
  fn default() -> Self {
    Self {
      base_ms: 5_000,
      max_ms: 300_000,
      jitter: 0.2,
    }
  }
}

impl SearchBackoffPolicy {
  fn delay_ms(&self, attempts: u32) -> i64 {
    let exponent = attempts.saturating_sub(1).min(30);
    let nominal = (self.base_ms * (1_i64 << exponent)).min(self.max_ms);
    let jitter = 1.0 + self.jitter * (2.0 * rand::random::<f64>() - 1.0);
    ((nominal as f64 * jitter) as i64).min(self.max_ms)
  }
}

pub(super) struct SearchBackoff {
  token_hash: String,
  clock: Option<Arc<dyn SearchClock>>,
  policy: SearchBackoffPolicy,
  shared: AtomicBool,
  next_retry_at_ms: AtomicI64,
  local_attempts: AtomicU32,
}

pub(super) enum Attempt {
  Parallel,
  Exclusive {
    guard: ProbeOwnerGuard,
    failures: u32,
    failed_op: Option<String>,
  },
  Local(u32),
}

impl Attempt {
  pub(super) fn guard(&self) -> Option<&ProbeOwnerGuard> {
    match self {
      Self::Exclusive { guard, .. } => Some(guard),
      _ => None,
    }
  }

  pub(super) fn checks_pending_writes(&self) -> bool {
    matches!(self, Self::Exclusive {failed_op: Some(op), ..} if op == "write")
  }
}

pub(super) struct ProbeOwnerGuard {
  token_hash: String,
  lease: String,
  clock: Option<Arc<dyn SearchClock>>,
}

impl ProbeOwnerGuard {
  pub(super) async fn owns(&self, conn: &mut sqlx::PgConnection) -> RuntimeResult<bool> {
    let matched = sqlx::query_scalar::<_, i32>(
      r#"SELECT 1 FROM public.runtime_states WHERE purpose=$1 AND token_hash=$2
           AND payload->>'probe_owner'=$3
           AND (payload->>'probe_lease_until_ms')::bigint > COALESCE($4,(EXTRACT(EPOCH FROM now())*1000)::bigint)
         FOR SHARE"#,
    )
    .bind(PURPOSE)
    .bind(&self.token_hash)
    .bind(&self.lease)
    .bind(self.clock.as_ref().map(|clock| clock.now_ms()))
    .fetch_optional(conn)
    .await
    .map_err(|error| RuntimeError::database("check search provider probe owner", error))?;
    Ok(matched.is_some())
  }
}

#[derive(Clone, Copy)]
pub(super) enum FailedOp {
  Provision,
  Write,
  Sweep,
}

impl FailedOp {
  fn as_str(self) -> &'static str {
    match self {
      Self::Provision => "provision",
      Self::Write => "write",
      Self::Sweep => "sweep",
    }
  }
}

pub(super) struct ReconcileOutcome {
  pub(super) reconciled: usize,
  pub(super) has_pending_workspaces: bool,
}

pub(super) struct ReconcileFailure {
  pub(super) error: RuntimeError,
  op: FailedOp,
}

impl ReconcileFailure {
  pub(super) fn new(error: RuntimeError, op: FailedOp) -> Self {
    Self { error, op }
  }
}

impl From<RuntimeError> for ReconcileFailure {
  fn from(error: RuntimeError) -> Self {
    Self::new(error, FailedOp::Provision)
  }
}

pub(super) fn backoff_token(provider: &str, hash: &[u8], schema_version: i32) -> String {
  let mut digest = Sha256::new();
  digest.update(provider.as_bytes());
  digest.update([0]);
  digest.update(hash);
  digest.update(schema_version.to_le_bytes());
  hex::encode(digest.finalize())
}

pub(super) async fn shared_backoff_table<'e>(conn: impl sqlx::PgExecutor<'e>) -> RuntimeResult<bool> {
  sqlx::query_scalar("SELECT to_regclass('public.runtime_states') IS NOT NULL")
    .fetch_one(conn)
    .await
    .map_err(|error| RuntimeError::database("check search provider backoff table", error))
}

pub(super) async fn refresh_candidate_heartbeat(
  conn: &mut sqlx::PgConnection,
  id: Uuid,
  now_override: Option<i64>,
) -> RuntimeResult<()> {
  if shared_backoff_table(&mut *conn).await? {
    sqlx::query(
      r#"INSERT INTO public.runtime_states(purpose,token_hash,expires_at,payload)
         SELECT $2,id::text,to_timestamp((now_ms+$4)/1000.0),jsonb_build_object('active_until_ms',now_ms+90000)
         FROM (SELECT id FROM search_projection.generations WHERE id=$1 AND state='building' FOR NO KEY UPDATE) candidate
         CROSS JOIN (SELECT COALESCE($3,(EXTRACT(EPOCH FROM now())*1000)::bigint) AS now_ms) clock
         ON CONFLICT(purpose,token_hash) DO UPDATE
         SET payload=EXCLUDED.payload,expires_at=EXCLUDED.expires_at,updated_at=now()"#,
    )
    .bind(id)
    .bind(CANDIDATE_HEARTBEAT_PURPOSE)
    .bind(now_override)
    .bind(DAY_MS)
    .execute(conn)
    .await
    .map_err(|error| RuntimeError::database("refresh search candidate heartbeat", error))?;
  }
  Ok(())
}

pub(super) async fn remove_candidate_heartbeat(conn: &mut sqlx::PgConnection, id: Uuid) -> RuntimeResult<()> {
  if shared_backoff_table(&mut *conn).await? {
    sqlx::query("DELETE FROM public.runtime_states WHERE purpose=$1 AND token_hash=$2")
      .bind(CANDIDATE_HEARTBEAT_PURPOSE)
      .bind(id.to_string())
      .execute(conn)
      .await
      .map_err(|error| RuntimeError::database("remove search candidate heartbeat", error))?;
  }
  Ok(())
}

impl SearchBackoff {
  pub(super) fn new(config: &SearchRuntimeConfig) -> Self {
    Self::with_policy(config, None, SearchBackoffPolicy::default())
  }

  pub(super) fn with_policy(
    config: &SearchRuntimeConfig,
    clock: Option<Arc<dyn SearchClock>>,
    policy: SearchBackoffPolicy,
  ) -> Self {
    Self {
      token_hash: backoff_token(&config.provider, &config_hash(config), SCHEMA_FINGERPRINT),
      clock,
      policy,
      shared: AtomicBool::new(false),
      next_retry_at_ms: AtomicI64::new(0),
      local_attempts: AtomicU32::new(0),
    }
  }

  pub(super) fn now_override_ms(&self) -> Option<i64> {
    self.clock.as_ref().map(|clock| clock.now_ms())
  }

  pub(super) async fn now_ms(&self, pool: &PgPool) -> RuntimeResult<i64> {
    if let Some(now) = self.now_override_ms() {
      return Ok(now);
    }
    sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now())*1000)::bigint")
      .fetch_one(pool)
      .await
      .map_err(|error| RuntimeError::database("read search backoff clock", error))
  }

  pub(super) async fn enter(&self, pool: &PgPool, config: &SearchRuntimeConfig) -> RuntimeResult<Option<Attempt>> {
    let now_override = self.now_override_ms();
    if now_override.is_some_and(|now| self.next_retry_at_ms.load(Ordering::Relaxed) > now) {
      return Ok(None);
    }
    if !self.has_shared_table(pool).await? {
      let now = self.now_ms(pool).await?;
      return Ok(
        (self.next_retry_at_ms.load(Ordering::Relaxed) <= now)
          .then(|| Attempt::Local(self.local_attempts.load(Ordering::Relaxed))),
      );
    }
    let (now, retry_at, probe_until, has_state, provisioned): (i64, i64, i64, bool, bool) = sqlx::query_as(
      r#"SELECT COALESCE($3,(EXTRACT(EPOCH FROM now())*1000)::bigint),
                COALESCE((state.payload->>'next_retry_at_ms')::bigint,0),
                COALESCE((state.payload->>'probe_lease_until_ms')::bigint,0),
                state.token_hash IS NOT NULL,
                EXISTS (SELECT 1 FROM search_projection.generations
                         WHERE provider=$4 AND config_hash=$5 AND schema_version=$6
                           AND (state='active' OR (state='building' AND scan_high_water_sid IS NOT NULL)))
         FROM (SELECT 1) tick LEFT JOIN public.runtime_states state
           ON state.purpose=$1 AND state.token_hash=$2"#,
    )
    .bind(PURPOSE)
    .bind(&self.token_hash)
    .bind(now_override)
    .bind(&config.provider)
    .bind(config_hash(config))
    .bind(SCHEMA_FINGERPRINT)
    .fetch_one(pool)
    .await
    .map_err(|error| RuntimeError::database("check search provider backoff", error))?;
    if !has_state && provisioned {
      return Ok(Some(Attempt::Parallel));
    }
    if retry_at > now || probe_until > now {
      if retry_at > now {
        self.next_retry_at_ms.store(retry_at, Ordering::Relaxed);
      }
      return Ok(None);
    }
    let lease = Uuid::new_v4().to_string();
    let claimed = sqlx::query_as::<_, (i32, Option<String>)>(
      r#"INSERT INTO public.runtime_states(purpose,token_hash,payload,expires_at)
         VALUES($1,$2,$3,to_timestamp($4::bigint / 1000.0))
         ON CONFLICT (purpose,token_hash) DO UPDATE
         SET payload=runtime_states.payload || EXCLUDED.payload,expires_at=EXCLUDED.expires_at
         WHERE COALESCE((runtime_states.payload->>'next_retry_at_ms')::bigint,0) <= $5
           AND COALESCE((runtime_states.payload->>'probe_lease_until_ms')::bigint,0) <= $5
         RETURNING attempts,payload->>'failed_op'"#,
    )
    .bind(PURPOSE)
    .bind(&self.token_hash)
    .bind(json!({"probe_lease_until_ms":now + PROBE_LEASE_MS,"probe_owner":lease}))
    .bind(now + DAY_MS)
    .bind(now)
    .fetch_optional(pool)
    .await
    .map_err(|error| RuntimeError::database("claim search provider probe", error))?;
    Ok(claimed.map(|(failures, failed_op)| Attempt::Exclusive {
      guard: ProbeOwnerGuard {
        token_hash: self.token_hash.clone(),
        lease,
        clock: self.clock.clone(),
      },
      failures: failures as u32,
      failed_op,
    }))
  }

  pub(super) async fn finish(
    &self,
    pool: &PgPool,
    attempt: Attempt,
    result: &Result<ReconcileOutcome, ReconcileFailure>,
  ) -> RuntimeResult<()> {
    let unavailable = match result {
      Err(failure) if matches!(failure.error, RuntimeError::SearchProviderUnavailable) => Some(failure.op),
      _ => None,
    };
    let permanent = matches!(result, Err(failure) if
      matches!(failure.error, RuntimeError::SearchGenerationInvalid(_) | RuntimeError::SearchIndexFailed(_)));
    match attempt {
      Attempt::Parallel => {
        if let Some(op) = unavailable {
          self.record_parallel_failure(pool, op).await?;
        } else if self.next_retry_at_ms.load(Ordering::Relaxed) != 0
          && self.next_retry_at_ms.load(Ordering::Relaxed) <= self.now_ms(pool).await?
        {
          self.reset_local();
        }
      }
      Attempt::Local(failures) => {
        if unavailable.is_some() {
          let failures = failures.saturating_add(1);
          self.local_attempts.store(failures, Ordering::Relaxed);
          self.next_retry_at_ms.store(
            self.now_ms(pool).await? + self.policy.delay_ms(failures),
            Ordering::Relaxed,
          );
        } else if result.is_ok() || permanent {
          self.reset_local();
        }
      }
      Attempt::Exclusive {
        guard,
        failures,
        failed_op,
      } => {
        if let Some(op) = unavailable {
          let op = if failed_op.as_deref() == Some("write") && matches!(op, FailedOp::Sweep) {
            FailedOp::Write
          } else {
            op
          };
          let now = self.now_ms(pool).await?;
          let failures = failures.saturating_add(1).min(i32::MAX as u32);
          let delay = self.policy.delay_ms(failures);
          let retry_at = now + delay;
          let updated = sqlx::query(
            r#"UPDATE public.runtime_states SET attempts=$4,payload=$5,
                      expires_at=to_timestamp($6::bigint / 1000.0),updated_at=now()
               WHERE purpose=$1 AND token_hash=$2 AND payload->>'probe_owner'=$3
                 AND (payload->>'probe_lease_until_ms')::bigint > $7"#,
          )
          .bind(PURPOSE)
          .bind(&self.token_hash)
          .bind(&guard.lease)
          .bind(failures as i32)
          .bind(failure_payload(op, retry_at))
          .bind(now + (delay * 4).max(DAY_MS))
          .bind(now)
          .execute(pool)
          .await
          .map_err(|error| RuntimeError::database("record search provider backoff", error))?;
          if updated.rows_affected() > 0 {
            self.next_retry_at_ms.store(retry_at, Ordering::Relaxed);
          }
        } else {
          let untested_write = failed_op.as_deref() == Some("write")
            && result
              .as_ref()
              .is_ok_and(|outcome| outcome.reconciled == 0 && outcome.has_pending_workspaces);
          let clear = permanent || failures == 0 || (result.is_ok() && !untested_write);
          let sql = if clear {
            "DELETE FROM public.runtime_states WHERE purpose=$1 AND token_hash=$2 AND payload->>'probe_owner'=$3              AND (payload->>'probe_lease_until_ms')::bigint > COALESCE($4,(EXTRACT(EPOCH FROM now())*1000)::bigint)"
          } else {
            "UPDATE public.runtime_states SET payload=payload - 'probe_lease_until_ms' - 'probe_owner'              \
             WHERE purpose=$1 AND token_hash=$2 AND payload->>'probe_owner'=$3                AND \
             (payload->>'probe_lease_until_ms')::bigint > COALESCE($4,(EXTRACT(EPOCH FROM now())*1000)::bigint)"
          };
          let updated = sqlx::query(sql)
            .bind(PURPOSE)
            .bind(&self.token_hash)
            .bind(&guard.lease)
            .bind(self.now_override_ms())
            .execute(pool)
            .await
            .map_err(|error| RuntimeError::database("finish search provider probe", error))?;
          if clear && updated.rows_affected() > 0 {
            self.reset_local();
          }
        }
      }
    }
    Ok(())
  }

  async fn record_parallel_failure(&self, pool: &PgPool, op: FailedOp) -> RuntimeResult<()> {
    let now = self.now_ms(pool).await?;
    let delay = self.policy.delay_ms(1);
    let retry_at = sqlx::query_scalar::<_, i64>(
      r#"INSERT INTO public.runtime_states(purpose,token_hash,attempts,payload,expires_at)
         VALUES($1,$2,1,$3,to_timestamp($4::bigint / 1000.0))
         ON CONFLICT (purpose,token_hash) DO UPDATE
         SET attempts=LEAST(runtime_states.attempts::bigint+1,2147483647)::int,
             payload=jsonb_set(EXCLUDED.payload,'{next_retry_at_ms}',
               to_jsonb($5 + LEAST($6::bigint * (1::bigint << LEAST(runtime_states.attempts,30)), $7::bigint))),
             expires_at=EXCLUDED.expires_at,updated_at=now()
         WHERE COALESCE((runtime_states.payload->>'next_retry_at_ms')::bigint,0) <= $5
           AND COALESCE((runtime_states.payload->>'probe_lease_until_ms')::bigint,0) <= $5
         RETURNING (payload->>'next_retry_at_ms')::bigint"#,
    )
    .bind(PURPOSE)
    .bind(&self.token_hash)
    .bind(failure_payload(op, now + delay))
    .bind(now + DAY_MS)
    .bind(now)
    .bind(delay)
    .bind(self.policy.max_ms)
    .fetch_optional(pool)
    .await
    .map_err(|error| RuntimeError::database("record parallel search provider backoff", error))?;
    if let Some(retry_at) = retry_at {
      self.next_retry_at_ms.store(retry_at, Ordering::Relaxed);
    }
    Ok(())
  }

  fn reset_local(&self) {
    self.next_retry_at_ms.store(0, Ordering::Relaxed);
    self.local_attempts.store(0, Ordering::Relaxed);
  }

  async fn has_shared_table(&self, pool: &PgPool) -> RuntimeResult<bool> {
    if self.shared.load(Ordering::Relaxed) {
      return Ok(true);
    }
    let exists = shared_backoff_table(pool).await?;
    if exists {
      self.shared.store(true, Ordering::Relaxed);
    }
    Ok(exists)
  }

  pub(super) async fn retrying(&self, pool: &PgPool) -> RuntimeResult<bool> {
    if !self.has_shared_table(pool).await? {
      return Ok(self.local_attempts.load(Ordering::Relaxed) > 0);
    }
    sqlx::query_scalar(
      "SELECT EXISTS(SELECT 1 FROM public.runtime_states WHERE purpose=$1 AND token_hash=$2 AND attempts>0)",
    )
    .bind(PURPOSE)
    .bind(&self.token_hash)
    .fetch_one(pool)
    .await
    .map_err(|error| RuntimeError::database("load search provider backoff", error))
  }
}

fn failure_payload(op: FailedOp, retry_at: i64) -> serde_json::Value {
  json!({
    "next_retry_at_ms": retry_at,
    "probe_lease_until_ms": 0,
    "failed_op": op.as_str(),
    "last_error": RuntimeError::SearchProviderUnavailable.to_string(),
  })
}

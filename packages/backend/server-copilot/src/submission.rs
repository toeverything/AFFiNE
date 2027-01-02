use std::{
  collections::HashMap,
  sync::{Arc, Mutex},
  time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use server_db::WorkloadTier;
use server_spi::{CopilotScopeMode, CreateCopilotMessageSpiInput};
use uuid::Uuid;

use super::{
  CachedRedisConn, CopilotMessage, CopilotRuntime, TurnScope, message_from_row, params_has_local_workspace_references,
  validate_compat_message_bounds,
};
use server_types::DomainError;

const SUBMISSION_TTL_SECS: u64 = 86_400;
const MAX_PENDING_PER_USER: usize = 64;
const MAX_IN_MEMORY_SUBMISSIONS: usize = 4_096;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatSubmission {
  pub token: String,
  pub user_id: String,
  pub workspace_id: String,
  pub session_id: String,
  pub content: String,
  pub attachments: Vec<String>,
  pub params: Option<Value>,
  pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AcceptedSubmission {
  pub session_id: String,
  pub turn_id: String,
}

#[derive(Clone, Default)]
pub(super) struct CompatSubmissionStore {
  pending: Arc<Mutex<HashMap<String, (Instant, CompatSubmission)>>>,
  accepted: Arc<Mutex<HashMap<String, (Instant, AcceptedSubmission)>>>,
  redis_conn: CachedRedisConn,
}

fn prune_and_cap<V>(map: &mut HashMap<String, (Instant, V)>, now: Instant) {
  let ttl = Duration::from_secs(SUBMISSION_TTL_SECS);
  map.retain(|_, (ts, _)| now.saturating_duration_since(*ts) < ttl);
  while map.len() >= MAX_IN_MEMORY_SUBMISSIONS {
    if let Some(oldest) = map.iter().min_by_key(|(_, (ts, _))| *ts).map(|(k, _)| k.clone()) {
      map.remove(&oldest);
    } else {
      break;
    }
  }
}

impl CompatSubmissionStore {
  fn pending_key(user_id: &str, token: &str) -> String {
    format!("copilot:submission:{user_id}:{token}")
  }

  fn user_pending_set_key(user_id: &str) -> String {
    format!("copilot:submission:user:{user_id}")
  }

  fn accepted_key(user_id: &str, token: &str) -> String {
    format!("copilot:submission:{user_id}:{token}:accepted")
  }

  pub(super) async fn check_pending_quota(
    &self,
    redis: Option<&redis::Client>,
    user_id: &str,
  ) -> Result<(), DomainError> {
    if let Some(client) = redis {
      let mut conn = self.redis_conn.get(client).await?;
      let zkey = Self::user_pending_set_key(user_id);
      let cutoff = Utc::now().timestamp() - SUBMISSION_TTL_SECS as i64;
      let _: Result<i64, _> = redis::cmd("ZREMRANGEBYSCORE")
        .arg(&zkey)
        .arg("-inf")
        .arg(cutoff)
        .query_async(&mut conn)
        .await;
      let active: usize = redis::cmd("ZCARD").arg(&zkey).query_async(&mut conn).await.unwrap_or(0);
      if active >= MAX_PENDING_PER_USER {
        return Err(DomainError::RateLimited(
          "Too many pending copilot submissions".to_owned(),
        ));
      }
      return Ok(());
    }
    let mut map = self
      .pending
      .lock()
      .map_err(|_| DomainError::Internal("submission store poisoned".to_owned()))?;
    prune_and_cap(&mut map, Instant::now());
    if map.values().filter(|(_, s)| s.user_id == user_id).count() >= MAX_PENDING_PER_USER {
      return Err(DomainError::RateLimited(
        "Too many pending copilot submissions".to_owned(),
      ));
    }
    Ok(())
  }

  pub(super) async fn save_pending(
    &self,
    redis: Option<&redis::Client>,
    sub: &CompatSubmission,
  ) -> Result<(), DomainError> {
    let key = Self::pending_key(&sub.user_id, &sub.token);
    if let Some(client) = redis {
      self.check_pending_quota(Some(client), &sub.user_id).await?;
      let mut conn = self.redis_conn.get(client).await?;
      let zkey = Self::user_pending_set_key(&sub.user_id);
      let now_secs = Utc::now().timestamp();
      let raw = serde_json::to_string(sub)
        .map_err(|err| DomainError::Internal(format!("serialize compat submission: {err}")))?;
      if let Err(err) = redis::cmd("SET")
        .arg(&key)
        .arg(&raw)
        .arg("EX")
        .arg(SUBMISSION_TTL_SECS)
        .query_async::<()>(&mut conn)
        .await
      {
        self.redis_conn.reset().await;
        return Err(DomainError::Unavailable(format!(
          "save compat submission in redis: {err}"
        )));
      }
      let _: Result<i64, _> = redis::cmd("ZADD")
        .arg(&zkey)
        .arg(now_secs)
        .arg(&sub.token)
        .query_async(&mut conn)
        .await;
      let _: Result<i64, _> = redis::cmd("EXPIRE")
        .arg(&zkey)
        .arg(SUBMISSION_TTL_SECS)
        .query_async(&mut conn)
        .await;
      return Ok(());
    }
    let mut map = self
      .pending
      .lock()
      .map_err(|_| DomainError::Internal("submission store poisoned".to_owned()))?;
    let now = Instant::now();
    prune_and_cap(&mut map, now);
    if map.values().filter(|(_, s)| s.user_id == sub.user_id).count() >= MAX_PENDING_PER_USER {
      return Err(DomainError::RateLimited(
        "Too many pending copilot submissions".to_owned(),
      ));
    }
    map.insert(key, (now, sub.clone()));
    Ok(())
  }

  pub(super) async fn load_pending(
    &self,
    redis: Option<&redis::Client>,
    user_id: &str,
    token: &str,
  ) -> Result<Option<CompatSubmission>, DomainError> {
    let key = Self::pending_key(user_id, token);
    if let Some(client) = redis {
      let mut conn = self.redis_conn.get(client).await?;
      let raw: Option<String> = match redis::cmd("GET").arg(&key).query_async(&mut conn).await {
        Ok(v) => v,
        Err(err) => {
          self.redis_conn.reset().await;
          return Err(DomainError::Unavailable(format!(
            "load compat submission from redis: {err}"
          )));
        }
      };
      return match raw {
        Some(s) => serde_json::from_str(&s)
          .map(Some)
          .map_err(|err| DomainError::Internal(format!("parse compat submission: {err}"))),
        None => Ok(None),
      };
    }
    let mut map = self
      .pending
      .lock()
      .map_err(|_| DomainError::Internal("submission store poisoned".to_owned()))?;
    let now = Instant::now();
    prune_and_cap(&mut map, now);
    Ok(map.get(&key).map(|(_, s)| s.clone()))
  }

  pub(super) async fn load_accepted(
    &self,
    redis: Option<&redis::Client>,
    user_id: &str,
    token: &str,
  ) -> Result<Option<AcceptedSubmission>, DomainError> {
    let key = Self::accepted_key(user_id, token);
    if let Some(client) = redis {
      let mut conn = self.redis_conn.get(client).await?;
      let raw: Option<String> = match redis::cmd("GET").arg(&key).query_async(&mut conn).await {
        Ok(v) => v,
        Err(err) => {
          self.redis_conn.reset().await;
          return Err(DomainError::Unavailable(format!(
            "load accepted submission from redis: {err}"
          )));
        }
      };
      return match raw {
        Some(s) => serde_json::from_str(&s)
          .map(Some)
          .map_err(|err| DomainError::Internal(format!("parse accepted submission: {err}"))),
        None => Ok(None),
      };
    }
    let mut map = self
      .accepted
      .lock()
      .map_err(|_| DomainError::Internal("submission store poisoned".to_owned()))?;
    let now = Instant::now();
    prune_and_cap(&mut map, now);
    Ok(map.get(&key).map(|(_, a)| a.clone()))
  }

  pub(super) async fn mark_accepted(
    &self,
    redis: Option<&redis::Client>,
    user_id: &str,
    token: &str,
    accepted: &AcceptedSubmission,
  ) -> Result<(), DomainError> {
    let pkey = Self::pending_key(user_id, token);
    let akey = Self::accepted_key(user_id, token);
    if let Some(client) = redis {
      let mut conn = self.redis_conn.get(client).await?;
      let raw = serde_json::to_string(accepted)
        .map_err(|err| DomainError::Internal(format!("serialize accepted submission: {err}")))?;
      if let Err(err) = redis::cmd("SET")
        .arg(&akey)
        .arg(&raw)
        .arg("EX")
        .arg(SUBMISSION_TTL_SECS)
        .query_async::<()>(&mut conn)
        .await
      {
        self.redis_conn.reset().await;
        return Err(DomainError::Unavailable(format!(
          "save accepted submission in redis: {err}"
        )));
      }
      let _: Result<i32, _> = redis::cmd("DEL").arg(&pkey).query_async(&mut conn).await;
      let _: Result<i64, _> = redis::cmd("ZREM")
        .arg(Self::user_pending_set_key(user_id))
        .arg(token)
        .query_async(&mut conn)
        .await;
      return Ok(());
    }
    let now = Instant::now();
    if let Ok(mut map) = self.pending.lock() {
      map.remove(&pkey);
    }
    let mut map = self
      .accepted
      .lock()
      .map_err(|_| DomainError::Internal("submission store poisoned".to_owned()))?;
    prune_and_cap(&mut map, now);
    map.insert(akey, (now, accepted.clone()));
    Ok(())
  }
}

impl CopilotRuntime {
  pub async fn create_compat_message(&self, input: CreateCopilotMessageSpiInput) -> Result<String, DomainError> {
    validate_compat_message_bounds(&input)?;
    let lock_key = format!("MutexLock:copilot:message:{}:{}", input.user_id, input.session_id);
    let lock = self.locks().acquire(self.redis(), lock_key).await?;
    let res = self.create_compat_message_locked(input).await;
    lock.release().await;
    res
  }

  async fn create_compat_message_locked(&self, input: CreateCopilotMessageSpiInput) -> Result<String, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin create copilot message check: {err}")))?;
    let row: Option<(String, Option<String>)> = sqlx::query_as(
      "SELECT workspace_id, doc_id FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(&input.session_id)
    .bind(&input.user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load session for create message: {err}")))?;
    let Some((workspace_id, doc_id)) = row else {
      return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
    };
    let action = if doc_id.is_some() {
      Some("Doc.Update")
    } else {
      Some("Workspace.Copilot")
    };
    let mode = self
      .validate_session_resource_in_tx(
        tiered.tx_mut(),
        &input.user_id,
        &workspace_id,
        doc_id.as_deref(),
        action,
        std::slice::from_ref(&input.session_id),
      )
      .await?;
    let _ = tiered.rollback().await;

    let has_attachments_or_refs = !input.attachments.is_empty()
      || !input.uploads.is_empty()
      || params_has_local_workspace_references(input.params.as_ref());
    if mode == CopilotScopeMode::Personal && has_attachments_or_refs {
      return Err(DomainError::Validation(
        "bad_request:Local workspaces don't support attachments or references.".to_owned(),
      ));
    }

    self
      .submissions()
      .check_pending_quota(self.redis(), &input.user_id)
      .await?;

    let mut attachments = input.attachments;
    for upload in input.uploads {
      let url = self
        .store_uploaded_message_file(&input.user_id, &workspace_id, &input.session_id, upload)
        .await?;
      attachments.push(url);
    }

    let token = Uuid::new_v4().to_string();
    let sub = CompatSubmission {
      token: token.clone(),
      user_id: input.user_id,
      workspace_id,
      session_id: input.session_id,
      content: input.content.unwrap_or_default().replace('\0', ""),
      attachments,
      params: input.params,
      created_at: Utc::now(),
    };
    self.submissions().save_pending(self.redis(), &sub).await?;
    Ok(token)
  }

  pub(super) async fn insert_compat_user_turn_in_tx(
    &self,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    sub: &CompatSubmission,
    scope: &TurnScope,
    is_legacy_action: bool,
  ) -> Result<CopilotMessage, DomainError> {
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tx)
      .await
      .map_err(|err| DomainError::Internal(format!("read clock for user turn: {err}")))?;
    let turn_id = Uuid::new_v4().to_string();
    let attachments_json = if sub.attachments.is_empty() {
      None
    } else {
      Some(json!(sub.attachments))
    };
    let row = sqlx::query(
      r#"INSERT INTO ai_sessions_messages
           (id, session_id, compat_submission_id, role, content, attachments, params, scope_snapshot, created_at, updated_at)
         VALUES ($1, $2, $3, 'user'::"AiPromptRole", $4, $5, $6, $7, $8, $8)
         RETURNING id, session_id, role::text AS role, content, attachments, params, scope_snapshot, created_at, updated_at"#,
    )
    .bind(&turn_id)
    .bind(&sub.session_id)
    .bind(&sub.token)
    .bind(&sub.content)
    .bind(attachments_json)
    .bind(&scope.params)
    .bind(&scope.snapshot)
    .bind(now)
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("insert compat user turn: {err}")))?;

    let cost_delta = if is_legacy_action { 0 } else { 1 };
    sqlx::query(
      r#"UPDATE ai_sessions_metadata SET updated_at = $2, "messageCost" = "messageCost" + $3, focus = $4 WHERE id = $1"#,
    )
    .bind(&sub.session_id)
    .bind(now)
    .bind(cost_delta)
    .bind(&scope.focus)
    .execute(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("update session messageCost: {err}")))?;
    message_from_row(&row)
  }

  pub(super) async fn mark_compat_submission_accepted(
    &self,
    sub: &CompatSubmission,
    turn_id: &str,
  ) -> Result<(), DomainError> {
    self
      .submissions()
      .mark_accepted(
        self.redis(),
        &sub.user_id,
        &sub.token,
        &AcceptedSubmission {
          session_id: sub.session_id.clone(),
          turn_id: turn_id.to_owned(),
        },
      )
      .await
  }
}

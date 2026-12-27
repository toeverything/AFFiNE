use std::{
  collections::HashSet,
  sync::{Arc, Mutex},
};

use chrono::Utc;
use server_db::WorkloadTier;
use server_domain::acl::load_workspace_docs_access_in;
use server_spi::CopilotScopeMode;
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use super::CopilotRuntime;
use server_types::DomainError;

const LOCK_TTL_MS: u64 = 30_000;
const RELEASE_LOCK_LUA: &str = r#"
if redis.call("GET", KEYS[1]) == ARGV[1] then
  return redis.call("DEL", KEYS[1])
else
  return 0
end
"#;

#[derive(Clone, Default)]
pub(super) struct CachedRedisConn {
  conn: Arc<tokio::sync::RwLock<Option<redis::aio::MultiplexedConnection>>>,
}

impl CachedRedisConn {
  pub(super) async fn get(&self, client: &redis::Client) -> Result<redis::aio::MultiplexedConnection, DomainError> {
    if let Some(conn) = self.conn.read().await.as_ref() {
      return Ok(conn.clone());
    }
    let mut guard = self.conn.write().await;
    if let Some(conn) = guard.as_ref() {
      return Ok(conn.clone());
    }
    let fresh = client
      .get_multiplexed_async_connection()
      .await
      .map_err(|err| DomainError::Unavailable(format!("copilot redis unavailable: {err}")))?;
    *guard = Some(fresh.clone());
    Ok(fresh)
  }

  pub(super) async fn reset(&self) {
    *self.conn.write().await = None;
  }
}

#[derive(Clone, Default)]
pub(super) struct CopilotLockManager {
  in_memory: Arc<Mutex<HashSet<String>>>,
  redis_conn: CachedRedisConn,
}

pub(super) struct CopilotLockGuard {
  key: String,
  token: String,
  redis: Option<redis::Client>,
  redis_conn: CachedRedisConn,
  in_memory: Arc<Mutex<HashSet<String>>>,
  released: bool,
}

impl CopilotLockGuard {
  pub(super) async fn release(mut self) {
    self.released = true;
    if let Ok(mut guard) = self.in_memory.lock() {
      guard.remove(&self.key);
    }
    if let Some(client) = self.redis.take()
      && let Ok(mut conn) = self.redis_conn.get(&client).await
    {
      let res: Result<i32, _> = redis::Script::new(RELEASE_LOCK_LUA)
        .key(&self.key)
        .arg(&self.token)
        .invoke_async(&mut conn)
        .await;
      if res.is_err() {
        self.redis_conn.reset().await;
      }
    }
  }
}

impl Drop for CopilotLockGuard {
  fn drop(&mut self) {
    if self.released {
      return;
    }
    if let Ok(mut guard) = self.in_memory.lock() {
      guard.remove(&self.key);
    }
    if let Some(client) = self.redis.take() {
      let key = self.key.clone();
      let token = self.token.clone();
      let redis_conn = self.redis_conn.clone();
      if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
          if let Ok(mut conn) = redis_conn.get(&client).await {
            let res: Result<i32, _> = redis::Script::new(RELEASE_LOCK_LUA)
              .key(&key)
              .arg(&token)
              .invoke_async(&mut conn)
              .await;
            if res.is_err() {
              redis_conn.reset().await;
            }
          }
        });
      }
    }
  }
}

impl CopilotLockManager {
  pub(super) async fn acquire(
    &self,
    redis: Option<&redis::Client>,
    key: String,
  ) -> Result<CopilotLockGuard, DomainError> {
    let token = Uuid::new_v4().to_string();
    if let Some(client) = redis {
      let mut conn = self.redis_conn.get(client).await?;
      let acquired: Option<String> = match redis::cmd("SET")
        .arg(&key)
        .arg(&token)
        .arg("NX")
        .arg("PX")
        .arg(LOCK_TTL_MS)
        .query_async(&mut conn)
        .await
      {
        Ok(v) => v,
        Err(err) => {
          self.redis_conn.reset().await;
          return Err(DomainError::Unavailable(format!("copilot lock redis failed: {err}")));
        }
      };
      if acquired.is_none() {
        return Err(DomainError::RateLimited("Server is busy".to_owned()));
      }
      return Ok(CopilotLockGuard {
        key,
        token,
        redis: Some(client.clone()),
        redis_conn: self.redis_conn.clone(),
        in_memory: Arc::clone(&self.in_memory),
        released: false,
      });
    }

    let mut guard = self
      .in_memory
      .lock()
      .map_err(|_| DomainError::Internal("copilot lock table poisoned".to_owned()))?;
    if !guard.insert(key.clone()) {
      return Err(DomainError::RateLimited("Server is busy".to_owned()));
    }
    Ok(CopilotLockGuard {
      key,
      token,
      redis: None,
      redis_conn: self.redis_conn.clone(),
      in_memory: Arc::clone(&self.in_memory),
      released: false,
    })
  }
}

pub(super) async fn lock_personal_scope(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  user_id: &str,
  personal: bool,
) -> Result<(), DomainError> {
  if !personal {
    return Ok(());
  }
  let lock_key = format!("copilot-personal:{workspace_id}");
  sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
    .bind(&lock_key)
    .execute(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("lock personal copilot scope: {err}")))?;

  let canonical: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = $1)")
    .bind(workspace_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("check canonical workspace: {err}")))?;
  if canonical {
    return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
  }

  let foreign: bool =
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM ai_sessions_metadata WHERE workspace_id = $1 AND user_id <> $2)")
      .bind(workspace_id)
      .bind(user_id)
      .fetch_one(&mut **tx)
      .await
      .map_err(|err| DomainError::Internal(format!("check foreign personal copilot sessions: {err}")))?;
  if foreign {
    return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
  }
  Ok(())
}

impl CopilotRuntime {
  async fn assert_canonical_workspace_access_in_tx(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    user_id: &str,
    doc_id: Option<&str>,
    action_override: Option<&str>,
  ) -> Result<(), DomainError> {
    let (user_active, enable_ai): (bool, bool) = sqlx::query_as(
      r#"SELECT
           EXISTS(SELECT 1 FROM users WHERE id = $1 AND disabled = false),
           COALESCE((SELECT enable_ai FROM workspaces WHERE id = $2), false)"#,
    )
    .bind(user_id)
    .bind(workspace_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("check canonical copilot flags: {err}")))?;

    if !user_active || !enable_ai {
      return Err(DomainError::Forbidden(format!("space_access_denied:{workspace_id}")));
    }

    let doc_ids: Vec<String> = doc_id.map(|d| vec![d.to_owned()]).unwrap_or_default();
    let snap =
      load_workspace_docs_access_in(tx, self.quota_gate(), workspace_id, Some(user_id), &doc_ids, Utc::now()).await?;

    if !snap.workspace_permissions.copilot {
      return Err(DomainError::Forbidden(format!("space_access_denied:{workspace_id}")));
    }

    if let Some(doc_id) = doc_id {
      let action = action_override.unwrap_or("Doc.Update");
      let allowed = snap.docs.get(doc_id).is_some_and(|entry| {
        !entry.deleted
          && if action == "Doc.Read" {
            entry.permissions.doc_read
          } else {
            entry.permissions.doc_update
          }
      });
      if !allowed {
        return Err(DomainError::Forbidden(format!(
          "doc_action_denied:{workspace_id}:{doc_id}:{action}"
        )));
      }
    }
    Ok(())
  }

  pub(super) async fn filter_accessible_doc_ids_in_tx(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    user_id: &str,
    doc_ids: &[String],
    require_update: bool,
  ) -> Result<HashSet<String>, DomainError> {
    if doc_ids.is_empty() {
      return Ok(HashSet::new());
    }
    let snap =
      load_workspace_docs_access_in(tx, self.quota_gate(), workspace_id, Some(user_id), doc_ids, Utc::now()).await?;
    Ok(
      snap
        .docs
        .into_iter()
        .filter(|(_, entry)| {
          !entry.deleted
            && if require_update {
              entry.permissions.doc_update
            } else {
              entry.permissions.doc_read
            }
        })
        .map(|(id, _)| id)
        .collect(),
    )
  }

  pub(super) async fn validate_workspace_collection_v2(
    &self,
    user_id: &str,
    workspace_id: &str,
    doc_id: Option<&str>,
    action_override: Option<&str>,
  ) -> Result<CopilotScopeMode, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin copilot scope check: {err}")))?;
    let mode = self
      .validate_workspace_collection_in_tx(tiered.tx_mut(), user_id, workspace_id, doc_id, action_override)
      .await?;
    let _ = tiered.rollback().await;
    Ok(mode)
  }

  pub(super) async fn validate_workspace_collection_in_tx(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    user_id: &str,
    workspace_id: &str,
    doc_id: Option<&str>,
    action_override: Option<&str>,
  ) -> Result<CopilotScopeMode, DomainError> {
    let canonical: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = $1)")
      .bind(workspace_id)
      .fetch_one(&mut **tx)
      .await
      .map_err(|err| DomainError::Internal(format!("check workspace mode: {err}")))?;
    if canonical {
      self
        .assert_canonical_workspace_access_in_tx(tx, workspace_id, user_id, doc_id, action_override)
        .await?;
      Ok(CopilotScopeMode::Canonical)
    } else {
      lock_personal_scope(tx, workspace_id, user_id, true).await?;
      Ok(CopilotScopeMode::Personal)
    }
  }

  pub(super) async fn validate_session_resource_in_tx(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    user_id: &str,
    workspace_id: &str,
    doc_id: Option<&str>,
    action_override: Option<&str>,
    session_ids: &[String],
  ) -> Result<CopilotScopeMode, DomainError> {
    let canonical: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id = $1)")
      .bind(workspace_id)
      .fetch_one(&mut **tx)
      .await
      .map_err(|err| DomainError::Internal(format!("check workspace mode: {err}")))?;
    if canonical {
      self
        .assert_canonical_workspace_access_in_tx(tx, workspace_id, user_id, doc_id, action_override)
        .await?;
      return Ok(CopilotScopeMode::Canonical);
    }

    lock_personal_scope(tx, workspace_id, user_id, true).await?;
    if !session_ids.is_empty() {
      let owned_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(DISTINCT id)::bigint FROM ai_sessions_metadata \
         WHERE workspace_id = $1 AND user_id = $2 AND deleted_at IS NULL AND id = ANY($3)",
      )
      .bind(workspace_id)
      .bind(user_id)
      .bind(session_ids)
      .fetch_one(&mut **tx)
      .await
      .map_err(|err| DomainError::Internal(format!("check personal session ownership: {err}")))?;
      let unique_req: HashSet<&str> = session_ids.iter().map(String::as_str).collect();
      if owned_count as usize != unique_req.len() {
        return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
      }
    }
    Ok(CopilotScopeMode::Personal)
  }
}

pub async fn assert_workspace_ai_access(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  user_id: &str,
) -> Result<(), DomainError> {
  let row = sqlx::query(
    r#"SELECT
         EXISTS(SELECT 1 FROM users WHERE id = $1 AND disabled = false) AS user_active,
         EXISTS(SELECT 1 FROM workspace_members WHERE workspace_id = $2 AND user_id = $1 AND state = 'active') AS is_member,
         EXISTS(SELECT 1 FROM workspaces WHERE id = $2 AND enable_ai = true) AS ai_enabled"#,
  )
  .bind(user_id)
  .bind(workspace_id)
  .fetch_one(&mut **tx)
  .await
  .map_err(|err| DomainError::Internal(format!("check workspace AI access: {err}")))?;

  let user_active: bool = row.get("user_active");
  let is_member: bool = row.get("is_member");
  let ai_enabled: bool = row.get("ai_enabled");
  if !user_active {
    return Err(DomainError::Forbidden(
      "user account is disabled or missing".to_string(),
    ));
  }
  if !is_member {
    return Err(DomainError::Forbidden(
      "caller is not an active member of this workspace".to_string(),
    ));
  }
  if !ai_enabled {
    return Err(DomainError::Forbidden(
      "AI features are disabled for this workspace".to_string(),
    ));
  }
  Ok(())
}

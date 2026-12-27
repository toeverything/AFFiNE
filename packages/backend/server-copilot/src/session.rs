use chrono::{DateTime, Utc};
use serde_json::Value;
use server_db::WorkloadTier;
use sqlx::Row;
use uuid::Uuid;

use super::{
  CopilotMessage, CopilotMessageRole, CopilotRuntime, CopilotSession, CreateSessionInput, ListSessionsFilter,
  assert_workspace_ai_access, message_from_row, session_from_row,
};
use server_types::DomainError;

impl CopilotRuntime {
  pub async fn create_session(&self, input: CreateSessionInput) -> Result<CopilotSession, DomainError> {
    if input.user_id.trim().is_empty() || input.workspace_id.trim().is_empty() || input.prompt_name.trim().is_empty() {
      return Err(DomainError::Validation(
        "user_id, workspace_id, and prompt_name must not be empty".to_string(),
      ));
    }
    if input.prompt_name.len() > 32 {
      return Err(DomainError::Validation("prompt_name exceeds 32 characters".to_string()));
    }
    let prompt_name = input.prompt_name.trim();
    self
      .lookup_prompt_meta(prompt_name)?
      .ok_or_else(|| DomainError::Validation("copilot_prompt_invalid".to_owned()))?;
    let user_id = input.user_id.trim();
    let workspace_id = input.workspace_id.trim();
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin create copilot session: {err}")))?;
    assert_workspace_ai_access(tiered.tx_mut(), workspace_id, user_id).await?;

    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let row = sqlx::query(
      r#"INSERT INTO ai_sessions_metadata
           (id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title, "messageCost", created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, NULL, $6, $7, 0, $8, $8)
         RETURNING id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title,
                   parent_session_id, "messageCost" AS message_cost, created_at, updated_at"#,
    )
    .bind(&id)
    .bind(user_id)
    .bind(workspace_id)
    .bind(input.doc_id.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    .bind(prompt_name)
    .bind(input.pinned)
    .bind(input.title.as_deref())
    .bind(now)
    .fetch_one(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("create copilot session: {err}")))?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit copilot session: {err}")))?;
    Ok(session_from_row(&row))
  }

  pub async fn get_session(&self, session_id: &str, user_id: &str) -> Result<CopilotSession, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin read copilot session: {err}")))?;
    let row = sqlx::query(
      r#"SELECT id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title,
                parent_session_id, "messageCost" AS message_cost, created_at, updated_at
         FROM ai_sessions_metadata
         WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL"#,
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("read copilot session: {err}")))?
    .ok_or_else(|| DomainError::NotFound("copilot session not found".to_string()))?;
    let session = session_from_row(&row);
    assert_workspace_ai_access(tiered.tx_mut(), &session.workspace_id, user_id).await?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit read copilot session: {err}")))?;
    Ok(session)
  }

  pub async fn fork_session(
    &self,
    parent_session_id: &str,
    user_id: &str,
    up_to_message_id: Option<&str>,
  ) -> Result<CopilotSession, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin copilot fork transaction: {err}")))?;
    let parent = sqlx::query(
      r#"SELECT id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title
         FROM ai_sessions_metadata
         WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL
         FOR SHARE"#,
    )
    .bind(parent_session_id)
    .bind(user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("read parent copilot session: {err}")))?
    .ok_or_else(|| DomainError::NotFound("parent copilot session not found".to_string()))?;

    let workspace_id: String = parent.get("workspace_id");
    assert_workspace_ai_access(tiered.tx_mut(), &workspace_id, user_id).await?;

    let messages = sqlx::query(
      r#"SELECT id, role::text AS role, content, attachments, params, scope_snapshot, created_at
         FROM ai_sessions_messages
         WHERE session_id = $1
         ORDER BY created_at ASC, id ASC"#,
    )
    .bind(parent_session_id)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("read parent copilot messages: {err}")))?;

    let mut to_copy = Vec::new();
    let mut found_cutoff = up_to_message_id.is_none();
    for msg in messages {
      let msg_id: String = msg.get("id");
      let msg_role: String = msg.get("role");
      to_copy.push(msg);
      if up_to_message_id == Some(msg_id.as_str()) {
        if msg_role != "assistant" {
          return Err(DomainError::Validation(
            "fork cutoff message must be an assistant message".to_string(),
          ));
        }
        found_cutoff = true;
        break;
      }
    }
    if !found_cutoff {
      return Err(DomainError::NotFound("fork cutoff message not found".to_string()));
    }
    if up_to_message_id.is_none() {
      while to_copy
        .last()
        .is_some_and(|m| m.get::<String, _>("role") != "assistant")
      {
        to_copy.pop();
      }
    }

    let new_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let forked = sqlx::query(
      r#"INSERT INTO ai_sessions_metadata
           (id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title, parent_session_id, "messageCost", created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, false, $7, $8, 0, $9, $9)
         RETURNING id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title,
                   parent_session_id, "messageCost" AS message_cost, created_at, updated_at"#,
    )
    .bind(&new_id)
    .bind(parent.get::<String, _>("user_id"))
    .bind(&workspace_id)
    .bind(parent.get::<Option<String>, _>("doc_id"))
    .bind(parent.get::<String, _>("prompt_name"))
    .bind(parent.get::<Option<String>, _>("prompt_action"))
    .bind(parent.get::<Option<String>, _>("title"))
    .bind(parent_session_id)
    .bind(now)
    .fetch_one(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("insert forked copilot session: {err}")))?;

    for msg in to_copy {
      let mut map = match msg.get::<Option<Value>, _>("params") {
        Some(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
      };
      map.insert("forked".to_string(), Value::Bool(true));
      sqlx::query(
        r#"INSERT INTO ai_sessions_messages
             (id, session_id, role, content, attachments, params, scope_snapshot, created_at, updated_at)
           VALUES ($1, $2, $3::"AiPromptRole", $4, $5, $6, $7, $8, $9)"#,
      )
      .bind(Uuid::new_v4().to_string())
      .bind(&new_id)
      .bind(msg.get::<String, _>("role"))
      .bind(msg.get::<String, _>("content"))
      .bind(msg.get::<Option<Value>, _>("attachments"))
      .bind(Some(Value::Object(map)))
      .bind(msg.get::<Option<Value>, _>("scope_snapshot"))
      .bind(msg.get::<DateTime<Utc>, _>("created_at"))
      .bind(now)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("copy forked copilot message: {err}")))?;
    }

    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit copilot fork: {err}")))?;
    Ok(session_from_row(&forked))
  }

  pub async fn append_message(
    &self,
    session_id: &str,
    user_id: &str,
    role: CopilotMessageRole,
    content: &str,
    attachments: Option<Value>,
    params: Option<Value>,
  ) -> Result<CopilotMessage, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin append copilot message: {err}")))?;
    let lock_key = format!("copilot-action-quota:{user_id}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
      .bind(&lock_key)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("lock copilot message quota: {err}")))?;
    let (workspace_id, prompt_action): (String, Option<String>) = sqlx::query_as(
      "SELECT workspace_id, prompt_action FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("check copilot session ownership: {err}")))?
    .ok_or_else(|| DomainError::NotFound("copilot session not found".to_string()))?;
    assert_workspace_ai_access(tiered.tx_mut(), &workspace_id, user_id).await?;
    let is_legacy_action = prompt_action.as_deref().is_some_and(|a| !a.is_empty());
    if role == CopilotMessageRole::User && is_legacy_action {
      let already_used: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM ai_usage_events WHERE session_id = $1)
           OR EXISTS(SELECT 1 FROM ai_sessions_messages WHERE session_id = $1 AND role = 'assistant'::"AiPromptRole")"#,
      )
      .bind(session_id)
      .fetch_one(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("check legacy action session reuse: {err}")))?;
      if already_used {
        return Err(DomainError::Conflict(
          "legacy prompt action session does not allow additional turns".to_string(),
        ));
      }
    }

    let id = Uuid::new_v4().to_string();
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("read copilot message clock: {err}")))?;
    let row = sqlx::query(
      r#"INSERT INTO ai_sessions_messages
           (id, session_id, role, content, attachments, params, created_at, updated_at)
         VALUES ($1, $2, $3::"AiPromptRole", $4, $5, $6, $7, $7)
         RETURNING id, session_id, role::text AS role, content, attachments, params, created_at, updated_at"#,
    )
    .bind(&id)
    .bind(session_id)
    .bind(role.as_str())
    .bind(content)
    .bind(attachments)
    .bind(params)
    .bind(now)
    .fetch_one(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("insert copilot message: {err}")))?;

    let mut cost_delta = 0;
    if role == CopilotMessageRole::User
      && !is_legacy_action
      && let Some(hook) = &self.hooks.quota
    {
      cost_delta = hook
        .record_submission(
          self,
          tiered.tx_mut(),
          super::RecordSubmission {
            workspace_id: &workspace_id,
            user_id,
            session_id,
            message_id: &id,
            now,
          },
        )
        .await?;
    }

    sqlx::query(r#"UPDATE ai_sessions_metadata SET updated_at = $2, "messageCost" = "messageCost" + $3 WHERE id = $1"#)
      .bind(session_id)
      .bind(now)
      .bind(cost_delta)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("touch copilot session: {err}")))?;

    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit copilot message: {err}")))?;
    message_from_row(&row)
  }

  pub async fn list_messages(&self, session_id: &str, user_id: &str) -> Result<Vec<CopilotMessage>, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin list copilot messages: {err}")))?;
    let workspace_id: String = sqlx::query_scalar(
      "SELECT workspace_id FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("check copilot session ownership: {err}")))?
    .ok_or_else(|| DomainError::NotFound("copilot session not found".to_string()))?;
    assert_workspace_ai_access(tiered.tx_mut(), &workspace_id, user_id).await?;
    let rows = sqlx::query(
      r#"SELECT id, session_id, role::text AS role, content, attachments, params, created_at, updated_at
         FROM ai_sessions_messages
         WHERE session_id = $1
         ORDER BY created_at ASC, id ASC"#,
    )
    .bind(session_id)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("list copilot messages: {err}")))?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit list copilot messages: {err}")))?;
    rows.iter().map(message_from_row).collect()
  }

  pub async fn list_sessions(&self, filter: &ListSessionsFilter) -> Result<Vec<CopilotSession>, DomainError> {
    if filter.offset < 0 {
      return Err(DomainError::Validation("offset must be non-negative".to_string()));
    }
    let limit = filter.limit.unwrap_or(20).clamp(1, 100);
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin list copilot sessions: {err}")))?;
    assert_workspace_ai_access(tiered.tx_mut(), &filter.workspace_id, &filter.user_id).await?;
    let rows = sqlx::query(
      r#"SELECT id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title,
                parent_session_id, "messageCost" AS message_cost, created_at, updated_at
         FROM ai_sessions_metadata
         WHERE user_id = $1 AND workspace_id = $2 AND deleted_at IS NULL
           AND ($3::text IS NULL OR doc_id = $3)
           AND ($4::bool IS NULL OR pinned = $4)
           AND ($5::bool OR prompt_action IS NULL OR prompt_action = '')
         ORDER BY updated_at DESC, id DESC
         OFFSET $6 LIMIT $7"#,
    )
    .bind(&filter.user_id)
    .bind(&filter.workspace_id)
    .bind(filter.doc_id.as_deref())
    .bind(filter.pinned)
    .bind(filter.include_actions)
    .bind(filter.offset)
    .bind(limit)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("list copilot sessions: {err}")))?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit list copilot sessions: {err}")))?;
    Ok(rows.iter().map(session_from_row).collect())
  }

  pub async fn soft_delete_session(&self, session_id: &str, user_id: &str) -> Result<bool, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin soft delete copilot session: {err}")))?;
    let Some(workspace_id) = sqlx::query_scalar::<_, String>(
      "SELECT workspace_id FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("read copilot session for delete: {err}")))?
    else {
      tiered
        .commit()
        .await
        .map_err(|err| DomainError::Internal(format!("commit soft delete copilot session: {err}")))?;
      return Ok(false);
    };
    assert_workspace_ai_access(tiered.tx_mut(), &workspace_id, user_id).await?;
    let updated = sqlx::query(
      "UPDATE ai_sessions_metadata SET deleted_at = $3, updated_at = $3 \
       WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(Utc::now())
    .execute(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("soft delete copilot session: {err}")))?;
    if updated.rows_affected() == 1
      && let Some(hook) = &self.hooks.quota
    {
      hook.on_session_deleted(tiered.tx_mut(), session_id).await?;
    }
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit soft delete copilot session: {err}")))?;
    Ok(updated.rows_affected() == 1)
  }
}

use chrono::{DateTime, Utc};
use serde_json::Value;
use server_db::WorkloadTier;
use server_spi::{
  CleanupCopilotSessionsSpiInput, CopilotHistoryOrder, CopilotHistoryRecord, CreateCopilotSessionSpiInput,
  ForkCopilotSessionSpiInput, UpdateCopilotSessionSpiInput,
};
use sqlx::Row;
use uuid::Uuid;

use super::{CopilotRuntime, check_session_prompt_compatibility, history_from_row, load_session_messages};
use server_types::DomainError;

impl CopilotRuntime {
  pub(super) async fn create_session_v2(&self, input: CreateCopilotSessionSpiInput) -> Result<String, DomainError> {
    let prompt_name = input.prompt_name.trim();
    if input.workspace_id.trim().is_empty() || prompt_name.is_empty() {
      return Err(DomainError::Validation("copilot_session_invalid_input".to_owned()));
    }
    let Some(prompt) = self.lookup_prompt_meta(prompt_name)? else {
      return Err(DomainError::NotFound(format!("copilot_prompt_not_found:{prompt_name}")));
    };
    let doc_id = input.doc_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    check_session_prompt_compatibility(doc_id, input.pinned, &prompt)?;

    let lock_key = format!("MutexLock:copilot:session:{}:{}", input.user_id, input.workspace_id);
    let lock = self.locks().acquire(self.redis(), lock_key).await?;
    let res = self.create_session_locked(&input, doc_id, &prompt).await;
    lock.release().await;
    res
  }

  async fn create_session_locked(
    &self,
    input: &CreateCopilotSessionSpiInput,
    doc_id: Option<&str>,
    prompt: &super::prompts::ResolvedPromptMeta,
  ) -> Result<String, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin create session: {err}")))?;
    self
      .validate_workspace_collection_in_tx(tiered.tx_mut(), &input.user_id, &input.workspace_id, doc_id, None)
      .await?;

    if input.reuse_latest_chat && prompt.action.is_none() {
      let existing: Option<(String, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT id, deleted_at FROM ai_sessions_metadata
           WHERE user_id = $1 AND workspace_id = $2
             AND doc_id IS NOT DISTINCT FROM $3
             AND parent_session_id IS NULL
             AND (prompt_action IS NULL OR prompt_action = '')
           ORDER BY updated_at DESC, id DESC
           LIMIT 1"#,
      )
      .bind(&input.user_id)
      .bind(&input.workspace_id)
      .bind(doc_id)
      .fetch_optional(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("find reusable session: {err}")))?;
      if let Some((existing_id, deleted_at)) = existing {
        if deleted_at.is_some() {
          return Err(DomainError::Forbidden("copilot_session_deleted".to_owned()));
        }
        let _ = tiered.rollback().await;
        return Ok(existing_id);
      }
    }

    if input.pinned {
      sqlx::query(
        "UPDATE ai_sessions_metadata SET pinned = false \
         WHERE user_id = $1 AND workspace_id = $2 AND pinned = true AND deleted_at IS NULL",
      )
      .bind(&input.user_id)
      .bind(&input.workspace_id)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("unpin existing sessions: {err}")))?;
    }

    let id = Uuid::new_v4().to_string();
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("read session clock: {err}")))?;
    sqlx::query(
      r#"INSERT INTO ai_sessions_metadata
           (id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title, "messageCost", created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, NULL, 0, $8, $8)"#,
    )
    .bind(&id)
    .bind(&input.user_id)
    .bind(&input.workspace_id)
    .bind(doc_id)
    .bind(&prompt.name)
    .bind(prompt.action.as_deref())
    .bind(input.pinned)
    .bind(now)
    .execute(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("insert copilot session: {err}")))?;

    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit create session: {err}")))?;
    Ok(id)
  }

  pub(super) async fn create_session_with_history_v2(
    &self,
    input: CreateCopilotSessionSpiInput,
  ) -> Result<CopilotHistoryRecord, DomainError> {
    let user_id = input.user_id.clone();
    let workspace_id = input.workspace_id.clone();
    let session_id = self.create_session_v2(input).await?;
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin load created session: {err}")))?;
    let row = sqlx::query(
      r#"SELECT id, workspace_id, doc_id, parent_session_id, prompt_name, prompt_action, pinned, title, created_at, updated_at
         FROM ai_sessions_metadata
         WHERE id = $1 AND user_id = $2 AND workspace_id = $3 AND deleted_at IS NULL"#,
    )
    .bind(&session_id)
    .bind(&user_id)
    .bind(&workspace_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load created session: {err}")))?
    .ok_or_else(|| DomainError::NotFound("copilot_session_not_found".to_owned()))?;
    let messages = load_session_messages(tiered.tx_mut(), &session_id, CopilotHistoryOrder::Asc).await?;
    let _ = tiered.rollback().await;
    Ok(history_from_row(&row, messages))
  }

  pub(super) async fn update_session_v2(&self, input: UpdateCopilotSessionSpiInput) -> Result<String, DomainError> {
    let mut read_tx = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin load session workspace for update: {err}")))?;
    let workspace_id: Option<String> = sqlx::query_scalar(
      "SELECT workspace_id FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(&input.session_id)
    .bind(&input.user_id)
    .fetch_optional(&mut **read_tx.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load session workspace for update: {err}")))?;
    let _ = read_tx.rollback().await;
    let Some(workspace_id) = workspace_id else {
      return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
    };

    let next_prompt = if let Some(ref pn) = input.prompt_name {
      let Some(meta) = self.lookup_prompt_meta(pn.trim())? else {
        return Err(DomainError::Validation("copilot_session_invalid_input".to_owned()));
      };
      if meta.action.as_deref().is_some_and(|a| !a.is_empty()) {
        return Err(DomainError::Validation("copilot_session_invalid_input".to_owned()));
      }
      Some(meta.name)
    } else {
      None
    };

    let lock_key = format!("MutexLock:copilot:session:{}:{workspace_id}", input.user_id);
    let lock = self.locks().acquire(self.redis(), lock_key).await?;
    let res = async {
      let mut tiered = self
        .db()?
        .begin_tiered(WorkloadTier::InteractiveWrite)
        .await
        .map_err(|err| DomainError::Internal(format!("begin update session: {err}")))?;
      type SessionUpdateRow = (String, Option<String>, Option<String>, bool, Option<String>);
      let existing: Option<SessionUpdateRow> = sqlx::query_as(
        "SELECT workspace_id, doc_id, parent_session_id, pinned, prompt_action \
         FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL FOR UPDATE",
      )
      .bind(&input.session_id)
      .bind(&input.user_id)
      .fetch_optional(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("lock session for update: {err}")))?;
      let Some((ws_id, current_doc_id, parent_session_id, current_pinned, current_action)) = existing else {
        return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
      };
      if current_action.as_deref().is_some_and(|a| !a.is_empty())
        || (input.doc_id.is_none() && input.pinned.is_none() && input.prompt_name.is_none())
        || (parent_session_id.is_some()
          && input
            .doc_id
            .as_ref()
            .and_then(Option::as_deref)
            .is_some_and(|s| !s.trim().is_empty()))
      {
        return Err(DomainError::Validation("copilot_session_invalid_input".to_owned()));
      }
      self
        .validate_session_resource_in_tx(
          tiered.tx_mut(),
          &input.user_id,
          &ws_id,
          current_doc_id.as_deref(),
          None,
          std::slice::from_ref(&input.session_id),
        )
        .await?;

      let next_doc_id = match input.doc_id {
        None => current_doc_id.clone(),
        Some(new_doc) => {
          let normalized = new_doc.and_then(|s| {
            let t = s.trim().to_owned();
            if t.is_empty() { None } else { Some(t) }
          });
          if normalized != current_doc_id {
            self
              .validate_workspace_collection_in_tx(tiered.tx_mut(), &input.user_id, &ws_id, normalized.as_deref(), None)
              .await?;
          }
          normalized
        }
      };

      let next_pinned = input.pinned.unwrap_or(current_pinned);
      if next_pinned && !current_pinned {
        sqlx::query(
          "UPDATE ai_sessions_metadata SET pinned = false \
           WHERE user_id = $1 AND workspace_id = $2 AND pinned = true AND deleted_at IS NULL",
        )
        .bind(&input.user_id)
        .bind(&ws_id)
        .execute(&mut **tiered.tx_mut())
        .await
        .map_err(|err| DomainError::Internal(format!("unpin sessions on update: {err}")))?;
      }

      let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tiered.tx_mut())
        .await
        .map_err(|err| DomainError::Internal(format!("read update session clock: {err}")))?;

      sqlx::query(
        "UPDATE ai_sessions_metadata \
         SET doc_id = $3, pinned = $4, prompt_name = COALESCE($5, prompt_name), updated_at = $6 \
         WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
      )
      .bind(&input.session_id)
      .bind(&input.user_id)
      .bind(next_doc_id)
      .bind(next_pinned)
      .bind(next_prompt)
      .bind(now)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("update copilot session: {err}")))?;

      tiered
        .commit()
        .await
        .map_err(|err| DomainError::Internal(format!("commit update session: {err}")))?;
      Ok(input.session_id)
    }
    .await;
    lock.release().await;
    res
  }

  pub(super) async fn fork_session_v2(&self, input: ForkCopilotSessionSpiInput) -> Result<String, DomainError> {
    let lock_key = format!("MutexLock:copilot:session:{}:{}", input.user_id, input.workspace_id);
    let lock = self.locks().acquire(self.redis(), lock_key).await?;
    let res = self.fork_session_locked(input).await;
    lock.release().await;
    res
  }

  async fn fork_session_locked(&self, input: ForkCopilotSessionSpiInput) -> Result<String, DomainError> {
    if input.workspace_id == input.doc_id {
      return Err(DomainError::NotFound(format!("copilot_doc_not_found:{}", input.doc_id)));
    }

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin fork session: {err}")))?;
    self
      .validate_workspace_collection_in_tx(
        tiered.tx_mut(),
        &input.user_id,
        &input.workspace_id,
        Some(&input.doc_id),
        Some("Doc.Update"),
      )
      .await?;

    let parent = sqlx::query(
      "SELECT id, doc_id, prompt_name, prompt_action, pinned, title \
       FROM ai_sessions_metadata \
       WHERE id = $1 AND user_id = $2 AND workspace_id = $3 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(&input.session_id)
    .bind(&input.user_id)
    .bind(&input.workspace_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load parent session for fork: {err}")))?
    .ok_or_else(|| DomainError::NotFound("copilot_session_not_found".to_owned()))?;

    let parent_doc_id: Option<String> = parent.get("doc_id");
    if let Some(ref pdoc) = parent_doc_id
      && !pdoc.trim().is_empty()
    {
      self
        .validate_workspace_collection_in_tx(
          tiered.tx_mut(),
          &input.user_id,
          &input.workspace_id,
          Some(pdoc.as_str()),
          Some("Doc.Read"),
        )
        .await?;
    }

    let messages = sqlx::query(
      r#"SELECT id, role::text AS role, content, attachments, "streamObjects" AS stream_objects, params, scope_snapshot, created_at
         FROM ai_sessions_messages
         WHERE session_id = $1
         ORDER BY created_at ASC, id ASC"#,
    )
    .bind(&input.session_id)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load parent messages for fork: {err}")))?;

    let mut to_copy = Vec::new();
    let mut found = input.latest_message_id.is_none();
    for msg in messages {
      let mid: String = msg.get("id");
      let role: String = msg.get("role");
      to_copy.push(msg);
      if input.latest_message_id.as_deref() == Some(mid.as_str()) {
        if role == "assistant" {
          found = true;
        }
        break;
      }
    }
    if !found {
      let missing = input.latest_message_id.unwrap_or_default();
      return Err(DomainError::NotFound(format!("copilot_message_not_found:{missing}")));
    }

    let new_id = Uuid::new_v4().to_string();
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("read fork clock: {err}")))?;

    sqlx::query(
      r#"INSERT INTO ai_sessions_metadata
           (id, user_id, workspace_id, doc_id, prompt_name, prompt_action, pinned, title, parent_session_id, "messageCost", created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, false, $7, $8, 0, $9, $9)"#,
    )
    .bind(&new_id)
    .bind(&input.user_id)
    .bind(&input.workspace_id)
    .bind(&input.doc_id)
    .bind(parent.get::<String, _>("prompt_name"))
    .bind(parent.get::<Option<String>, _>("prompt_action"))
    .bind(parent.get::<Option<String>, _>("title"))
    .bind(&input.session_id)
    .bind(now)
    .execute(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("insert forked session: {err}")))?;

    for msg in to_copy {
      let mut map = match msg.get::<Option<Value>, _>("params") {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
      };
      map.insert("forked".to_owned(), Value::Bool(true));
      sqlx::query(
        r#"INSERT INTO ai_sessions_messages
             (id, session_id, role, content, attachments, "streamObjects", params, scope_snapshot, created_at, updated_at)
           VALUES ($1, $2, $3::"AiPromptRole", $4, $5, $6, $7, $8, $9, $10)"#,
      )
      .bind(Uuid::new_v4().to_string())
      .bind(&new_id)
      .bind(msg.get::<String, _>("role"))
      .bind(msg.get::<String, _>("content"))
      .bind(msg.get::<Option<Value>, _>("attachments"))
      .bind(msg.get::<Option<Value>, _>("stream_objects"))
      .bind(Some(Value::Object(map)))
      .bind(msg.get::<Option<Value>, _>("scope_snapshot"))
      .bind(msg.get::<DateTime<Utc>, _>("created_at"))
      .bind(now)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("copy forked message: {err}")))?;
    }

    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit fork session: {err}")))?;
    Ok(new_id)
  }

  pub(super) async fn cleanup_sessions_v2(
    &self,
    input: CleanupCopilotSessionsSpiInput,
  ) -> Result<Vec<String>, DomainError> {
    if input.session_ids.is_empty() {
      return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
    }
    let lock_key = format!("MutexLock:copilot:session:{}:{}", input.user_id, input.workspace_id);
    let lock = self.locks().acquire(self.redis(), lock_key).await?;
    let res = self.cleanup_sessions_locked(input).await;
    lock.release().await;
    res
  }

  async fn cleanup_sessions_locked(&self, input: CleanupCopilotSessionsSpiInput) -> Result<Vec<String>, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin cleanup sessions: {err}")))?;
    let action = if input.doc_id.is_some() {
      Some("Doc.Update")
    } else {
      Some("Workspace.Copilot")
    };
    self
      .validate_session_resource_in_tx(
        tiered.tx_mut(),
        &input.user_id,
        &input.workspace_id,
        input.doc_id.as_deref(),
        action,
        &input.session_ids,
      )
      .await?;

    let ids: Vec<String> = sqlx::query_scalar(
      "SELECT id FROM ai_sessions_metadata \
       WHERE id = ANY($1) AND user_id = $2 AND workspace_id = $3 \
         AND ($4::text IS NULL OR doc_id = $4) AND deleted_at IS NULL",
    )
    .bind(&input.session_ids)
    .bind(&input.user_id)
    .bind(&input.workspace_id)
    .bind(input.doc_id.as_deref())
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("find sessions to cleanup: {err}")))?;

    if !ids.is_empty() {
      sqlx::query("DELETE FROM ai_sessions_messages WHERE session_id = ANY($1)")
        .bind(&ids)
        .execute(&mut **tiered.tx_mut())
        .await
        .map_err(|err| DomainError::Internal(format!("delete cleaned session messages: {err}")))?;
      sqlx::query(
        "UPDATE ai_sessions_metadata SET pinned = false, deleted_at = now(), updated_at = now() WHERE id = ANY($1)",
      )
      .bind(&ids)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("soft-delete sessions: {err}")))?;
    }

    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit cleanup sessions: {err}")))?;
    Ok(ids)
  }
}

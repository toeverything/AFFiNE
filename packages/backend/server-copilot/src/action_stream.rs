use std::{collections::BTreeMap, sync::Arc};

use chrono::{DateTime, Utc};
use futures_util::stream;
use server_db::WorkloadTier;
use server_spi::{CopilotScopeMode, CopilotSseFrame, CopilotStreamSpiInput, PreparedCopilotSseStream};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{
  ActionRunContext, CopilotMessage, CopilotRuntime, KNOWN_ACTION_IDS, StreamCapability, StreamMode, StreamRouteRequest,
  StreamTarget, insert_action_run_in_tx, message_from_row, reasoning_query_enabled, resolve_stream_target,
  run_action_stream_task, run_image_stream_task, run_v2_upstream_stream, tool_scope::SessionLookup,
};
use server_types::DomainError;

struct PreparedSessionTurn {
  user_message: CopilotMessage,
  history: Vec<CopilotMessage>,
  action_run_id: Option<String>,
  usage_event_id: String,
  defer_assistant_revert: bool,
}

pub fn effective_stream_prompt_name<'a>(mode: StreamMode, action_id: &'a str, session_prompt_name: &'a str) -> &'a str {
  if matches!(mode, StreamMode::Action) {
    action_id
  } else {
    session_prompt_name
  }
}

impl CopilotRuntime {
  #[allow(clippy::too_many_arguments)]
  async fn reserve_stream_turn(
    &self,
    user_id: &str,
    session_id: &str,
    lookup: &SessionLookup,
    query: &BTreeMap<String, String>,
    target: &StreamTarget,
    mode: StreamMode,
    is_image_action: bool,
    action_meta: Option<(&str, &str)>,
  ) -> Result<PreparedSessionTurn, DomainError> {
    let message_id_param = query.get("messageId").map(|s| s.trim()).filter(|s| !s.is_empty());
    let retry_run_id = query.get("runId").map(|s| s.trim()).filter(|s| !s.is_empty());
    let retry = query
      .get("retry")
      .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");

    let sub_lock = if let Some(token) = message_id_param {
      let lock_key = format!("MutexLock:copilot:submission:{token}");
      Some(self.locks().acquire(self.redis(), lock_key).await?)
    } else {
      None
    };

    let res = self
      .reserve_stream_turn_locked(
        user_id,
        session_id,
        lookup,
        message_id_param,
        retry,
        retry_run_id,
        target,
        mode,
        is_image_action,
        action_meta,
      )
      .await;
    if let Some(lock) = sub_lock {
      lock.release().await;
    }
    res
  }

  #[allow(clippy::too_many_arguments)]
  async fn reserve_stream_turn_locked(
    &self,
    user_id: &str,
    session_id: &str,
    lookup: &SessionLookup,
    message_id_param: Option<&str>,
    retry: bool,
    retry_run_id: Option<&str>,
    target: &StreamTarget,
    mode: StreamMode,
    is_image_action: bool,
    action_meta: Option<(&str, &str)>,
  ) -> Result<PreparedSessionTurn, DomainError> {
    let pending_sub = if let Some(token) = message_id_param {
      if let Some(acc) = self.submissions().load_accepted(self.redis(), user_id, token).await?
        && acc.session_id != session_id
      {
        return Err(DomainError::NotFound(format!("copilot_message_not_found:{token}")));
      }
      self.submissions().load_pending(self.redis(), user_id, token).await?
    } else {
      None
    };

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin stream quota transaction: {err}")))?;

    let quota_lock_key = format!("copilot-action-quota:{user_id}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
      .bind(&quota_lock_key)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("lock copilot action quota: {err}")))?;

    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
      .fetch_one(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("read stream quota clock: {err}")))?;

    if lookup.scope_mode == CopilotScopeMode::Canonical {
      super::assert_workspace_ai_access(tiered.tx_mut(), &lookup.workspace_id, user_id).await?;
    }
    if target.using_byok {
      self
        .check_byok_execution(
          tiered.tx_mut(),
          &lookup.workspace_id,
          user_id,
          target.provider_source == "byok_local",
          now,
        )
        .await?;
    } else {
      let quota = self
        .hooks
        .quota
        .as_ref()
        .ok_or_else(|| DomainError::Validation("managed_target_unavailable".into()))?;
      quota
        .reserve(
          self,
          tiered.tx_mut(),
          super::ReserveTurn {
            workspace_id: &lookup.workspace_id,
            user_id,
            target,
            now,
          },
        )
        .await?;
    }

    // Legacy prompt-action sessions are single-shot unless retry=true. A personal
    // workspace records no usage event, so another user turn also marks it taken.
    if lookup.is_legacy_action && !retry {
      let already_taken: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM ai_usage_events WHERE session_id = $1)
           OR EXISTS(SELECT 1 FROM ai_sessions_messages WHERE session_id = $1 AND role = 'assistant'::"AiPromptRole")
           OR ($3 AND (SELECT count(*) FROM ai_sessions_messages
                       WHERE session_id = $1 AND role = 'user'::"AiPromptRole"
                         AND ($2::text IS NULL OR compat_submission_id IS DISTINCT FROM $2))
                      > CASE WHEN $2::text IS NULL THEN 1 ELSE 0 END)"#,
      )
      .bind(session_id)
      .bind(message_id_param)
      .bind(lookup.scope_mode == CopilotScopeMode::Personal)
      .fetch_one(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("check legacy action taken: {err}")))?;
      if already_taken {
        return Err(DomainError::Forbidden("copilot_action_taken".to_owned()));
      }
    }

    let skip_message_cost = lookup.is_legacy_action || matches!(mode, StreamMode::Action);
    let mut inserted_pending = false;
    let user_message = if let Some(token) = message_id_param {
      let existing = sqlx::query(
        r#"SELECT m.id, m.session_id, m.role::text AS role, m.content, m.attachments, m.params, m.scope_snapshot, m.created_at, m.updated_at
           FROM ai_sessions_messages m
           JOIN ai_sessions_metadata s ON s.id = m.session_id
           WHERE s.user_id = $1 AND s.deleted_at IS NULL AND m.compat_submission_id = $2
           ORDER BY m.created_at ASC
           LIMIT 1"#,
      )
      .bind(user_id)
      .bind(token)
      .fetch_optional(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("find compat message in tx: {err}")))?;

      if let Some(row) = existing {
        let found_sid: String = sqlx::Row::get(&row, "session_id");
        if found_sid != session_id {
          return Err(DomainError::NotFound(format!("copilot_message_not_found:{token}")));
        }
        message_from_row(&row)?
      } else {
        let Some(ref pending) = pending_sub else {
          return Err(DomainError::NotFound(format!("copilot_message_not_found:{token}")));
        };
        if pending.session_id != session_id || pending.workspace_id != lookup.workspace_id {
          return Err(DomainError::NotFound(format!("copilot_message_not_found:{token}")));
        }
        inserted_pending = true;
        let scope = self.compile_turn_scope_in_tx(tiered.tx_mut(), lookup, pending).await?;
        self
          .insert_compat_user_turn_in_tx(tiered.tx_mut(), pending, &scope, skip_message_cost)
          .await?
      }
    } else {
      let row = sqlx::query(
        r#"SELECT id, session_id, role::text AS role, content, attachments, params, scope_snapshot, created_at, updated_at
           FROM ai_sessions_messages
           WHERE session_id = $1 AND role = 'user'::"AiPromptRole"
           ORDER BY created_at DESC, id DESC
           LIMIT 1"#,
      )
      .bind(session_id)
      .fetch_optional(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("load latest user message: {err}")))?
      .ok_or_else(|| DomainError::NotFound("copilot_message_not_found:latest".to_owned()))?;
      message_from_row(&row)?
    };

    let defer_assistant_revert = !inserted_pending && !retry && message_id_param.is_some();
    if !inserted_pending && (retry || message_id_param.is_none()) {
      self
        .revert_turn_assistant_in_tx(tiered.tx_mut(), session_id, &user_message.id)
        .await?;
    }

    let action_run_id = if let Some((action_id, action_version)) = action_meta {
      Some(
        insert_action_run_in_tx(
          tiered.tx_mut(),
          user_id,
          &lookup.workspace_id,
          lookup.doc_id.as_deref(),
          session_id,
          &user_message.id,
          message_id_param,
          action_id,
          action_version,
          retry,
          retry_run_id,
          now,
        )
        .await?,
      )
    } else {
      None
    };

    // A personal workspace has no `workspaces` row, so its turns record no usage event.
    let usage_event_id = if lookup.scope_mode == CopilotScopeMode::Personal {
      String::new()
    } else {
      let usage_event_id = Uuid::new_v4().to_string();
      let billing_unit_id = action_run_id.as_ref().unwrap_or(&user_message.id);
      sqlx::query(
        "INSERT INTO ai_usage_events \
           (id, workspace_id, user_id, provider, provider_source, feature_kind, model, session_id, billing_unit_id, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
      )
      .bind(&usage_event_id)
      .bind(&lookup.workspace_id)
      .bind(user_id)
      .bind(&target.provider)
      .bind(target.provider_source)
      .bind(mode.feature_kind(is_image_action))
      .bind(&target.model)
      .bind(session_id)
      .bind(billing_unit_id)
      .bind(now)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("record stream usage event: {err}")))?;
      usage_event_id
    };

    let history_rows = sqlx::query(
      r#"SELECT id, session_id, role::text AS role, content, attachments, params, scope_snapshot, created_at, updated_at
         FROM ai_sessions_messages
         WHERE session_id = $1
         ORDER BY created_at ASC, id ASC"#,
    )
    .bind(session_id)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load session history in tx: {err}")))?;
    let mut history: Vec<CopilotMessage> = history_rows
      .iter()
      .map(message_from_row)
      .collect::<Result<Vec<_>, _>>()?;
    if defer_assistant_revert && let Some(pos) = history.iter().rposition(|m| m.id == user_message.id) {
      history.truncate(pos + 1);
    }

    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit stream quota reservation: {err}")))?;

    if inserted_pending && let Some(ref pending) = pending_sub {
      let _ = self.mark_compat_submission_accepted(pending, &user_message.id).await;
    }

    Ok(PreparedSessionTurn {
      user_message,
      history,
      action_run_id,
      usage_event_id,
      defer_assistant_revert,
    })
  }

  pub async fn prepare_sse_stream_v2(
    self: Arc<Self>,
    input: CopilotStreamSpiInput,
    mode: StreamMode,
  ) -> Result<PreparedCopilotSseStream, DomainError> {
    let lookup = self.lookup_stream_session(&input.user_id, &input.session_id).await?;
    let (action_id, action_version) = if matches!(mode, StreamMode::Action) {
      let aid = input
        .query
        .get("actionId")
        .map_or(lookup.prompt_name.as_str(), String::as_str);
      let ver = input.query.get("actionVersion").map_or("v1", String::as_str);
      let has_extension_action = self
        .hooks
        .routing
        .as_ref()
        .and_then(|routing| routing.action_prompt(aid))
        .is_some();
      if (!KNOWN_ACTION_IDS.contains(&aid) && !has_extension_action) || ver != "v1" {
        return Err(DomainError::Validation("copilot_session_invalid_input".to_owned()));
      }
      (aid.to_owned(), ver.to_owned())
    } else {
      (String::new(), String::new())
    };

    let is_image_action = matches!(mode, StreamMode::Action) && action_id.starts_with("image.filter.");
    if (matches!(mode, StreamMode::Images) || is_image_action) && lookup.scope_mode != CopilotScopeMode::Canonical {
      return Err(DomainError::Validation(
        "bad_request:Local workspaces don't support generated images.".to_owned(),
      ));
    }

    let lease_id = input
      .query
      .get("byokLeaseId")
      .or_else(|| input.query.get("localLeaseId"))
      .map(String::as_str);
    let profile_id = input
      .query
      .get("profileId")
      .or_else(|| input.query.get("byokProfileId"))
      .map(String::as_str);
    let route_target_id = input.query.get("routeTargetId").map(String::as_str);
    let requested_model = input
      .query
      .get("modelId")
      .or_else(|| input.query.get("model"))
      .map(String::as_str);
    let capability = if matches!(mode, StreamMode::Images) || is_image_action {
      StreamCapability::Image
    } else {
      StreamCapability::TextChat
    };
    let extension_action_prompt = self
      .hooks
      .routing
      .as_ref()
      .filter(|_| matches!(mode, StreamMode::Action))
      .and_then(|routing| routing.action_prompt(&action_id));
    let route_prompt_name = extension_action_prompt
      .unwrap_or_else(|| effective_stream_prompt_name(mode, &action_id, lookup.prompt_name.as_str()));
    let target = resolve_stream_target(
      &self,
      &lookup.workspace_id,
      &input.user_id,
      StreamRouteRequest {
        lease_id,
        profile_id,
        route_target_id,
        requested_model,
        prompt_name: Some(lookup.prompt_name.as_str()),
        executed_prompt_name: Some(route_prompt_name),
        capability: Some(capability),
        reasoning_requested: input
          .query
          .get("reasoning")
          .is_some_and(|value| reasoning_query_enabled(value)),
      },
    )
    .await
    .map_err(|err| match err {
      DomainError::PreconditionFailed(_) => DomainError::Internal(format!(
        "no_copilot_provider_available:{}",
        requested_model.unwrap_or("default")
      )),
      other => other,
    })?;
    let template_name = match mode {
      StreamMode::Images => "Generate image",
      _ => route_prompt_name,
    };
    let valid_template = if extension_action_prompt.is_some() {
      super::prompt_catalog::has_builtin_template(template_name)
    } else {
      super::prompt_catalog::has_builtin_prompt(template_name)
    };
    if target.using_byok && !valid_template {
      return Err(DomainError::Validation("copilot_prompt_invalid".into()));
    }
    let (preflight_system_prompt, preflight_prompt_tools, mut preloaded_attachments, preflight_source_images) =
      if !matches!(mode, StreamMode::Images | StreamMode::Action) {
        let system = self.provider_system_prompt(&target, &lookup.prompt_name)?;
        let tools = super::tool_scope::load_prompt_configured_tools(&self, &lookup.prompt_name);
        let protocol = super::resolve_protocol(&target.provider, target.byok_endpoint.as_ref(), &target.model)?;
        let preloaded = super::image_stream_helpers::preflight_target_user_attachments(
          &self,
          &input.user_id,
          &lookup.workspace_id,
          &input.session_id,
          &input.query,
          Some(protocol),
        )
        .await?;
        (system, tools, preloaded, Vec::new())
      } else if matches!(mode, StreamMode::Images) || is_image_action {
        let source_images = super::preflight_image_turn_attachments(
          &self,
          &input.user_id,
          &lookup.workspace_id,
          &input.session_id,
          &input.query,
        )
        .await?;
        (
          None,
          None,
          super::image_stream_helpers::PreloadedTurnAttachments::new(),
          source_images,
        )
      } else {
        (
          None,
          None,
          super::image_stream_helpers::PreloadedTurnAttachments::new(),
          Vec::new(),
        )
      };

    let action_meta = matches!(mode, StreamMode::Action).then_some((action_id.as_str(), action_version.as_str()));
    let turn = self
      .reserve_stream_turn(
        &input.user_id,
        &input.session_id,
        &lookup,
        &input.query,
        &target,
        mode,
        is_image_action,
        action_meta,
      )
      .await?;

    let message_id = turn.user_message.id.clone();
    let (tx, rx) = mpsc::channel::<Result<CopilotSseFrame, DomainError>>(32);
    let runtime = Arc::clone(&self);

    if matches!(mode, StreamMode::Images) {
      let mid = message_id.clone();
      let prompt = if target.using_byok {
        super::render_builtin_prompt(
          template_name,
          &super::prompt_catalog::turn_params(&turn.user_message.content, turn.user_message.params.as_ref()),
        )
        .and_then(|messages| messages.into_iter().find(|(role, _)| role == "user"))
        .map(|(_, content)| content)
        .ok_or_else(|| DomainError::Validation("copilot_prompt_invalid".into()))?
      } else {
        super::render_image_prompt(
          &lookup.prompt_name,
          &turn.user_message.content,
          turn.user_message.params.as_ref(),
        )
      };
      tokio::spawn(async move {
        run_image_stream_task(
          runtime,
          input.user_id,
          lookup.workspace_id,
          input.session_id,
          mid,
          prompt,
          preflight_source_images,
          target,
          tx,
        )
        .await
      });
    } else if matches!(mode, StreamMode::Action) {
      let ctx = ActionRunContext {
        run_id: turn.action_run_id.unwrap_or_else(|| Uuid::new_v4().to_string()),
        usage_event_id: turn.usage_event_id,
        action_id,
        action_version,
        is_image_action,
        user_id: input.user_id,
        workspace_id: lookup.workspace_id,
        session_id: input.session_id,
        message_id: message_id.clone(),
        prompt_text: turn.user_message.content,
        user_params: turn.user_message.params,
        source_images: preflight_source_images,
      };
      tokio::spawn(async move { run_action_stream_task(runtime, ctx, target, tx).await });
    } else {
      let upstream_messages = super::hydrate_upstream_messages(
        &self,
        &input.user_id,
        &lookup.workspace_id,
        (target.using_byok || lookup.is_legacy_action).then_some(lookup.prompt_name.as_str()),
        preflight_system_prompt.as_deref(),
        &turn.history,
        Some(&turn.user_message.id),
        Some(&mut preloaded_attachments),
      )
      .await?;
      let scope = super::tool_scope::resolve_tool_scope_sync(
        &lookup.prompt_name,
        preflight_prompt_tools,
        turn.user_message.scope_snapshot.as_ref(),
        turn.user_message.params.as_ref(),
        &input.query,
        lookup.doc_id.is_some(),
      );
      let stream_params = super::V2StreamParams {
        user_id: input.user_id,
        workspace_id: lookup.workspace_id,
        doc_id: lookup.doc_id,
        session_id: input.session_id,
        message_id: message_id.clone(),
        user_message_id: message_id.clone(),
        usage_event_id: turn.usage_event_id,
        defer_assistant_revert: turn.defer_assistant_revert,
        user_content: turn.user_message.content,
        scoped_doc_ids: scope.scoped_doc_ids,
        retrieval_mode: scope.retrieval_mode,
        required_artifact_ids: scope.required_artifact_ids,
        enabled_tools: scope.enabled_tools,
        target,
        messages: upstream_messages,
        mode,
      };
      tokio::spawn(async move { run_v2_upstream_stream(runtime, stream_params, tx).await });
    }

    let out_stream = stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) });
    Ok(PreparedCopilotSseStream {
      message_id,
      stream: Box::pin(out_stream),
    })
  }
}

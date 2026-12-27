use std::sync::Arc;

use serde_json::{Value, json};
use server_db::WorkloadTier;
use server_spi::CopilotSseFrame;
use tokio::sync::mpsc;
use tracing::warn;

use super::{
  CopilotRuntime, ImageSourceInput, StreamTarget, action_result_json_schema, collect_action_text,
  extract_action_structured_result, generate_and_store_image, render_action_messages, render_image_prompt,
  summarize_utf16, tool_loop::update_usage_event_tokens,
};
use server_types::DomainError;

pub(super) struct ActionRunContext {
  pub run_id: String,
  pub usage_event_id: String,
  pub action_id: String,
  pub action_version: String,
  pub is_image_action: bool,
  pub user_id: String,
  pub workspace_id: String,
  pub session_id: String,
  pub message_id: String,
  pub prompt_text: String,
  pub user_params: Option<Value>,
  pub source_images: Vec<ImageSourceInput>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn insert_action_run_in_tx(
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  user_id: &str,
  workspace_id: &str,
  doc_id: Option<&str>,
  session_id: &str,
  user_message_id: &str,
  compat_submission_id: Option<&str>,
  action_id: &str,
  action_version: &str,
  retry: bool,
  retry_run_id: Option<&str>,
  now: chrono::DateTime<chrono::Utc>,
) -> Result<String, DomainError> {
  let run_id = uuid::Uuid::new_v4().to_string();
  let (attempt, retry_of): (i32, Option<String>) = if retry && let Some(prev_id) = retry_run_id {
    let prev: Option<(i32, String, String, String, String, Option<String>)> = sqlx::query_as(
      "SELECT attempt, user_id, workspace_id, action_id, action_version, session_id \
       FROM ai_action_runs WHERE id = $1",
    )
    .bind(prev_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("load retry action run: {err}")))?;
    let Some((prev_attempt, p_uid, p_ws, p_aid, p_ver, p_sid)) = prev else {
      return Err(DomainError::Validation("copilot_session_invalid_input".to_owned()));
    };
    if p_uid != user_id
      || p_ws != workspace_id
      || p_aid != action_id
      || p_ver != action_version
      || p_sid.as_deref() != Some(session_id)
    {
      return Err(DomainError::Validation("copilot_session_invalid_input".to_owned()));
    }
    (prev_attempt.saturating_add(1), Some(prev_id.to_owned()))
  } else {
    (1, None)
  };
  sqlx::query(
    "INSERT INTO ai_action_runs \
       (id, user_id, workspace_id, doc_id, session_id, user_message_id, compat_submission_id, action_id, action_version, status, attempt, retry_of, created_at, updated_at) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'running', $10, $11, $12, $12)",
  )
  .bind(&run_id)
  .bind(user_id)
  .bind(workspace_id)
  .bind(doc_id)
  .bind(session_id)
  .bind(user_message_id)
  .bind(compat_submission_id)
  .bind(action_id)
  .bind(action_version)
  .bind(attempt)
  .bind(retry_of.as_deref())
  .bind(now)
  .execute(&mut **tx)
  .await
  .map_err(|err| DomainError::Internal(format!("insert ai_action_runs: {err}")))?;
  Ok(run_id)
}

async fn mark_action_run_succeeded(
  runtime: &CopilotRuntime,
  run_id: &str,
  assistant_message_id: Option<&str>,
  result: Option<Value>,
  result_summary: Option<&str>,
  artifacts: Option<Value>,
) -> Result<(), DomainError> {
  let mut tiered = runtime
    .db()?
    .begin_tiered(WorkloadTier::InteractiveWrite)
    .await
    .map_err(|err| DomainError::Internal(format!("begin mark action succeeded: {err}")))?;
  sqlx::query(
    "UPDATE ai_action_runs \
     SET status = 'succeeded', error_code = NULL, assistant_message_id = $2, result = $3, result_summary = $4, artifacts = $5, updated_at = clock_timestamp() \
     WHERE id = $1",
  )
  .bind(run_id)
  .bind(assistant_message_id)
  .bind(result)
  .bind(result_summary)
  .bind(artifacts)
  .execute(&mut **tiered.tx_mut())
  .await
  .map_err(|err| DomainError::Internal(format!("update action run succeeded: {err}")))?;
  tiered
    .commit()
    .await
    .map_err(|err| DomainError::Internal(format!("commit action run succeeded: {err}")))?;
  Ok(())
}

async fn mark_action_run_failed(runtime: &CopilotRuntime, run_id: &str, error_code: &str) {
  if let Ok(db) = runtime.db()
    && let Ok(mut tiered) = db.begin_tiered(WorkloadTier::InteractiveWrite).await
  {
    let _ = sqlx::query(
      "UPDATE ai_action_runs SET status = 'failed', error_code = $2, updated_at = clock_timestamp() WHERE id = $1",
    )
    .bind(run_id)
    .bind(error_code)
    .execute(&mut **tiered.tx_mut())
    .await;
    let _ = tiered.commit().await;
  }
}

fn safe_action_error_message(err: &DomainError, fallback: &str) -> String {
  if let DomainError::Internal(msg) = err
    && msg.starts_with("copilot_provider_side_error:")
  {
    return "Upstream provider request failed.".to_owned();
  }
  fallback.to_owned()
}

async fn fail_action_run(
  runtime: &CopilotRuntime,
  tx: &mpsc::Sender<Result<CopilotSseFrame, DomainError>>,
  ctx: &ActionRunContext,
  error_code: &str,
  error_message: &str,
) {
  mark_action_run_failed(runtime, &ctx.run_id, error_code).await;
  let _ = tx
    .send(Ok(CopilotSseFrame::Error {
      id: Some(ctx.message_id.clone()),
      data: json!({
        "type": "error",
        "runId": ctx.run_id,
        "actionId": ctx.action_id,
        "actionVersion": ctx.action_version,
        "status": "failed",
        "errorCode": error_code,
        "errorMessage": error_message,
      }),
    }))
    .await;
}

pub(super) async fn run_action_stream_task(
  runtime: Arc<CopilotRuntime>,
  ctx: ActionRunContext,
  target: StreamTarget,
  tx: mpsc::Sender<Result<CopilotSseFrame, DomainError>>,
) {
  let start_event = json!({
    "type": "action_start",
    "actionId": ctx.action_id,
    "actionVersion": ctx.action_version,
    "status": "running",
    "runId": ctx.run_id,
  });
  if tx
    .send(Ok(CopilotSseFrame::Event {
      id: Some(ctx.message_id.clone()),
      data: start_event,
    }))
    .await
    .is_err()
  {
    mark_action_run_failed(&runtime, &ctx.run_id, "ABORTED").await;
    return;
  }

  if ctx.is_image_action {
    let text = if target.using_byok {
      let rendered = render_action_messages(&ctx.action_id, &ctx.prompt_text, ctx.user_params.as_ref(), None);
      match rendered
        .ok()
        .and_then(|messages| messages.into_iter().find(|message| message["role"] == "user"))
        .and_then(|message| message["content"].as_str().map(str::to_owned))
      {
        Some(text) => text,
        None => {
          fail_action_run(
            &runtime,
            &tx,
            &ctx,
            "action_prompt_not_configured",
            "Action prompt configuration is missing.",
          )
          .await;
          return;
        }
      }
    } else {
      render_image_prompt(&ctx.action_id, &ctx.prompt_text, ctx.user_params.as_ref())
    };
    match generate_and_store_image(
      &runtime,
      &ctx.user_id,
      &ctx.workspace_id,
      &ctx.session_id,
      &text,
      &ctx.source_images,
      &target,
      true,
    )
    .await
    {
      Ok((saved_id, attachment_url)) => {
        let summary = summarize_utf16(&attachment_url, 500);
        let image_result = json!({
          "type": "image",
          "url": attachment_url,
          "attachments": [attachment_url],
        });
        if let Err(err) = mark_action_run_succeeded(
          &runtime,
          &ctx.run_id,
          Some(&saved_id),
          Some(image_result.clone()),
          Some(&summary),
          Some(json!([attachment_url.clone()])),
        )
        .await
        {
          warn!(run_id = %ctx.run_id, error = %err, "failed to mark image action run succeeded");
          fail_action_run(
            &runtime,
            &tx,
            &ctx,
            "action_bridge_persist_failed",
            "Failed to finalize action run.",
          )
          .await;
          return;
        }
        if tx
          .send(Ok(CopilotSseFrame::Attachment {
            id: Some(ctx.message_id.clone()),
            data: json!({ "url": attachment_url }).to_string(),
          }))
          .await
          .is_err()
        {
          return;
        }
        let done_event = json!({
          "type": "action_done",
          "actionId": ctx.action_id,
          "actionVersion": ctx.action_version,
          "status": "succeeded",
          "result": image_result,
          "runId": ctx.run_id,
        });
        let _ = tx
          .send(Ok(CopilotSseFrame::Event {
            id: Some(ctx.message_id),
            data: done_event,
          }))
          .await;
      }
      Err(err) => {
        warn!(run_id = %ctx.run_id, error = %err, "image action generation failed");
        let msg = safe_action_error_message(&err, "Image generation failed.");
        fail_action_run(&runtime, &tx, &ctx, "action_image_generation_failed", &msg).await;
      }
    }
    return;
  }

  let routing = runtime.hooks.routing.as_ref();
  let action_messages =
    match runtime.render_provider_action(&target, &ctx.action_id, &ctx.prompt_text, ctx.user_params.as_ref()) {
      Ok(messages) => messages,
      Err(err) => {
        warn!(run_id = %ctx.run_id, error = %err, "action prompt is unavailable");
        fail_action_run(
          &runtime,
          &tx,
          &ctx,
          "action_prompt_not_configured",
          "Action prompt configuration is missing.",
        )
        .await;
        return;
      }
    };
  let schema = routing
    .and_then(|routing| routing.action_schema(&ctx.action_id))
    .unwrap_or_else(action_result_json_schema);
  let (raw_text, usage) = match collect_action_text(&runtime, &target, &action_messages, Some(&schema)).await {
    Ok(res) => res,
    Err(err) => {
      warn!(run_id = %ctx.run_id, error = %err, "action upstream stream failed");
      let msg = safe_action_error_message(&err, "Action execution failed.");
      fail_action_run(&runtime, &tx, &ctx, "action_bridge_stream_error", &msg).await;
      return;
    }
  };
  update_usage_event_tokens(&runtime, &ctx.usage_event_id, usage).await;
  if let Some(projected) = routing.and_then(|routing| routing.project_action(&ctx.action_id, &raw_text)) {
    let (parsed_json, summary) = match projected {
      Ok(res) => res,
      Err(err) => {
        warn!(run_id = %ctx.run_id, error = %err, "action output validation failed");
        fail_action_run(
          &runtime,
          &tx,
          &ctx,
          "action_bridge_stream_error",
          "Action output did not match the expected structured format.",
        )
        .await;
        return;
      }
    };
    if let Err(err) = mark_action_run_succeeded(
      &runtime,
      &ctx.run_id,
      None,
      Some(parsed_json),
      Some(&summary),
      Some(json!([])),
    )
    .await
    {
      warn!(run_id = %ctx.run_id, error = %err, "failed to mark action run succeeded");
      fail_action_run(
        &runtime,
        &tx,
        &ctx,
        "action_bridge_persist_failed",
        "Failed to finalize action run.",
      )
      .await;
      return;
    }
    let _ = tx
      .send(Err(DomainError::Internal(
        "Action result does not match text output contract".to_owned(),
      )))
      .await;
    return;
  }
  let proj = match extract_action_structured_result(&ctx.action_id, &raw_text) {
    Ok(proj) => proj,
    Err(err) => {
      warn!(run_id = %ctx.run_id, error = %err, "action structured output projection failed");
      fail_action_run(
        &runtime,
        &tx,
        &ctx,
        "action_output_projection_failed",
        "Action output did not match the expected structured format.",
      )
      .await;
      return;
    }
  };
  let mut meta = proj.metadata.and_then(|v| v.as_object().cloned()).unwrap_or_default();
  meta.insert("actionId".to_owned(), json!(ctx.action_id));
  meta.insert("runId".to_owned(), json!(ctx.run_id));
  meta.insert("model".to_owned(), json!(target.model));
  meta.insert("provider".to_owned(), json!(target.provider));
  match runtime
    .persist_assistant_turn(
      &ctx.session_id,
      &proj.content,
      proj.attachments,
      None,
      Some(Value::Object(meta)),
    )
    .await
  {
    Ok(saved) => {
      if let Err(err) = mark_action_run_succeeded(
        &runtime,
        &ctx.run_id,
        Some(&saved.id),
        Some(proj.raw_json),
        Some(&proj.summary),
        None,
      )
      .await
      {
        warn!(run_id = %ctx.run_id, error = %err, "failed to mark action run succeeded");
        fail_action_run(
          &runtime,
          &tx,
          &ctx,
          "action_bridge_persist_failed",
          "Failed to finalize action run.",
        )
        .await;
        return;
      }
      let _ = tx
        .send(Ok(CopilotSseFrame::Message {
          id: Some(ctx.message_id),
          data: proj.content,
        }))
        .await;
    }
    Err(err) => {
      warn!(run_id = %ctx.run_id, error = %err, "failed to persist action assistant turn");
      fail_action_run(
        &runtime,
        &tx,
        &ctx,
        "action_bridge_persist_failed",
        "Failed to persist action assistant message.",
      )
      .await;
    }
  }
}

impl CopilotRuntime {
  pub fn render_provider_action(
    &self,
    target: &StreamTarget,
    action_id: &str,
    text: &str,
    params: Option<&Value>,
  ) -> Result<Vec<Value>, DomainError> {
    let routing = self.hooks.routing.as_ref();
    let name = routing
      .and_then(|routing| routing.action_prompt(action_id))
      .unwrap_or(action_id);
    let system = self.provider_system_prompt(target, name)?;
    render_action_messages(name, text, params, system.as_deref())
  }
}

//! Delegated frontend editor tool schemas, write tool scoping, and execution
//! bridge over [`DelegatedEditorService`].

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use server_db::WorkloadTier;
use server_spi::CopilotScopeMode;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DelegatedEditorUpsertInput {
  pub client_id: String,
  pub session_id: String,
  pub workspace_id: String,
  pub doc_id: String,
  pub editor_state_id: String,
  pub mode: String,
  pub readonly: bool,
  pub focused: bool,
  pub capabilities: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DelegatedEditorReleaseInput {
  pub client_id: String,
  pub editor_state_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DelegatedToolErrorInput {
  pub code: String,
  pub message: String,
  pub retryable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DelegatedToolRespondInput {
  pub request_id: String,
  pub run_id: String,
  pub tool_call_id: String,
  pub session_id: String,
  pub workspace_id: String,
  pub doc_id: String,
  pub client_id: String,
  pub editor_state_id: String,
  pub result: Option<Value>,
  pub error: Option<DelegatedToolErrorInput>,
}

pub(super) fn check_fields(fields: &[(&str, &str, usize)]) -> Result<(), DomainError> {
  for &(field, value, max_len) in fields {
    if value.is_empty() || value.len() > max_len {
      return Err(DomainError::Validation(format!("invalid {field}")));
    }
  }
  Ok(())
}

use super::{
  CopilotRuntime, DelegatedEditorService,
  protocol::UpstreamToolCall,
  realtime_delegated::PendingDelegatedRequest,
  tool_exec::{ToolExecContext, sanitize_tool_error},
};
use server_types::DomainError;

const DELEGATED_TOOL_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) const DELEGATED_WRITE_TOOL: &str = "frontend_edit_document";
pub(super) const DELEGATED_TOOLS: &[&str] = &[
  "frontend_get_editor_state",
  "frontend_read_selection",
  "frontend_read_nodes",
  "frontend_snapshot_document",
  DELEGATED_WRITE_TOOL,
];

impl CopilotRuntime {
  /// Removes the delegated write tool unless a writable lease owns the document.
  pub(super) fn retain_delegated_write_tool_if_leased(
    &self,
    user_id: &str,
    session_id: &str,
    workspace_id: &str,
    doc_id: Option<&str>,
    enabled_tools: &mut Vec<String>,
  ) {
    let writable_lease = doc_id.is_some()
      && self.delegated_spi().is_some_and(|spi| {
        spi
          .select_active_lease(user_id, session_id, workspace_id, doc_id, DELEGATED_WRITE_TOOL)
          .is_some()
      });
    if !writable_lease {
      enabled_tools.retain(|t| t != DELEGATED_WRITE_TOOL);
    }
  }
}

pub(super) fn delegated_tool_definitions() -> Vec<Value> {
  vec![
    json!({
      "type": "function",
      "function": {
        "name": "frontend_get_editor_state",
        "description": "Get lightweight state for the focused live editor: mode, readonly state, selection locator, capabilities, and editor_state_id. Does not return document content.",
        "parameters": {
          "type": "object",
          "properties": {},
          "additionalProperties": false
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": "frontend_read_selection",
        "description": "Read the current Page or Edgeless selection from the focused live editor.",
        "parameters": {
          "type": "object",
          "properties": {
            "format": { "type": "string", "enum": ["text", "markdown", "structure"] },
            "limit": { "type": "integer", "minimum": 1, "maximum": 50000 },
            "neighborhood": { "type": "integer", "minimum": 0, "maximum": 20 }
          },
          "additionalProperties": false
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": "frontend_read_nodes",
        "description": "Read bounded live blocks or canvas elements by ids in the focused editor.",
        "parameters": {
          "type": "object",
          "properties": {
            "block_ids": { "type": "array", "items": { "type": "string" }, "maxItems": 50 },
            "element_ids": { "type": "array", "items": { "type": "string" }, "maxItems": 50 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 50000 }
          },
          "additionalProperties": false
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": "frontend_snapshot_document",
        "description": "Get a lightweight view from the focused editor (outline, selection_neighborhood, or viewport).",
        "parameters": {
          "type": "object",
          "properties": {
            "view": { "type": "string", "enum": ["outline", "selection_neighborhood", "viewport"] },
            "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
          },
          "required": ["view"],
          "additionalProperties": false
        }
      }
    }),
    json!({
      "type": "function",
      "function": {
        "name": DELEGATED_WRITE_TOOL,
        "description": "Apply up to 32 edit operations to the focused live document as one undoable step. First call frontend_snapshot_document or frontend_read_selection to get block id values for block_id (never pass doc_id). Supported ops: replace_text {op, block_id, old_text, new_text, occurrence?}, insert_blocks {op, parent_id?, after_block_id? | before_block_id?, markdown? | blocks?}, delete_blocks {op, block_ids}, update_block {op, block_id, props?, convert_to?}. If a block has has_inline_objects: true, replace_text cannot span inline objects (equations/references); prefer editing plain text segments only, as rewriting with insert_blocks + delete_blocks does not preserve existing inline objects. If any operation fails, nothing is written and the error returns message and current block text. Deleting more than 3 blocks (cumulatively in one turn) or a non-empty table/database returns confirmation_required with zero writes so the user can approve locally; do not split deletions across smaller batches to bypass confirmation.",
        "parameters": {
          "type": "object",
          "properties": {
            "ops": {
              "type": "array",
              "minItems": 1,
              "maxItems": 32,
              "items": {
                "type": "object",
                "properties": {
                  "op": { "type": "string", "enum": ["replace_text", "insert_blocks", "delete_blocks", "update_block"] },
                  "block_id": { "type": "string" },
                  "old_text": { "type": "string" },
                  "new_text": { "type": "string" },
                  "occurrence": { "type": "integer", "minimum": 1 },
                  "parent_id": { "type": "string" },
                  "after_id": { "type": "string" },
                  "after_block_id": { "type": "string" },
                  "before_id": { "type": "string" },
                  "before_block_id": { "type": "string" },
                  "markdown": { "type": "string" },
                  "blocks": {
                    "type": "array",
                    "items": {
                      "type": "object",
                      "properties": {
                        "kind": { "type": "string" },
                        "type": { "type": "string" },
                        "text": { "type": "string" },
                        "checked": { "type": "boolean" },
                        "language": { "type": "string" }
                      },
                      "additionalProperties": false
                    }
                  },
                  "block_ids": { "type": "array", "items": { "type": "string" }, "maxItems": 50 },
                  "props": { "type": "object" },
                  "convert_to": { "type": "string" }
                },
                "required": ["op"],
                "additionalProperties": false
              }
            }
          },
          "required": ["ops"],
          "additionalProperties": false
        }
      }
    }),
  ]
}

pub(super) fn build_delegated_topic_envelope(user_id: &str, client_id: &str, event: Value) -> Value {
  json!({
    "topic": "copilot.delegated.tool.requested",
    "room": format!("user:{user_id}:copilot:{client_id}"),
    "input": { "clientId": client_id },
    "event": event,
  })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_delegated_cancel_event(
  request_id: &str,
  run_id: &str,
  tool_call_id: &str,
  session_id: &str,
  workspace_id: &str,
  doc_id: &str,
  client_id: &str,
  editor_state_id: &str,
  reason: &str,
) -> Value {
  json!({
    "type": "cancel",
    "requestId": request_id,
    "runId": run_id,
    "toolCallId": tool_call_id,
    "sessionId": session_id,
    "workspaceId": workspace_id,
    "docId": doc_id,
    "clientId": client_id,
    "editorStateId": editor_state_id,
    "reason": reason,
  })
}

struct PendingGuard {
  spi: Arc<DelegatedEditorService>,
  request_id: String,
  resolved_or_timed_out: bool,
}

impl Drop for PendingGuard {
  fn drop(&mut self) {
    if let Some(pending) = self.spi.remove_pending_request(&self.request_id)
      && !self.resolved_or_timed_out
    {
      let spi = Arc::clone(&self.spi);
      let envelope = build_delegated_topic_envelope(
        &pending.user_id,
        &pending.client_id,
        build_delegated_cancel_event(
          &self.request_id,
          &pending.run_id,
          &pending.tool_call_id,
          &pending.session_id,
          &pending.workspace_id,
          &pending.doc_id,
          &pending.client_id,
          &pending.editor_state_id,
          "aborted",
        ),
      );
      if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
          spi.publish_delegated_event("realtime.topic.changed", envelope).await;
        });
      }
    }
  }
}

fn unavailable_error(code: &str, message: &str, retryable: bool) -> Value {
  json!({
    "error": {
      "code": code,
      "message": message,
      "retryable": retryable,
    }
  })
}

pub(super) async fn exec_delegated_tool(
  runtime: &CopilotRuntime,
  ctx: &ToolExecContext<'_>,
  tool_call: &UpstreamToolCall,
  args: &Value,
) -> Value {
  let Some(spi) = runtime.delegated_spi() else {
    return unavailable_error(
      "FRONTEND_UNAVAILABLE",
      "No focused editor is available for this session.",
      true,
    );
  };
  let Some(lease) = spi.select_active_lease(
    ctx.user_id,
    ctx.session_id,
    ctx.workspace_id,
    ctx.doc_id,
    &tool_call.name,
  ) else {
    return unavailable_error(
      "FRONTEND_UNAVAILABLE",
      "No focused editor is available for this session.",
      true,
    );
  };

  let action = if tool_call.name == DELEGATED_WRITE_TOOL {
    "Doc.Update"
  } else {
    "Doc.Read"
  };
  if let Err(err) = verify_delegated_access(
    runtime,
    &lease.user_id,
    &lease.workspace_id,
    &lease.doc_id,
    &lease.session_id,
    action,
  )
  .await
  {
    return json!({ "error": sanitize_tool_error(&tool_call.name, &err) });
  }

  let request_id = Uuid::new_v4().to_string();
  let run_id = Uuid::parse_str(ctx.message_id)
    .map(|u| u.to_string())
    .unwrap_or_else(|_| Uuid::new_v4().to_string());
  let tool_call_id = if tool_call.id.trim().is_empty() {
    Uuid::new_v4().to_string()
  } else {
    tool_call.id.clone()
  };
  let deadline_at = Utc::now().timestamp_millis() + DELEGATED_TOOL_TIMEOUT.as_millis() as i64;
  let (tx, rx) = tokio::sync::oneshot::channel::<Value>();
  spi.insert_pending_request(
    request_id.clone(),
    PendingDelegatedRequest {
      user_id: lease.user_id.clone(),
      connection_id: lease.connection_id.clone(),
      run_id: run_id.clone(),
      tool_call_id: tool_call_id.clone(),
      session_id: lease.session_id.clone(),
      workspace_id: lease.workspace_id.clone(),
      doc_id: lease.doc_id.clone(),
      client_id: lease.client_id.clone(),
      editor_state_id: lease.editor_state_id.clone(),
      tx,
    },
  );
  let mut guard = PendingGuard {
    spi: Arc::clone(&spi),
    request_id: request_id.clone(),
    resolved_or_timed_out: false,
  };

  spi
    .publish_delegated_event(
      "realtime.topic.changed",
      build_delegated_topic_envelope(
        &lease.user_id,
        &lease.client_id,
        json!({
          "type": "request",
          "requestId": request_id,
          "runId": run_id,
          "toolCallId": tool_call_id,
          "sessionId": lease.session_id,
          "workspaceId": lease.workspace_id,
          "docId": lease.doc_id,
          "clientId": lease.client_id,
          "editorStateId": lease.editor_state_id,
          "tool": tool_call.name,
          "args": args,
          "deadlineAt": deadline_at,
        }),
      ),
    )
    .await;

  let outcome = tokio::time::timeout(DELEGATED_TOOL_TIMEOUT, rx).await;
  guard.resolved_or_timed_out = true;
  let _ = spi.remove_pending_request(&request_id);
  match outcome {
    Ok(Ok(response)) => {
      if let Some(err) = response.get("error").filter(|v| !v.is_null()) {
        return json!({ "error": err });
      }
      let result = response.get("result").cloned().unwrap_or(Value::Null);
      if matches!(
        tool_call.name.as_str(),
        "frontend_get_editor_state" | DELEGATED_WRITE_TOOL
      ) || !result.is_object()
      {
        return result;
      }
      let mut obj = result.as_object().cloned().unwrap_or_default();
      obj.insert(
        "source".to_owned(),
        json!({
          "type": "document",
          "workspace_id": lease.workspace_id,
          "doc_id": lease.doc_id,
          "revision": lease.editor_state_id,
        }),
      );
      Value::Object(obj)
    }
    Ok(Err(_)) => unavailable_error(
      "FRONTEND_DISCONNECTED",
      "The focused editor disconnected during the read.",
      true,
    ),
    Err(_) => {
      spi
        .publish_delegated_event(
          "realtime.topic.changed",
          build_delegated_topic_envelope(
            &lease.user_id,
            &lease.client_id,
            build_delegated_cancel_event(
              &request_id,
              &run_id,
              &tool_call_id,
              &lease.session_id,
              &lease.workspace_id,
              &lease.doc_id,
              &lease.client_id,
              &lease.editor_state_id,
              "timeout",
            ),
          ),
        )
        .await;
      unavailable_error(
        "FRONTEND_TIMEOUT",
        "The focused editor did not respond before the deadline.",
        true,
      )
    }
  }
}

async fn verify_delegated_access(
  runtime: &CopilotRuntime,
  user_id: &str,
  workspace_id: &str,
  doc_id: &str,
  session_id: &str,
  action: &str,
) -> Result<(), DomainError> {
  let db = runtime.db()?;
  let mut tx = db
    .begin_tiered(WorkloadTier::InteractiveRead)
    .await
    .map_err(|err| DomainError::Internal(format!("begin verify delegated tool access: {err}")))?;
  let mode = runtime
    .validate_session_resource_in_tx(
      tx.tx_mut(),
      user_id,
      workspace_id,
      Some(doc_id),
      Some(action),
      &[session_id.to_owned()],
    )
    .await?;
  if mode == CopilotScopeMode::Canonical {
    super::assert_workspace_ai_access(tx.tx_mut(), workspace_id, user_id).await?;
  }
  let _ = tx.rollback().await;
  Ok(())
}

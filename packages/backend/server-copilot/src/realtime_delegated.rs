//! Delegated editor lease selection, response matching, cross-instance sync,
//! and connection disconnect cleanup for [`DelegatedEditorService`].

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
  DelegatedEditorService,
  delegated_exec::{
    DELEGATED_TOOLS, DelegatedToolRespondInput, build_delegated_cancel_event, build_delegated_topic_envelope,
    check_fields,
  },
};
use server_types::DomainError;

pub(super) const DELEGATED_LEASE_TTL_MS: i64 = 30_000;
pub(super) const MAX_DELEGATED_LEASES: usize = 4_096;
pub(super) const MAX_DELEGATED_LEASES_PER_USER: usize = 16;
pub(super) const MAX_DELEGATED_RESULT_BYTES: usize = 512 * 1024;
pub(super) const ALLOWED_DELEGATED_CAPABILITIES: &[&str] = DELEGATED_TOOLS;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DelegatedEditorLease {
  pub user_id: String,
  pub connection_id: String,
  pub client_id: String,
  pub session_id: String,
  pub workspace_id: String,
  pub doc_id: String,
  pub editor_state_id: String,
  pub mode: String,
  pub readonly: bool,
  pub focused: bool,
  pub capabilities: Vec<String>,
  pub expires_at: i64,
}

pub(super) struct PendingDelegatedRequest {
  pub user_id: String,
  pub connection_id: String,
  pub run_id: String,
  pub tool_call_id: String,
  pub session_id: String,
  pub workspace_id: String,
  pub doc_id: String,
  pub client_id: String,
  pub editor_state_id: String,
  pub tx: tokio::sync::oneshot::Sender<Value>,
}

pub(super) fn validate_delegated_tool_response_input(input: &Value) -> Result<DelegatedToolRespondInput, DomainError> {
  let parsed: DelegatedToolRespondInput =
    serde_json::from_value(input.clone()).map_err(|_| DomainError::Validation("invalid tool response".into()))?;
  if Uuid::parse_str(&parsed.request_id).is_err() || Uuid::parse_str(&parsed.run_id).is_err() {
    return Err(DomainError::Validation("invalid requestId or runId".into()));
  }
  check_fields(&[
    ("toolCallId", &parsed.tool_call_id, 256),
    ("sessionId", &parsed.session_id, 256),
    ("workspaceId", &parsed.workspace_id, 256),
    ("docId", &parsed.doc_id, 256),
    ("clientId", &parsed.client_id, 128),
    ("editorStateId", &parsed.editor_state_id, 128),
  ])?;
  if let Some(next) = parsed.result.as_ref().and_then(new_editor_state_id) {
    check_fields(&[("result.newEditorStateId", next, 128)])?;
  }
  if parsed.result.is_some() == parsed.error.is_some() {
    return Err(DomainError::Validation(
      "Exactly one of result or error is required.".into(),
    ));
  }
  if let Some(ref err) = parsed.error {
    check_fields(&[("error.code", &err.code, 64)])?;
    if err.message.len() > 500 {
      return Err(DomainError::Validation("invalid error.message".into()));
    }
  }
  if let Some(ref res) = parsed.result
    && serde_json::to_vec(res).map_or(true, |b| b.len() > MAX_DELEGATED_RESULT_BYTES)
  {
    return Err(DomainError::Validation("Delegated tool result is too large.".into()));
  }
  Ok(parsed)
}

/// Returns the editor state id that a write tool result reports after its commit.
fn new_editor_state_id(result: &Value) -> Option<&str> {
  result
    .get("newEditorStateId")
    .or_else(|| result.get("new_editor_state_id"))
    .and_then(Value::as_str)
}

impl DelegatedEditorService {
  pub(super) fn select_active_lease(
    &self,
    user_id: &str,
    session_id: &str,
    workspace_id: &str,
    doc_id: Option<&str>,
    tool: &str,
  ) -> Option<DelegatedEditorLease> {
    let mut guard = self.leases.lock().ok()?;
    let now_ms = Utc::now().timestamp_millis();
    guard.retain(|_, v| v.expires_at > now_ms);
    guard
      .values()
      .filter(|l| {
        l.user_id == user_id
          && l.session_id == session_id
          && l.workspace_id == workspace_id
          && l.focused
          && doc_id.is_none_or(|d| l.doc_id == d)
          && l.capabilities.iter().any(|c| c == tool)
      })
      .max_by_key(|l| l.expires_at)
      .cloned()
  }

  pub(super) fn insert_pending_request(&self, request_id: String, req: PendingDelegatedRequest) {
    if let Ok(mut guard) = self.pending.lock() {
      guard.insert(request_id, req);
    }
  }

  pub(super) fn remove_pending_request(&self, request_id: &str) -> Option<PendingDelegatedRequest> {
    self.pending.lock().ok().and_then(|mut guard| guard.remove(request_id))
  }

  pub(super) fn release_delegated_lease_local(&self, user_id: &str, client_id: &str, editor_state_id: &str) {
    let key = format!("{user_id}:{client_id}");
    if let Ok(mut guard) = self.leases.lock()
      && guard.get(&key).is_some_and(|l| l.editor_state_id == editor_state_id)
    {
      guard.remove(&key);
    }
    if let Ok(mut pending) = self.pending.lock() {
      let cancel_ids: Vec<String> = pending
        .iter()
        .filter(|(_, req)| {
          req.user_id == user_id && req.client_id == client_id && req.editor_state_id == editor_state_id
        })
        .map(|(k, _)| k.clone())
        .collect();
      for rid in cancel_ids {
        if let Some(req) = pending.remove(&rid) {
          let _ = req.tx.send(json!({
            "error": {
              "code": "FRONTEND_DISCONNECTED",
              "message": "The focused editor lease was released during the read.",
              "retryable": true,
            }
          }));
        }
      }
    }
  }

  pub(super) fn receive_delegated_tool_response(
    &self,
    user_id: &str,
    parsed: &DelegatedToolRespondInput,
    raw_input: &Value,
  ) -> bool {
    let Ok(mut guard) = self.pending.lock() else {
      return false;
    };
    let matches = guard.get(&parsed.request_id).is_some_and(|req| {
      let result_state_ok = parsed.result.as_ref().and_then(Value::as_object).is_none_or(|obj| {
        obj
          .get("editor_state_id")
          .or_else(|| obj.get("editorStateId"))
          .and_then(Value::as_str)
          .is_none_or(|s| s == req.editor_state_id)
      });
      req.user_id == user_id
        && req.run_id == parsed.run_id
        && req.tool_call_id == parsed.tool_call_id
        && req.session_id == parsed.session_id
        && req.workspace_id == parsed.workspace_id
        && req.doc_id == parsed.doc_id
        && req.client_id == parsed.client_id
        && req.editor_state_id == parsed.editor_state_id
        && result_state_ok
    });
    if matches && let Some(req) = guard.remove(&parsed.request_id) {
      if let Some(next) = parsed.result.as_ref().and_then(new_editor_state_id)
        && let Ok(mut leases) = self.leases.lock()
        && let Some(lease) = leases
          .get_mut(&format!("{}:{}", req.user_id, req.client_id))
          .filter(|l| l.editor_state_id == req.editor_state_id)
      {
        lease.editor_state_id = next.to_owned();
      }
      let _ = req.tx.send(raw_input.clone());
      true
    } else {
      false
    }
  }

  pub fn handle_remote_delegated_lease_upserted(&self, payload: Value) {
    let Ok(lease) = serde_json::from_value::<DelegatedEditorLease>(payload) else {
      return;
    };
    let now_ms = Utc::now().timestamp_millis();
    if lease.expires_at <= now_ms || lease.user_id.is_empty() || lease.client_id.is_empty() {
      return;
    }
    if !lease.connection_id.is_empty()
      && let Ok(mut dead) = self.disconnected_conns.lock()
    {
      dead.retain(|(_, ts)| now_ms.saturating_sub(*ts) < 60_000);
      if dead.iter().any(|(cid, _)| cid == &lease.connection_id) {
        return;
      }
    }
    let key = format!("{}:{}", lease.user_id, lease.client_id);
    if let Ok(mut guard) = self.leases.lock() {
      guard.retain(|_, v| v.expires_at > now_ms);
      if guard.contains_key(&key)
        || (guard.len() < MAX_DELEGATED_LEASES
          && guard.values().filter(|v| v.user_id == lease.user_id).count() < MAX_DELEGATED_LEASES_PER_USER)
      {
        guard.insert(key, lease);
      }
    }
  }

  pub fn handle_remote_delegated_lease_released(&self, payload: Value) {
    let Some(user_id) = payload.get("userId").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
      return;
    };
    let Some(client_id) = payload
      .get("clientId")
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty())
    else {
      return;
    };
    let Some(editor_state_id) = payload
      .get("editorStateId")
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty())
    else {
      return;
    };
    self.release_delegated_lease_local(user_id, client_id, editor_state_id);
  }

  pub fn handle_remote_delegated_tool_responded(&self, payload: Value) {
    let Some(user_id) = payload.get("userId").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
      return;
    };
    let Some(response) = payload.get("response") else {
      return;
    };
    let Ok(parsed) = validate_delegated_tool_response_input(response) else {
      return;
    };
    let _ = self.receive_delegated_tool_response(user_id, &parsed, response);
  }

  pub fn handle_connection_disconnected(&self, connection_id: &str) {
    if connection_id.is_empty() {
      return;
    }
    let now_ms = Utc::now().timestamp_millis();
    if let Ok(mut dead) = self.disconnected_conns.lock() {
      dead.retain(|(_, ts)| now_ms.saturating_sub(*ts) < 60_000);
      if !dead.iter().any(|(cid, _)| cid == connection_id) {
        if dead.len() >= 512 {
          dead.pop_front();
        }
        dead.push_back((connection_id.to_owned(), now_ms));
      }
    }
    if let Ok(mut guard) = self.leases.lock() {
      guard.retain(|_, v| v.connection_id != connection_id);
    }
    let mut cancelled = Vec::new();
    if let Ok(mut pending) = self.pending.lock() {
      let ids: Vec<String> = pending
        .iter()
        .filter(|(_, req)| req.connection_id == connection_id)
        .map(|(k, _)| k.clone())
        .collect();
      for rid in ids {
        if let Some(req) = pending.remove(&rid) {
          cancelled.push((rid, req));
        }
      }
    }
    if cancelled.is_empty() {
      return;
    }
    let event_bus = self.event_bus_cloned();
    let mut envelopes = Vec::with_capacity(cancelled.len());
    for (rid, req) in cancelled {
      let envelope = build_delegated_topic_envelope(
        &req.user_id,
        &req.client_id,
        build_delegated_cancel_event(
          &rid,
          &req.run_id,
          &req.tool_call_id,
          &req.session_id,
          &req.workspace_id,
          &req.doc_id,
          &req.client_id,
          &req.editor_state_id,
          "disconnect",
        ),
      );
      let _ = req.tx.send(json!({
        "error": {
          "code": "FRONTEND_DISCONNECTED",
          "message": "The focused editor disconnected during the read.",
          "retryable": true,
        }
      }));
      envelopes.push(envelope);
    }
    if let Some(bus) = event_bus
      && let Ok(handle) = tokio::runtime::Handle::try_current()
    {
      handle.spawn(async move {
        for envelope in envelopes {
          let _ = bus.publish_event("realtime.topic.changed", envelope, None).await;
        }
      });
    }
  }
}

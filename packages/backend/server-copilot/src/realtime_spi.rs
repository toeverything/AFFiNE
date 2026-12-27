use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use server_db::WorkloadTier;
use server_domain::events::EventBusPublisher;
use server_spi::CopilotRealtimeSpi;

use super::{
  CopilotRuntime,
  delegated_exec::{DELEGATED_WRITE_TOOL, DelegatedEditorReleaseInput, DelegatedEditorUpsertInput, check_fields},
  realtime_delegated::{
    ALLOWED_DELEGATED_CAPABILITIES, DELEGATED_LEASE_TTL_MS, DelegatedEditorLease, MAX_DELEGATED_LEASES,
    MAX_DELEGATED_LEASES_PER_USER, PendingDelegatedRequest, validate_delegated_tool_response_input,
  },
};
use server_types::DomainError;

#[derive(Default)]
pub struct DelegatedEditorService {
  runtime: OnceLock<Arc<CopilotRuntime>>,
  event_bus: OnceLock<Arc<dyn EventBusPublisher>>,
  pub(super) leases: Mutex<HashMap<String, DelegatedEditorLease>>,
  pub(super) pending: Mutex<HashMap<String, PendingDelegatedRequest>>,
  pub(super) disconnected_conns: Mutex<std::collections::VecDeque<(String, i64)>>,
}

impl DelegatedEditorService {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn bind(
    &self,
    runtime: Arc<CopilotRuntime>,
    event_bus: Option<Arc<dyn EventBusPublisher>>,
  ) -> Result<(), DomainError> {
    self
      .runtime
      .set(runtime)
      .map_err(|_| DomainError::Conflict("copilot realtime SPI already bound".into()))?;
    if let Some(bus) = event_bus {
      let _ = self.event_bus.set(bus);
    }
    Ok(())
  }

  fn runtime(&self) -> Result<&Arc<CopilotRuntime>, DomainError> {
    self
      .runtime
      .get()
      .ok_or_else(|| DomainError::Forbidden("Copilot is disabled.".into()))
  }

  pub(super) fn event_bus_cloned(&self) -> Option<Arc<dyn EventBusPublisher>> {
    self.event_bus.get().cloned()
  }

  #[cfg(test)]
  pub(super) fn bind_test_event_bus(&self, bus: Arc<dyn EventBusPublisher>) {
    let _ = self.event_bus.set(bus);
  }

  async fn publish_event(&self, event: &str, payload: Value) {
    if let Some(bus) = self.event_bus.get() {
      let _ = bus.publish_event(event, payload, None).await;
    }
  }

  pub(super) async fn publish_delegated_event(&self, event: &str, payload: Value) {
    self.publish_event(event, payload).await;
  }
}

#[async_trait]
impl CopilotRealtimeSpi for DelegatedEditorService {
  async fn delegated_editor_upsert(
    &self,
    user_id: &str,
    connection_id: &str,
    input: Value,
  ) -> Result<Value, DomainError> {
    if user_id.is_empty() || connection_id.is_empty() {
      return Err(DomainError::Validation("INVALID_DELEGATED_EDITOR_SESSION".into()));
    }
    let mut parsed: DelegatedEditorUpsertInput =
      serde_json::from_value(input).map_err(|_| DomainError::Validation("INVALID_DELEGATED_EDITOR_SESSION".into()))?;
    check_fields(&[
      ("clientId", &parsed.client_id, 128),
      ("editorStateId", &parsed.editor_state_id, 128),
      ("sessionId", &parsed.session_id, 256),
      ("workspaceId", &parsed.workspace_id, 256),
      ("docId", &parsed.doc_id, 256),
    ])?;
    if !matches!(parsed.mode.as_str(), "page" | "edgeless")
      || parsed.capabilities.len() > ALLOWED_DELEGATED_CAPABILITIES.len()
      || parsed
        .capabilities
        .iter()
        .any(|c| !ALLOWED_DELEGATED_CAPABILITIES.contains(&c.as_str()))
    {
      return Err(DomainError::Validation("INVALID_DELEGATED_EDITOR_SESSION".into()));
    }

    let runtime = self.runtime()?;
    let db = runtime.db()?;
    let mut tx = db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin verify delegated session: {err}")))?;
    let session_exists: bool = sqlx::query_scalar(
      "SELECT EXISTS( \
         SELECT 1 FROM ai_sessions_metadata \
         WHERE id = $1 AND user_id = $2 AND workspace_id = $3 AND doc_id = $4 AND deleted_at IS NULL \
       )",
    )
    .bind(&parsed.session_id)
    .bind(user_id)
    .bind(&parsed.workspace_id)
    .bind(&parsed.doc_id)
    .fetch_one(&mut **tx.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("verify delegated session: {err}")))?;
    if !session_exists {
      let _ = tx.rollback().await;
      return Err(DomainError::Validation("INVALID_DELEGATED_EDITOR_SESSION".into()));
    }
    if parsed.readonly {
      parsed.capabilities.retain(|c| c != DELEGATED_WRITE_TOOL);
    }
    let session_ids = std::slice::from_ref(&parsed.session_id);
    let doc = Some(parsed.doc_id.as_str());
    let mut mode = None;
    if parsed.capabilities.iter().any(|c| c == DELEGATED_WRITE_TOOL) {
      match runtime
        .validate_session_resource_in_tx(
          tx.tx_mut(),
          user_id,
          &parsed.workspace_id,
          doc,
          Some("Doc.Update"),
          session_ids,
        )
        .await
      {
        Ok(write_mode) => mode = Some(write_mode),
        Err(DomainError::Forbidden(_)) => parsed.capabilities.retain(|c| c != DELEGATED_WRITE_TOOL),
        Err(err) => return Err(err),
      }
    }
    let mode = match mode {
      Some(mode) => mode,
      None => {
        runtime
          .validate_session_resource_in_tx(
            tx.tx_mut(),
            user_id,
            &parsed.workspace_id,
            doc,
            Some("Doc.Read"),
            session_ids,
          )
          .await?
      }
    };
    if mode == server_spi::CopilotScopeMode::Canonical {
      super::access_scope::assert_workspace_ai_access(tx.tx_mut(), &parsed.workspace_id, user_id).await?;
    }
    let _ = tx.rollback().await;

    let expires_at = Utc::now().timestamp_millis() + DELEGATED_LEASE_TTL_MS;
    let lease = DelegatedEditorLease {
      user_id: user_id.to_owned(),
      connection_id: connection_id.to_owned(),
      client_id: parsed.client_id.clone(),
      session_id: parsed.session_id,
      workspace_id: parsed.workspace_id,
      doc_id: parsed.doc_id,
      editor_state_id: parsed.editor_state_id,
      mode: parsed.mode,
      readonly: parsed.readonly,
      focused: parsed.focused,
      capabilities: parsed.capabilities,
      expires_at,
    };
    let key = format!("{user_id}:{}", parsed.client_id);
    if let Ok(mut guard) = self.leases.lock() {
      let now_ms = Utc::now().timestamp_millis();
      guard.retain(|_, v| v.expires_at > now_ms);
      if !guard.contains_key(&key)
        && (guard.len() >= MAX_DELEGATED_LEASES
          || guard.values().filter(|v| v.user_id == user_id).count() >= MAX_DELEGATED_LEASES_PER_USER)
      {
        return Err(DomainError::RateLimited(
          "too many active delegated editor leases".into(),
        ));
      }
      guard.insert(key, lease.clone());
    }
    if let Ok(val) = serde_json::to_value(&lease) {
      self.publish_event("copilot.delegated.editor.upserted", val).await;
    }
    Ok(json!({ "ok": true, "expiresAt": expires_at, "capabilities": lease.capabilities }))
  }

  async fn delegated_editor_release(&self, user_id: &str, input: Value) -> Result<Value, DomainError> {
    let parsed: DelegatedEditorReleaseInput =
      serde_json::from_value(input).map_err(|_| DomainError::Validation("invalid release payload".into()))?;
    check_fields(&[
      ("clientId", &parsed.client_id, 128),
      ("editorStateId", &parsed.editor_state_id, 128),
    ])?;
    if !user_id.is_empty() {
      self.release_delegated_lease_local(user_id, &parsed.client_id, &parsed.editor_state_id);
      self
        .publish_event(
          "copilot.delegated.editor.released",
          json!({
            "userId": user_id,
            "clientId": parsed.client_id,
            "editorStateId": parsed.editor_state_id,
          }),
        )
        .await;
    }
    Ok(json!({ "ok": true }))
  }

  async fn delegated_tool_respond(&self, user_id: &str, input: Value) -> Result<Value, DomainError> {
    let parsed = validate_delegated_tool_response_input(&input)?;
    if user_id.is_empty() {
      return Ok(json!({ "accepted": false }));
    }
    let accepted = self.receive_delegated_tool_response(user_id, &parsed, &input);
    self
      .publish_event(
        "copilot.delegated.tool.responded",
        json!({ "userId": user_id, "response": input }),
      )
      .await;
    Ok(json!({ "accepted": accepted }))
  }

  fn on_remote_delegated_lease_upserted(&self, payload: Value) {
    self.handle_remote_delegated_lease_upserted(payload);
  }

  fn on_remote_delegated_lease_released(&self, payload: Value) {
    self.handle_remote_delegated_lease_released(payload);
  }

  fn on_remote_delegated_tool_responded(&self, payload: Value) {
    self.handle_remote_delegated_tool_responded(payload);
  }

  fn on_connection_disconnected(&self, connection_id: &str) {
    self.handle_connection_disconnected(connection_id);
  }
}

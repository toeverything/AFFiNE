use std::{convert::Infallible, sync::Arc};

use axum::response::sse::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::warn;
use zeroize::Zeroizing;

use super::{
  ByokEndpoint, CopilotMessageRole, CopilotRuntime, build_upstream_http_client, build_upstream_request,
  build_upstream_request_with_schema,
  protocol::TokenUsage,
  read_bounded_error_text, resolve_protocol, sanitize_byok_error,
  upstream_stream::{UpstreamSseReader, UpstreamStreamError},
};
use server_types::DomainError;

const MAX_ACCUMULATED_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CopilotStreamEvent {
  Delta { content: String },
  Done { message_id: String, content: String },
  Error { message: String },
}

#[derive(Clone, Copy)]
pub enum StreamMode {
  Text,
  Object,
  Action,
  Images,
}

impl StreamMode {
  pub(super) fn feature_kind(self, is_image_action: bool) -> &'static str {
    if is_image_action || matches!(self, Self::Images) {
      "image"
    } else if matches!(self, Self::Action) {
      "action"
    } else {
      "chat"
    }
  }
}

pub(super) const KNOWN_ACTION_IDS: &[&str] = &[
  "mindmap.generate",
  "slides.outline",
  "image.filter.sketch",
  "image.filter.clay",
  "image.filter.anime",
  "image.filter.pixel",
];

pub struct StreamTarget {
  pub base_url: String,
  pub byok_endpoint: Option<ByokEndpoint>,
  pub api_key: Zeroizing<String>,
  pub provider: String,
  pub model: String,
  pub using_byok: bool,
  pub provider_source: &'static str,
  pub requires_unlimited_copilot: bool,
  pub prompt_reasoning_effort: Option<&'static str>,
}

pub async fn stream_upstream_completion(
  runtime: Arc<CopilotRuntime>,
  session_id: String,
  user_id: String,
  target: StreamTarget,
  messages: Vec<Value>,
  tx: mpsc::Sender<Result<Event, Infallible>>,
) {
  let client = match build_upstream_http_client(&runtime, &target).await {
    Ok(client) => client,
    Err(err) => {
      let _ = send_event(
        &tx,
        &CopilotStreamEvent::Error {
          message: err.to_string(),
        },
      )
      .await;
      return;
    }
  };
  let protocol = match resolve_protocol(&target.provider, target.byok_endpoint.as_ref(), &target.model) {
    Ok(p) => p,
    Err(err) => {
      let _ = send_event(
        &tx,
        &CopilotStreamEvent::Error {
          message: err.to_string(),
        },
      )
      .await;
      return;
    }
  };
  let req = match build_upstream_request(&client, &target, protocol, &messages) {
    Ok(r) => r,
    Err(err) => {
      let _ = send_event(
        &tx,
        &CopilotStreamEvent::Error {
          message: err.to_string(),
        },
      )
      .await;
      return;
    }
  };
  let response = match req.send().await {
    Ok(resp) => resp,
    Err(err) => {
      let msg = sanitize_byok_error(&err.to_string(), Some(target.api_key.as_str()));
      warn!(provider = %target.provider, error = %msg, "copilot upstream request failed");
      let _ = send_event(
        &tx,
        &CopilotStreamEvent::Error {
          message: "upstream provider request failed".to_string(),
        },
      )
      .await;
      return;
    }
  };
  if !response.status().is_success() {
    let status = response.status();
    let sanitized = read_bounded_error_text(response, Some(target.api_key.as_str())).await;
    warn!(
      provider = %target.provider,
      status = %status.as_u16(),
      body = %sanitized,
      "copilot upstream returned non-2xx status"
    );
    let _ = send_event(
      &tx,
      &CopilotStreamEvent::Error {
        message: format!("upstream provider error (status {})", status.as_u16()),
      },
    )
    .await;
    return;
  }

  let mut accumulated = String::new();
  let mut reader = UpstreamSseReader::new(response, protocol, target.api_key.as_str());
  loop {
    let Some(next) = reader.next_chunk_until_closed(tx.closed(), || tx.is_closed()).await else {
      return;
    };
    let parsed = match next {
      Ok(Some(chunk)) => chunk,
      Ok(None) => break,
      Err(UpstreamStreamError::Transport(msg)) => {
        warn!(provider = %target.provider, error = %msg, "copilot upstream stream read failed");
        let _ = send_event(
          &tx,
          &CopilotStreamEvent::Error {
            message: "upstream provider stream interrupted".to_string(),
          },
        )
        .await;
        return;
      }
      Err(UpstreamStreamError::LineTooLong) => {
        let _ = send_event(
          &tx,
          &CopilotStreamEvent::Error {
            message: "copilot upstream SSE line exceeded maximum size".to_string(),
          },
        )
        .await;
        return;
      }
      Err(UpstreamStreamError::BudgetExceeded) => {
        let _ = send_event(
          &tx,
          &CopilotStreamEvent::Error {
            message: "copilot upstream response exceeded maximum size".to_string(),
          },
        )
        .await;
        return;
      }
      Err(UpstreamStreamError::ProviderError(message)) => {
        let _ = send_event(&tx, &CopilotStreamEvent::Error { message }).await;
        return;
      }
    };
    if let Some(delta) = parsed.delta {
      if accumulated.len().saturating_add(delta.len()) > MAX_ACCUMULATED_BYTES {
        let _ = send_event(
          &tx,
          &CopilotStreamEvent::Error {
            message: "copilot upstream response exceeded maximum size".to_string(),
          },
        )
        .await;
        return;
      }
      accumulated.push_str(&delta);
      if !send_event(&tx, &CopilotStreamEvent::Delta { content: delta }).await {
        return;
      }
    }
  }
  let finished = reader.is_finished();

  if tx.is_closed() {
    return;
  }
  if !finished {
    let _ = send_event(
      &tx,
      &CopilotStreamEvent::Error {
        message: "copilot upstream stream ended prematurely".to_string(),
      },
    )
    .await;
    return;
  }
  match runtime
    .append_message(
      &session_id,
      &user_id,
      CopilotMessageRole::Assistant,
      &accumulated,
      None,
      Some(json!({ "model": target.model, "provider": target.provider })),
    )
    .await
  {
    Ok(saved) => {
      let _ = send_event(
        &tx,
        &CopilotStreamEvent::Done {
          message_id: saved.id,
          content: saved.content,
        },
      )
      .await;
    }
    Err(err) => {
      warn!(session_id = %session_id, error = %err, "failed to persist assistant message");
      let _ = send_event(
        &tx,
        &CopilotStreamEvent::Error {
          message: "failed to persist assistant response".to_string(),
        },
      )
      .await;
    }
  }
}

async fn send_event(tx: &mpsc::Sender<Result<Event, Infallible>>, payload: &CopilotStreamEvent) -> bool {
  let Ok(data) = serde_json::to_string(payload) else {
    return false;
  };
  tx.send(Ok(Event::default().data(data))).await.is_ok()
}

pub(super) async fn collect_action_text(
  runtime: &CopilotRuntime,
  target: &StreamTarget,
  messages: &[Value],
  json_schema: Option<&Value>,
) -> Result<(String, TokenUsage), DomainError> {
  let client = build_upstream_http_client(runtime, target).await?;
  let protocol = resolve_protocol(&target.provider, target.byok_endpoint.as_ref(), &target.model)?;
  let response = build_upstream_request_with_schema(&client, target, protocol, messages, json_schema)?
    .send()
    .await
    .map_err(|err| {
      let msg = sanitize_byok_error(&err.to_string(), Some(target.api_key.as_str()));
      warn!(provider = %target.provider, error = %msg, "copilot action upstream request failed");
      DomainError::Internal("copilot_failed_to_generate_text".to_owned())
    })?;
  if !response.status().is_success() {
    let status = response.status().as_u16();
    return Err(DomainError::Internal(format!(
      "copilot_provider_side_error:{}:http:status {status}",
      target.provider
    )));
  }

  let mut accumulated = String::new();
  let mut usage = TokenUsage::default();
  let mut reader = UpstreamSseReader::new(response, protocol, target.api_key.as_str());
  while let Some(parsed) = reader.next_chunk().await.map_err(|err| match err {
    UpstreamStreamError::ProviderError(sanitized) => DomainError::Internal(format!(
      "copilot_provider_side_error:{}:stream:{sanitized}",
      target.provider
    )),
    UpstreamStreamError::Transport(_) | UpstreamStreamError::LineTooLong | UpstreamStreamError::BudgetExceeded => {
      DomainError::Internal("copilot_failed_to_generate_text".to_owned())
    }
  })? {
    if let Some(u) = parsed.usage {
      usage.update_in_round(u);
    }
    if let Some(delta) = parsed.delta {
      if accumulated.len().saturating_add(delta.len()) > MAX_ACCUMULATED_BYTES {
        return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
      }
      accumulated.push_str(&delta);
    }
  }
  Ok((accumulated, usage))
}

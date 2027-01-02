//! Multi-provider upstream protocol resolution and unified request building
//! via `llm_adapter::backend::build_http_request`.

use std::collections::BTreeMap;

use llm_adapter::{
  backend::{BackendConfig, ChatProtocol, HttpBody, SensitiveString, build_http_request},
  core::{CoreRequest, CoreToolDefinition, ReasoningConfig, resolve_reasoning_for_model},
  target::EgressPolicy,
};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};

use super::{ByokEndpoint, StreamTarget, protocol::UpstreamProtocol, protocol_messages::to_core_messages};
use server_types::DomainError;

pub fn resolve_protocol(
  provider: &str,
  byok_endpoint: Option<&ByokEndpoint>,
  model: &str,
) -> Result<UpstreamProtocol, DomainError> {
  if let Some(ByokEndpoint::OpenAiCompatible { dialect, .. }) = byok_endpoint
    && matches!(provider, "openai" | "anthropic" | "google" | "gemini")
  {
    return Ok(if dialect.as_deref() == Some("responses") {
      UpstreamProtocol::OpenAiResponses
    } else {
      UpstreamProtocol::OpenAiChatCompletions
    });
  }
  match (provider, byok_endpoint) {
    ("openai", _) => Ok(UpstreamProtocol::OpenAiChatCompletions),
    ("anthropic", Some(ByokEndpoint::ProviderDefault) | None) => Ok(UpstreamProtocol::AnthropicMessages),
    ("gemini" | "google", Some(ByokEndpoint::ProviderDefault) | None) => {
      if model.trim().is_empty() || model.chars().any(|c| matches!(c, '/' | '?' | '#')) {
        return Err(DomainError::Validation("invalid gemini model identifier".to_string()));
      }
      Ok(UpstreamProtocol::GeminiStreamGenerateContent)
    }
    _ => Err(DomainError::Validation(format!(
      "unsupported copilot streaming provider: {provider}"
    ))),
  }
}

pub(super) fn to_chat_protocol(protocol: UpstreamProtocol) -> ChatProtocol {
  match protocol {
    UpstreamProtocol::OpenAiChatCompletions => ChatProtocol::OpenaiChatCompletions,
    UpstreamProtocol::OpenAiResponses => ChatProtocol::OpenaiResponses,
    UpstreamProtocol::AnthropicMessages => ChatProtocol::AnthropicMessages,
    UpstreamProtocol::GeminiStreamGenerateContent => ChatProtocol::GeminiGenerateContent,
  }
}

pub(super) fn build_upstream_request(
  client: &Client,
  target: &StreamTarget,
  protocol: UpstreamProtocol,
  messages: &[Value],
) -> Result<RequestBuilder, DomainError> {
  build_upstream_request_with_schema(client, target, protocol, messages, None)
}

pub fn build_upstream_request_with_schema(
  client: &Client,
  target: &StreamTarget,
  protocol: UpstreamProtocol,
  messages: &[Value],
  json_schema: Option<&Value>,
) -> Result<RequestBuilder, DomainError> {
  build_upstream_request_with_tools(client, target, protocol, messages, json_schema, None)
}

pub(super) fn append_v1_path(base: &str, suffix: &str) -> String {
  let t = base.trim_end_matches('/');
  if t.ends_with("/v1") {
    format!("{t}/{suffix}")
  } else {
    format!("{t}/v1/{suffix}")
  }
}

fn normalize_protocol_base_url(protocol: UpstreamProtocol, base: &str) -> String {
  let trimmed = base.trim_end_matches('/');
  match protocol {
    UpstreamProtocol::OpenAiChatCompletions | UpstreamProtocol::OpenAiResponses => {
      if trimmed.ends_with("/v1") {
        trimmed.to_owned()
      } else {
        format!("{trimmed}/v1")
      }
    }
    UpstreamProtocol::AnthropicMessages => trimmed.strip_suffix("/v1").unwrap_or(trimmed).to_owned(),
    UpstreamProtocol::GeminiStreamGenerateContent => {
      if trimmed.ends_with("/v1beta") {
        trimmed.to_owned()
      } else {
        format!("{trimmed}/v1beta")
      }
    }
  }
}

fn to_core_tools(tools: Option<&[Value]>) -> Vec<CoreToolDefinition> {
  let Some(tools) = tools.filter(|t| !t.is_empty()) else {
    return Vec::new();
  };
  tools
    .iter()
    .filter_map(|t| {
      let f = t.get("function")?;
      let name = f.get("name")?.as_str()?.to_owned();
      let description = f.get("description").and_then(Value::as_str).map(str::to_owned);
      let parameters = f
        .get("parameters")
        .cloned()
        .unwrap_or_else(|| json!({ "type": "object" }));
      Some(CoreToolDefinition {
        name,
        description,
        parameters,
      })
    })
    .collect()
}

fn apply_chat_ordered_content(body: &mut Value, ordered_content: Vec<(usize, Vec<Value>)>) {
  let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
    return;
  };
  for (idx, blocks) in ordered_content {
    if let Some(msg) = messages.get_mut(idx) {
      msg["content"] = Value::Array(blocks);
    }
  }
}

pub fn build_upstream_request_with_tools(
  client: &Client,
  target: &StreamTarget,
  protocol: UpstreamProtocol,
  messages: &[Value],
  json_schema: Option<&Value>,
  tools: Option<&[Value]>,
) -> Result<RequestBuilder, DomainError> {
  let converted = to_core_messages(
    protocol,
    messages,
    (protocol == UpstreamProtocol::AnthropicMessages)
      .then_some(json_schema)
      .flatten(),
  )?;
  let (core_messages, chat_ordered_content) = (converted.messages, converted.chat_ordered_content);
  let reasoning = match target.byok_endpoint {
    Some(ByokEndpoint::OpenAiCompatible { .. }) => None,
    _ => target.prompt_reasoning_effort.and_then(|effort| {
      resolve_reasoning_for_model(
        &target.model,
        Some(&ReasoningConfig::default_only_effort(effort).to_value()),
      )
    }),
  };
  let core_request = CoreRequest {
    model: target.model.clone(),
    messages: core_messages,
    stream: true,
    max_tokens: (protocol == UpstreamProtocol::AnthropicMessages).then_some(4096),
    temperature: None,
    tools: to_core_tools(tools),
    tool_choice: None,
    include: None,
    reasoning,
    response_schema: (protocol != UpstreamProtocol::AnthropicMessages)
      .then_some(json_schema)
      .flatten()
      .cloned(),
    prompt_cache: None,
    parallel_tool_calls: None,
  };
  let base_url = normalize_protocol_base_url(protocol, &target.base_url);
  let config = BackendConfig {
    base_url: base_url.clone(),
    auth_token: SensitiveString::from(target.api_key.as_str()),
    request_layer: None,
    headers: BTreeMap::new(),
    no_streaming: false,
    timeout_ms: None,
    egress_policy: EgressPolicy::AllowPrivate,
  };
  let http_req = build_http_request(&config, &to_chat_protocol(protocol), &core_request, true)
    .map_err(|err| DomainError::Validation(format!("build upstream request failed: {err}")))?;
  let mut body = match &http_req.body {
    HttpBody::Json(val) => val.clone(),
    _ => return Err(DomainError::Internal("expected JSON upstream request body".to_owned())),
  };
  if protocol == UpstreamProtocol::OpenAiChatCompletions {
    if matches!(target.byok_endpoint, Some(ByokEndpoint::OpenAiCompatible { .. }))
      && let Some(obj) = body.as_object_mut()
    {
      obj.remove("stream_options");
    }
    if !chat_ordered_content.is_empty() {
      apply_chat_ordered_content(&mut body, chat_ordered_content);
    }
  }
  let url = if protocol == UpstreamProtocol::GeminiStreamGenerateContent {
    format!("{base_url}/models/{}:streamGenerateContent?alt=sse", target.model)
  } else {
    http_req.url.clone()
  };
  let mut req = client.post(&url);
  for (name, value) in &http_req.headers {
    if !name.eq_ignore_ascii_case("content-type") {
      req = req.header(name.as_str(), value.as_str());
    }
  }
  Ok(req.json(&body))
}

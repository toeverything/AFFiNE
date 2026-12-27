//! Bounded Google Gemini `streamGenerateContent` SSE adapter with SSRF
//! validation, inline audio/text part support, and secret-safe sanitization.

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use server_domain::safe_fetch::SafeFetchPolicy;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use super::{
  PROVIDER_MAX_RESPONSE_BYTES, build_ssrf_pinned_client, collect_bounded_sse_stream, read_bounded_error_text,
  sanitize_byok_error,
};
use server_types::DomainError;

pub const GEMINI_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GeminiContentPart {
  Text { text: String },
  InlineData { mime_type: String, data_base64: String },
}

impl GeminiContentPart {
  pub fn inline_bytes(mime_type: impl Into<String>, bytes: &[u8]) -> Self {
    Self::InlineData {
      mime_type: mime_type.into(),
      data_base64: BASE64.encode(bytes),
    }
  }

  fn to_wire_value(&self) -> Value {
    match self {
      Self::Text { text } => json!({ "text": text }),
      Self::InlineData { mime_type, data_base64 } => json!({
        "inlineData": {
          "mimeType": mime_type,
          "data": data_base64,
        }
      }),
    }
  }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeminiTurn {
  pub role: String,
  pub parts: Vec<GeminiContentPart>,
}

#[derive(Clone)]
pub struct GeminiStreamRequest {
  pub base_url: String,
  pub api_key: Zeroizing<String>,
  pub model: String,
  pub system_instruction: Option<String>,
  pub contents: Vec<GeminiTurn>,
  pub response_mime_type: Option<String>,
  pub response_schema: Option<Value>,
  pub policy: SafeFetchPolicy,
}

impl std::fmt::Debug for GeminiStreamRequest {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("GeminiStreamRequest")
      .field("base_url", &self.base_url)
      .field("api_key", &"[REDACTED]")
      .field("model", &self.model)
      .finish()
  }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GeminiSseEvent {
  pub delta: Option<String>,
  pub done: bool,
  pub error: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeminiStreamOutput {
  pub text: String,
  pub total_bytes: usize,
}

pub fn build_gemini_stream_url(base_url: &str, model: &str) -> Result<String, DomainError> {
  let trimmed_base = base_url.trim().trim_end_matches('/');
  if trimmed_base.is_empty() {
    return Err(DomainError::Validation("gemini base URL must not be empty".into()));
  }
  let trimmed_model = model.trim();
  if trimmed_model.is_empty() || trimmed_model.chars().any(|c| matches!(c, '/' | '?' | '#' | '\\')) {
    return Err(DomainError::Validation("invalid gemini model identifier".into()));
  }
  let prefix = if trimmed_base.ends_with("/v1beta") {
    trimmed_base.to_owned()
  } else {
    let stripped = trimmed_base.strip_suffix("/v1").unwrap_or(trimmed_base);
    format!("{stripped}/v1beta")
  };
  Ok(format!("{prefix}/models/{trimmed_model}:streamGenerateContent?alt=sse"))
}

pub fn build_gemini_stream_body(req: &GeminiStreamRequest) -> Value {
  let contents: Vec<Value> = req
    .contents
    .iter()
    .map(|turn| {
      let role = if turn.role == "assistant" || turn.role == "model" {
        "model"
      } else {
        "user"
      };
      let parts: Vec<Value> = turn.parts.iter().map(GeminiContentPart::to_wire_value).collect();
      json!({ "role": role, "parts": parts })
    })
    .collect();
  let mut body = json!({ "contents": contents });
  if let Some(system) = req
    .system_instruction
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
  {
    body["systemInstruction"] = json!({ "parts": [{ "text": system }] });
  }
  if req.response_mime_type.is_some() || req.response_schema.is_some() {
    let mut gen_cfg = serde_json::Map::new();
    if let Some(mime) = &req.response_mime_type {
      gen_cfg.insert("responseMimeType".to_owned(), Value::String(mime.clone()));
    }
    if let Some(schema) = &req.response_schema {
      gen_cfg.insert("responseSchema".to_owned(), schema.clone());
    }
    body["generationConfig"] = Value::Object(gen_cfg);
  }
  body
}

pub fn parse_gemini_sse_data(data: &str, api_key: Option<&str>) -> GeminiSseEvent {
  let Ok(parsed) = serde_json::from_str::<Value>(data) else {
    return GeminiSseEvent::default();
  };
  if let Some(err_obj) = parsed.get("error").filter(|v| !v.is_null()) {
    let raw = err_obj
      .get("message")
      .and_then(Value::as_str)
      .unwrap_or("gemini stream error");
    return GeminiSseEvent {
      error: Some(sanitize_byok_error(raw, api_key)),
      ..GeminiSseEvent::default()
    };
  }
  if let Some(block_reason) = parsed
    .pointer("/promptFeedback/blockReason")
    .and_then(Value::as_str)
    .filter(|r| !r.is_empty() && *r != "BLOCK_REASON_UNSPECIFIED")
  {
    return GeminiSseEvent {
      error: Some(format!(
        "invalid response field `gemini.promptFeedback.blockReason`: prompt blocked: {block_reason}"
      )),
      ..GeminiSseEvent::default()
    };
  }

  let mut text = String::new();
  if let Some(parts) = parsed.pointer("/candidates/0/content/parts").and_then(Value::as_array) {
    for part in parts {
      if let Some(piece) = part.get("text").and_then(Value::as_str) {
        text.push_str(piece);
      }
    }
  }
  let finish_reason = parsed
    .pointer("/candidates/0/finishReason")
    .and_then(Value::as_str)
    .filter(|r| !r.is_empty());
  let (done, error) = match finish_reason {
    Some("STOP" | "MAX_TOKENS") => (true, None),
    Some(other) => (false, Some(format!("gemini stream stopped with reason: {other}"))),
    None => (false, None),
  };
  GeminiSseEvent {
    delta: (!text.is_empty()).then_some(text),
    done,
    error,
  }
}

pub async fn stream_gemini_generate_content(
  req: &GeminiStreamRequest,
  delta_tx: Option<&mpsc::Sender<String>>,
) -> Result<GeminiStreamOutput, DomainError> {
  let url = build_gemini_stream_url(&req.base_url, &req.model)?;
  let body = build_gemini_stream_body(req);
  let client = build_ssrf_pinned_client(&url, &req.policy).await?;

  let response = client
    .post(&url)
    .header("x-goog-api-key", req.api_key.as_str())
    .json(&body)
    .send()
    .await
    .map_err(|e| {
      DomainError::Unavailable(format!(
        "gemini request failed: {}",
        sanitize_byok_error(&e.to_string(), Some(req.api_key.as_str()))
      ))
    })?;

  if !response.status().is_success() {
    let status = response.status().as_u16();
    let msg = read_bounded_error_text(response, Some(req.api_key.as_str())).await;
    if (400..500).contains(&status) && !matches!(status, 408 | 429) {
      return Err(DomainError::Validation(format!(
        "gemini upstream returned permanent status {status}: {msg}"
      )));
    }
    return Err(DomainError::Unavailable(format!(
      "gemini upstream returned status {status}: {msg}"
    )));
  }

  let max_body = req.policy.max_response_bytes.min(PROVIDER_MAX_RESPONSE_BYTES);
  let (text, total_bytes) =
    collect_bounded_sse_stream(response, "gemini", req.api_key.as_str(), max_body, delta_tx, |data| {
      let ev = parse_gemini_sse_data(data, Some(req.api_key.as_str()));
      (ev.delta, ev.done, ev.error)
    })
    .await?;
  Ok(GeminiStreamOutput { text, total_bytes })
}

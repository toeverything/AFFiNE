//! Bounded Fal image generation adapter over `server_domain::safe_fetch` with
//! redirect prohibition, response size caps, and secret-safe sanitization.

use http::{HeaderMap, HeaderValue, Method, header::AUTHORIZATION, header::CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use server_domain::safe_fetch::{SafeFetchError, SafeFetchPolicy, SafeFetchRequest, safe_fetch};
use zeroize::Zeroizing;

use super::{PROVIDER_MAX_RESPONSE_BYTES, sanitize_byok_error};
use server_types::DomainError;

pub const FAL_DEFAULT_BASE_URL: &str = "https://fal.run";

#[derive(Clone)]
pub struct FalImageRequest {
  pub base_url: String,
  pub api_key: Zeroizing<String>,
  pub model: String,
  pub prompt: String,
  pub image_size: Option<String>,
  pub num_images: Option<u32>,
  pub seed: Option<u64>,
  pub sync_mode: bool,
  pub policy: SafeFetchPolicy,
}

impl std::fmt::Debug for FalImageRequest {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("FalImageRequest")
      .field("base_url", &self.base_url)
      .field("api_key", &"[REDACTED]")
      .field("model", &self.model)
      .finish()
  }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FalGeneratedImage {
  pub url: String,
  #[serde(default)]
  pub width: Option<u32>,
  #[serde(default)]
  pub height: Option<u32>,
  #[serde(default)]
  pub content_type: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FalImageResponse {
  #[serde(default)]
  pub images: Vec<FalGeneratedImage>,
  #[serde(default)]
  pub seed: Option<u64>,
  #[serde(default)]
  pub prompt: Option<String>,
  #[serde(default)]
  pub has_nsfw_concepts: Option<Vec<bool>>,
}

pub fn build_fal_image_url(base_url: &str, model: &str) -> Result<String, DomainError> {
  let trimmed_base = base_url.trim().trim_end_matches('/');
  if trimmed_base.is_empty() {
    return Err(DomainError::Validation("fal base URL must not be empty".into()));
  }
  let trimmed_model = model.trim().trim_start_matches('/');
  if trimmed_model.is_empty()
    || trimmed_model.contains("..")
    || trimmed_model.chars().any(|c| matches!(c, '?' | '#' | '\\' | ' '))
  {
    return Err(DomainError::Validation("invalid fal model path".into()));
  }
  Ok(format!("{trimmed_base}/{trimmed_model}"))
}

pub fn build_fal_image_body(req: &FalImageRequest) -> Result<Value, DomainError> {
  if req.prompt.trim().is_empty() {
    return Err(DomainError::Validation("fal image prompt must not be empty".into()));
  }
  let mut payload = json!({
    "prompt": req.prompt,
    "sync_mode": req.sync_mode,
  });
  if let Some(size) = req.image_size.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    payload["image_size"] = Value::String(size.to_owned());
  }
  if let Some(num) = req.num_images {
    payload["num_images"] = Value::from(num.clamp(1, 4));
  }
  if let Some(seed) = req.seed {
    payload["seed"] = Value::from(seed);
  }
  Ok(payload)
}

pub fn parse_fal_image_response(body: &[u8]) -> Result<FalImageResponse, DomainError> {
  let parsed: FalImageResponse =
    serde_json::from_slice(body).map_err(|e| DomainError::Unavailable(format!("invalid fal response JSON: {e}")))?;
  if parsed.images.is_empty() {
    return Err(DomainError::Unavailable("fal response contained no images".into()));
  }
  if parsed.images.iter().any(|img| img.url.trim().is_empty()) {
    return Err(DomainError::Unavailable("fal response image URL is empty".into()));
  }
  Ok(parsed)
}

pub async fn generate_fal_images(req: &FalImageRequest) -> Result<FalImageResponse, DomainError> {
  let url = build_fal_image_url(&req.base_url, &req.model)?;
  let body_value = build_fal_image_body(req)?;
  let body_bytes =
    serde_json::to_vec(&body_value).map_err(|e| DomainError::Internal(format!("encode fal payload: {e}")))?;

  let mut headers = HeaderMap::new();
  let auth_header = HeaderValue::from_str(&format!("Key {}", req.api_key.as_str()))
    .map_err(|_| DomainError::Validation("invalid fal API key header".into()))?;
  headers.insert(AUTHORIZATION, auth_header);
  headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

  let mut policy = req.policy.clone();
  policy.max_redirects = 0;
  policy.max_response_bytes = policy.max_response_bytes.min(PROVIDER_MAX_RESPONSE_BYTES);

  let resp = safe_fetch(SafeFetchRequest {
    method: Method::POST,
    url,
    headers,
    body: Some(body_bytes),
    policy,
  })
  .await
  .map_err(|err| match err {
    SafeFetchError::InvalidUrl(_)
    | SafeFetchError::SchemeNotAllowed(_)
    | SafeFetchError::CredentialsNotAllowed
    | SafeFetchError::HostNotAllowed(_)
    | SafeFetchError::BlockedIp { .. }
    | SafeFetchError::TooManyRedirects { .. }
    | SafeFetchError::InvalidRedirectLocation(_)
    | SafeFetchError::CrossOriginBodyReplayBlocked => DomainError::Forbidden(format!(
      "fal upstream blocked: {}",
      sanitize_byok_error(&err.to_string(), Some(req.api_key.as_str()))
    )),
    SafeFetchError::ResponseTooLarge { .. } => {
      DomainError::Validation("fal response exceeded maximum body size".into())
    }
    SafeFetchError::DnsResolutionFailed { .. } | SafeFetchError::Timeout | SafeFetchError::RequestFailed(_) => {
      DomainError::Unavailable(format!(
        "fal request failed: {}",
        sanitize_byok_error(&err.to_string(), Some(req.api_key.as_str()))
      ))
    }
  })?;

  if !resp.status.is_success() {
    let snippet = sanitize_byok_error(
      &String::from_utf8_lossy(&resp.body[..resp.body.len().min(16 * 1024)]),
      Some(req.api_key.as_str()),
    );
    return Err(DomainError::Unavailable(format!(
      "fal upstream returned status {}: {snippet}",
      resp.status.as_u16()
    )));
  }

  parse_fal_image_response(&resp.body)
}

//! Image generation across OpenAI and Fal providers, normalizing outputs to
//! WebP and persisting them in the Copilot attachment bucket.

use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::StreamExt as _;
use http::{HeaderMap, Method};
use serde_json::{Value, json};
use server_domain::safe_fetch::{SafeFetchPolicy, SafeFetchRequest, safe_fetch};
use server_spi::CopilotSseFrame;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use super::{
  CopilotRuntime, FalImageRequest, IMAGE_TRANSCODE_SEM, StreamTarget, attachment_storage_key,
  build_upstream_http_client, generate_fal_images, normalize_image_to_webp, sanitize_byok_error,
  session_attachment_url,
};
use server_types::DomainError;

const MAX_IMAGE_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

async fn fetch_fal_image_bytes(
  runtime: &CopilotRuntime,
  target: &StreamTarget,
  prompt: &str,
) -> Result<Vec<u8>, DomainError> {
  let byok_policy = runtime.effective_byok_policy().await?;
  if target.using_byok
    && let Some(ref byok_ep) = target.byok_endpoint
  {
    let _ = byok_policy.admit_and_resolve(&target.provider, byok_ep).await?;
  }
  let policy = byok_policy.safe_fetch_policy_for_target(&target.provider, &target.base_url, target.using_byok);
  let resp = generate_fal_images(&FalImageRequest {
    base_url: target.base_url.clone(),
    api_key: target.api_key.clone(),
    model: target.model.clone(),
    prompt: prompt.to_owned(),
    image_size: None,
    num_images: Some(1),
    seed: None,
    sync_mode: true,
    policy,
  })
  .await?;
  let url = resp
    .images
    .first()
    .map(|img| img.url.trim())
    .filter(|u| !u.is_empty())
    .ok_or_else(|| DomainError::Internal("copilot_provider_side_error:fal:response:missing image url".to_owned()))?;
  if let Some(rest) = url.strip_prefix("data:")
    && let Some((_, b64)) = rest.split_once(";base64,")
  {
    return BASE64
      .decode(b64.trim())
      .map_err(|_| DomainError::Internal("copilot_provider_side_error:fal:decode:invalid base64".to_owned()));
  }
  // Independent strict policy for downloading Fal's returned image URL: public
  // HTTPS only, with explicit loopback override permitted solely for local tests.
  let mut dl_policy = SafeFetchPolicy {
    max_response_bytes: MAX_IMAGE_RESPONSE_BYTES,
    ..SafeFetchPolicy::default()
  };
  if let Some(override_url) = runtime.byok_policy().provider_base_url_override("fal")
    && let Ok(parsed) = url::Url::parse(override_url)
  {
    dl_policy.allow_http = true;
    dl_policy.allow_private_origins.push(parsed.origin());
  }
  let fetched = safe_fetch(SafeFetchRequest {
    method: Method::GET,
    url: url.to_owned(),
    headers: HeaderMap::new(),
    body: None,
    policy: dl_policy,
  })
  .await
  .map_err(|err| DomainError::Internal(format!("copilot_provider_side_error:fal:download:{err}")))?;
  if !fetched.status.is_success() || fetched.body.is_empty() {
    return Err(DomainError::Internal(format!(
      "copilot_provider_side_error:fal:download:status {}",
      fetched.status.as_u16()
    )));
  }
  Ok(fetched.body)
}

async fn fetch_openai_image_bytes(
  runtime: &CopilotRuntime,
  target: &StreamTarget,
  prompt: &str,
) -> Result<Vec<u8>, DomainError> {
  let client = build_upstream_http_client(runtime, target).await?;
  let url = super::protocol_build::append_v1_path(&target.base_url, "images/generations");
  let response = client
    .post(&url)
    .bearer_auth(target.api_key.as_str())
    .json(&json!({
      "model": target.model,
      "prompt": prompt,
      "response_format": "b64_json",
      "n": 1,
    }))
    .send()
    .await
    .map_err(|err| {
      let msg = sanitize_byok_error(&err.to_string(), Some(target.api_key.as_str()));
      DomainError::Internal(format!("copilot_provider_side_error:{}:request:{msg}", target.provider))
    })?;

  if !response.status().is_success() {
    let status = response.status().as_u16();
    return Err(DomainError::Internal(format!(
      "copilot_provider_side_error:{}:http:status {status}",
      target.provider
    )));
  }

  let mut buf = Vec::new();
  let mut stream = response.bytes_stream();
  while let Some(chunk) = stream.next().await {
    let bytes = chunk
      .map_err(|err| DomainError::Internal(format!("copilot_provider_side_error:{}:stream:{err}", target.provider)))?;
    if buf.len().saturating_add(bytes.len()) > MAX_IMAGE_RESPONSE_BYTES {
      return Err(DomainError::Internal(format!(
        "copilot_provider_side_error:{}:response:image response exceeds 32 MiB limit",
        target.provider
      )));
    }
    buf.extend_from_slice(&bytes);
  }
  let body: Value = serde_json::from_slice(&buf)
    .map_err(|err| DomainError::Internal(format!("copilot_provider_side_error:{}:decode:{err}", target.provider)))?;
  let b64 = body
    .get("data")
    .and_then(Value::as_array)
    .and_then(|arr| arr.first())
    .and_then(|item| item.get("b64_json"))
    .and_then(Value::as_str)
    .filter(|s| !s.is_empty())
    .ok_or_else(|| {
      DomainError::Internal(format!(
        "copilot_provider_side_error:{}:response:missing b64_json",
        target.provider
      ))
    })?
    .trim();
  BASE64.decode(b64).map_err(|_| {
    DomainError::Internal(format!(
      "copilot_provider_side_error:{}:decode:invalid base64",
      target.provider
    ))
  })
}

pub(super) async fn generate_and_store_image(
  runtime: &CopilotRuntime,
  user_id: &str,
  workspace_id: &str,
  session_id: &str,
  prompt: &str,
  target: &StreamTarget,
  persist_summary_as_content: bool,
) -> Result<(String, String), DomainError> {
  let raw_bytes = match target.provider.as_str() {
    "fal" => fetch_fal_image_bytes(runtime, target, prompt).await?,
    "openai" => fetch_openai_image_bytes(runtime, target, prompt).await?,
    other => {
      return Err(DomainError::Validation(format!(
        "unsupported copilot image provider: {other}"
      )));
    }
  };

  let permit = Arc::clone(&IMAGE_TRANSCODE_SEM)
    .acquire_owned()
    .await
    .map_err(|_| DomainError::Internal("image transcode semaphore closed".to_owned()))?;
  let (webp, key) = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, String), DomainError> {
    let _permit = permit;
    let webp = normalize_image_to_webp(&raw_bytes)?;
    let key = URL_SAFE_NO_PAD.encode(Sha256::digest(&webp));
    Ok((webp, key))
  })
  .await
  .map_err(|err| DomainError::Internal(format!("copilot image task failed: {err}")))??;

  let object_key = attachment_storage_key(workspace_id, user_id, &key);
  runtime
    .blobs()?
    .put(&object_key, webp, "image/webp")
    .await
    .map_err(|err| DomainError::Unavailable(format!("store generated image failed: {err}")))?;
  let attachment_url = session_attachment_url(session_id, workspace_id, &key, Some("generated.webp"));
  let content: String = if persist_summary_as_content {
    attachment_url.chars().take(500).collect()
  } else {
    String::new()
  };
  let saved = runtime
    .persist_assistant_turn(
      session_id,
      &content,
      Some(json!([attachment_url.clone()])),
      None,
      Some(json!({ "kind": "image", "model": target.model, "provider": target.provider })),
    )
    .await?;
  Ok((saved.id, attachment_url))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_image_stream_task(
  runtime: Arc<CopilotRuntime>,
  user_id: String,
  workspace_id: String,
  session_id: String,
  message_id: String,
  prompt: String,
  target: StreamTarget,
  tx: mpsc::Sender<Result<CopilotSseFrame, DomainError>>,
) {
  match generate_and_store_image(&runtime, &user_id, &workspace_id, &session_id, &prompt, &target, false).await {
    Ok((_saved_id, attachment_url)) => {
      let _ = tx
        .send(Ok(CopilotSseFrame::Attachment {
          id: Some(message_id),
          data: attachment_url,
        }))
        .await;
    }
    Err(err) => {
      let _ = tx.send(Err(err)).await;
    }
  }
}

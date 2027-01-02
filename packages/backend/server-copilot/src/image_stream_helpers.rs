//! Upstream message hydration (attachments to neutral `media_parts`),
//! SSRF-pinned HTTP client construction, and bounded SSE line parsing.

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use reqwest::{Client, redirect::Policy};
use serde_json::{Value, json};

use super::{CopilotMessage, CopilotRuntime, StreamTarget, attachment_storage_key, protocol::UpstreamProtocol};
use server_types::DomainError;

pub(super) const MAX_ATTACHMENT_HYDRATE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_REQUEST_ATTACHMENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_ATTACHMENTS_PER_MESSAGE: usize = 8;
const MAX_HISTORY_INPUT_BYTES: usize = 128 * 1024;

/// Builds clean standard message JSON without non-standard top-level keys.
pub(super) fn build_upstream_messages(system_prompt: Option<&str>, history: &[CopilotMessage]) -> Vec<Value> {
  let mut out = Vec::with_capacity(history.len() + 1);
  if let Some(prompt) = system_prompt.map(str::trim).filter(|s| !s.is_empty()) {
    out.push(json!({ "role": "system", "content": prompt }));
  }
  for msg in history {
    out.push(json!({
      "role": msg.role.as_str(),
      "content": msg.content,
    }));
  }
  out
}

pub enum PreloadedAttachment {
  Bytes(Vec<u8>, server_blob::ObjectMetadata),
  Oversized,
}

pub type PreloadedTurnAttachments = std::collections::HashMap<String, PreloadedAttachment>;

pub fn validate_attachment_mime_for_protocol(protocol: UpstreamProtocol, mime: &str) -> Result<(), DomainError> {
  let l = mime.to_ascii_lowercase();
  let ok = l.starts_with("text/")
    || l == "application/json"
    || match protocol {
      UpstreamProtocol::OpenAiChatCompletions => {
        l.starts_with("image/")
          || l == "application/pdf"
          || matches!(
            l.as_str(),
            "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/mpeg" | "audio/mp3"
          )
      }
      UpstreamProtocol::OpenAiResponses | UpstreamProtocol::AnthropicMessages => {
        l.starts_with("image/") || l == "application/pdf"
      }
      UpstreamProtocol::GeminiStreamGenerateContent => {
        l.starts_with("image/") || l.starts_with("audio/") || l.starts_with("video/") || l == "application/pdf"
      }
    };
  if !ok {
    return Err(DomainError::Validation(format!(
      "unsupported_attachment_mime_for_provider:{mime}"
    )));
  }
  Ok(())
}

/// Verifies current-turn attachments are readable and compatible with the
/// target upstream protocol before mutating session state or reserving billing
/// quota, returning preloaded bytes so hydration avoids a second read.
pub async fn preflight_target_user_attachments(
  runtime: &CopilotRuntime,
  user_id: &str,
  workspace_id: &str,
  session_id: &str,
  query: &std::collections::BTreeMap<String, String>,
  protocol: Option<UpstreamProtocol>,
) -> Result<PreloadedTurnAttachments, DomainError> {
  let mut preloaded = PreloadedTurnAttachments::new();
  let db = runtime.db()?;
  let msg_param = query.get("messageId").map(|s| s.trim()).filter(|s| !s.is_empty());
  let attachments: Option<Value> = if let Some(token) = msg_param {
    let mut tx = db
      .begin_tiered(server_db::WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin preflight target attachments: {err}")))?;
    let row: Option<Option<Value>> = sqlx::query_scalar(
      "SELECT attachments FROM ai_sessions_messages \
       WHERE session_id = $1 AND (id = $2 OR compat_submission_id = $2) LIMIT 1",
    )
    .bind(session_id)
    .bind(token)
    .fetch_optional(&mut **tx.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load preflight target attachments: {err}")))?;
    let _ = tx.rollback().await;
    if let Some(found) = row {
      found
    } else if let Some(pending) = runtime
      .submissions()
      .load_pending(runtime.redis(), user_id, token)
      .await?
      && pending.session_id == session_id
      && pending.workspace_id == workspace_id
    {
      (!pending.attachments.is_empty())
        .then(|| Value::Array(pending.attachments.into_iter().map(Value::String).collect()))
    } else {
      None
    }
  } else {
    let mut tx = db
      .begin_tiered(server_db::WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin preflight latest attachments: {err}")))?;
    let row: Option<Option<Value>> = sqlx::query_scalar(
      r#"SELECT attachments FROM ai_sessions_messages
         WHERE session_id = $1 AND role = 'user'::"AiPromptRole"
         ORDER BY created_at DESC, id DESC LIMIT 1"#,
    )
    .bind(session_id)
    .fetch_optional(&mut **tx.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load preflight latest attachments: {err}")))?;
    let _ = tx.rollback().await;
    row.flatten()
  };

  let Some(arr) = attachments.as_ref().and_then(Value::as_array).filter(|a| !a.is_empty()) else {
    return Ok(preloaded);
  };
  let blobs = runtime
    .blobs()
    .map_err(|_| DomainError::Unavailable("copilot_attachment_read_failed".into()))?;
  for item in arr.iter().take(MAX_ATTACHMENTS_PER_MESSAGE) {
    let Some(source) = extract_attachment_source(item, workspace_id, user_id, session_id) else {
      continue;
    };
    match source {
      AttachmentSource::DataUrl { mime, .. } => {
        if let Some(proto) = protocol {
          validate_attachment_mime_for_protocol(proto, &mime)?;
        }
      }
      AttachmentSource::StorageKey { key, .. } => {
        let object_key = attachment_storage_key(workspace_id, user_id, &key);
        if let Some(PreloadedAttachment::Bytes(_, meta)) = preloaded.get(&object_key) {
          if let Some(proto) = protocol {
            validate_attachment_mime_for_protocol(proto, &meta.content_type)?;
          }
          continue;
        }
        if preloaded.contains_key(&object_key) {
          continue;
        }
        match blobs.get_limited(&object_key, MAX_ATTACHMENT_HYDRATE_BYTES).await {
          Ok(Some((bytes, meta))) => {
            if let Some(proto) = protocol {
              validate_attachment_mime_for_protocol(proto, &meta.content_type)?;
            }
            preloaded.insert(object_key, PreloadedAttachment::Bytes(bytes, meta));
          }
          Ok(None) => return Err(DomainError::NotFound(format!("copilot_attachment_not_found:{key}"))),
          Err(server_blob::StorageError::Metadata(msg)) if msg.contains("exceeds size limit") => {
            preloaded.insert(object_key, PreloadedAttachment::Oversized);
          }
          Err(_) => return Err(DomainError::Unavailable("copilot_attachment_read_failed".into())),
        }
      }
    }
  }
  Ok(preloaded)
}

fn history_start(
  prompt: &[Value],
  history: &[CopilotMessage],
  latest: usize,
  rendered_user: Option<&str>,
) -> Result<usize, DomainError> {
  let mut size = prompt.iter().fold(0usize, |size, message| {
    size
      .saturating_add(16)
      .saturating_add(message["role"].as_str().map_or(0, str::len))
      .saturating_add(message["content"].as_str().map_or(0, str::len))
  });
  let mut start = history.len();
  for (index, message) in history.iter().enumerate().rev() {
    let content = if index == latest {
      rendered_user.unwrap_or(&message.content)
    } else {
      &message.content
    };
    size = size
      .saturating_add(16 + message.role.as_str().len())
      .saturating_add(content.len());
    if size > MAX_HISTORY_INPUT_BYTES {
      if index >= latest {
        return Err(DomainError::Validation("copilot_prompt_input_too_large".into()));
      }
      break;
    }
    start = index;
  }
  Ok(start)
}

/// Hydrates session attachments from `copilot_dynamic` into internal
/// `media_parts` that `protocol_build` translates into each provider's native
/// multimodal blocks (never emitting raw `attachments`/`params` keys).
/// Iterates newest-to-oldest within `MAX_REQUEST_ATTACHMENT_BYTES` and uses
/// `get_limited` to enforce `MAX_ATTACHMENT_HYDRATE_BYTES` without loading
/// oversized blobs into memory.
#[allow(clippy::too_many_arguments)]
pub async fn hydrate_upstream_messages(
  runtime: &CopilotRuntime,
  user_id: &str,
  workspace_id: &str,
  public_prompt: Option<&str>,
  system_prompt: Option<&str>,
  history: &[CopilotMessage],
  current_turn_message_id: Option<&str>,
  mut preloaded: Option<&mut PreloadedTurnAttachments>,
) -> Result<Vec<Value>, DomainError> {
  let latest_user_idx = history.iter().rposition(|m| m.role.as_str() == "user");
  let (mut out, history) = if let Some(name) = public_prompt {
    let idx = latest_user_idx.ok_or_else(|| DomainError::Validation("copilot_message_missing".into()))?;
    let latest = &history[idx];
    let params = super::prompt_catalog::turn_params(&latest.content, latest.params.as_ref());
    let custom_system = system_prompt.map(str::trim).filter(|s| !s.is_empty());
    match super::prompt_catalog::render_builtin_prompt_at(name, &params, latest.created_at) {
      Some(mut templates) => {
        let rendered_user = templates
          .iter()
          .rposition(|(role, _)| role == "user")
          .map(|position| templates.remove(position).1);
        let mut out = Vec::new();
        if let Some(sys) = custom_system {
          out.push(json!({ "role": "system", "content": sys }));
        }
        out.extend(
          templates
            .into_iter()
            .filter(|(role, _)| custom_system.is_none() || role != "system")
            .map(|(role, content)| json!({ "role": role, "content": content })),
        );
        let from = history_start(&out, history, idx, rendered_user.as_deref())?;
        let offset = out.len();
        out.extend(build_upstream_messages(None, &history[from..]));
        if let Some(content) = rendered_user {
          out[offset + idx - from]["content"] = json!(content);
        }
        (out, &history[from..])
      }
      None if custom_system.is_some() => (build_upstream_messages(custom_system, history), history),
      None => return Err(DomainError::Validation("copilot_prompt_invalid".into())),
    }
  } else {
    (build_upstream_messages(system_prompt, history), history)
  };
  let offset = out.len() - history.len();
  let latest_user_idx = history.iter().rposition(|message| message.role.as_str() == "user");
  let is_target_msg = |idx: usize, msg: &CopilotMessage| -> bool {
    current_turn_message_id.map_or_else(|| latest_user_idx == Some(idx), |id| msg.id == id)
  };
  let has_any_attachments = history.iter().any(|m| {
    m.attachments
      .as_ref()
      .and_then(Value::as_array)
      .is_some_and(|a| !a.is_empty())
  });
  if !has_any_attachments {
    return Ok(out);
  }
  let blobs = match runtime.blobs() {
    Ok(b) => b,
    Err(_) => {
      if history.iter().enumerate().any(|(i, m)| {
        is_target_msg(i, m)
          && m
            .attachments
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
      }) {
        return Err(DomainError::Unavailable("copilot_attachment_read_failed".into()));
      }
      return Ok(out);
    }
  };
  let mut hydrated_total_bytes: usize = 0;
  for (idx, msg) in history.iter().enumerate().rev() {
    let Some(arr) = msg.attachments.as_ref().and_then(Value::as_array) else {
      continue;
    };
    let is_current_turn = is_target_msg(idx, msg);
    let mut parts = Vec::new();
    for item in arr.iter().take(MAX_ATTACHMENTS_PER_MESSAGE) {
      let Some(source) = extract_attachment_source(item, workspace_id, user_id, &msg.session_id) else {
        if !is_current_turn {
          parts.push(json!({ "mime": "text/plain", "text": "[Attachment omitted: attachment unavailable]" }));
        }
        continue;
      };
      let remaining = MAX_REQUEST_ATTACHMENT_BYTES.saturating_sub(hydrated_total_bytes);
      if remaining == 0 {
        parts.push(json!({ "mime": "text/plain", "text": "[Attachment omitted: request inline budget exceeded]" }));
        continue;
      }
      let (filename, bytes, content_type) = match source {
        AttachmentSource::DataUrl { mime, data, filename } => {
          let read_limit = MAX_ATTACHMENT_HYDRATE_BYTES.min(remaining);
          if data.len() > read_limit {
            parts.push(json!({ "mime": "text/plain", "text": "[Attachment omitted: exceeds 8 MiB inline limit]" }));
            continue;
          }
          (filename, data, mime)
        }
        AttachmentSource::StorageKey { key, filename } => {
          let object_key = attachment_storage_key(workspace_id, user_id, &key);
          let read_limit = MAX_ATTACHMENT_HYDRATE_BYTES.min(remaining);
          let cached = if is_current_turn {
            preloaded.as_deref_mut().and_then(|map| map.remove(&object_key))
          } else {
            None
          };
          let (bytes, meta) = match cached {
            Some(PreloadedAttachment::Bytes(bytes, meta)) => {
              if bytes.len() > read_limit {
                parts.push(json!({
                  "mime": "text/plain",
                  "text": "[Attachment omitted: request inline budget exceeded]"
                }));
                continue;
              }
              (bytes, meta)
            }
            Some(PreloadedAttachment::Oversized) => {
              let note = if read_limit < MAX_ATTACHMENT_HYDRATE_BYTES {
                "[Attachment omitted: request inline budget exceeded]"
              } else {
                "[Attachment omitted: exceeds 8 MiB inline limit]"
              };
              parts.push(json!({ "mime": "text/plain", "text": note }));
              continue;
            }
            None => match blobs.get_limited(&object_key, read_limit).await {
              Ok(Some(pair)) => pair,
              Ok(None) => {
                if is_current_turn {
                  return Err(DomainError::NotFound(format!("copilot_attachment_not_found:{key}")));
                }
                parts.push(json!({
                  "mime": "text/plain",
                  "text": "[Attachment omitted: attachment unavailable]"
                }));
                continue;
              }
              Err(server_blob::StorageError::Metadata(msg)) if msg.contains("exceeds size limit") => {
                let note = if read_limit < MAX_ATTACHMENT_HYDRATE_BYTES {
                  "[Attachment omitted: request inline budget exceeded]"
                } else {
                  "[Attachment omitted: exceeds 8 MiB inline limit]"
                };
                parts.push(json!({ "mime": "text/plain", "text": note }));
                continue;
              }
              Err(_) => {
                if is_current_turn {
                  return Err(DomainError::Unavailable("copilot_attachment_read_failed".into()));
                }
                parts.push(json!({
                  "mime": "text/plain",
                  "text": "[Attachment omitted: attachment unavailable]"
                }));
                continue;
              }
            },
          };
          (filename, bytes, meta.content_type)
        }
      };
      if bytes.is_empty() {
        continue;
      }
      hydrated_total_bytes += bytes.len();
      if content_type.starts_with("text/") || content_type == "application/json" {
        let text = String::from_utf8_lossy(&bytes).chars().take(16_000).collect::<String>();
        parts.push(json!({
          "mime": content_type,
          "filename": filename,
          "text": text,
          "current_turn": is_current_turn,
        }));
      } else {
        parts.push(json!({
          "mime": content_type,
          "filename": filename,
          "data": BASE64.encode(&bytes),
          "current_turn": is_current_turn,
        }));
      }
    }
    if !parts.is_empty()
      && let Some(entry) = out.get_mut(offset + idx)
    {
      entry["media_parts"] = Value::Array(parts);
    }
  }
  Ok(out)
}

enum AttachmentSource {
  StorageKey {
    key: String,
    filename: String,
  },
  DataUrl {
    mime: String,
    data: Vec<u8>,
    filename: String,
  },
}

fn is_safe_attachment_key(key: &str) -> bool {
  !key.is_empty()
    && key.len() <= 256
    && !key.contains(['/', '\\'])
    && !key.contains("..")
    && !key.chars().any(char::is_control)
}

fn extract_attachment_source(
  item: &Value,
  workspace_id: &str,
  user_id: &str,
  session_id: &str,
) -> Option<AttachmentSource> {
  let raw_url = item
    .as_str()
    .or_else(|| item.get("url").and_then(Value::as_str))
    .or_else(|| item.get("key").and_then(Value::as_str))?;
  let filename = item
    .get("fileName")
    .or_else(|| item.get("filename"))
    .and_then(Value::as_str)
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_owned);
  if let Some(rest) = raw_url.strip_prefix("data:") {
    let (meta, body) = rest.split_once(',')?;
    let mime = match meta.split(';').next().unwrap_or("").trim() {
      "" => "application/octet-stream",
      m => m,
    };
    let data = if meta.ends_with(";base64") {
      BASE64.decode(body.trim()).ok()?
    } else {
      body.as_bytes().to_vec()
    };
    return Some(AttachmentSource::DataUrl {
      mime: mime.to_owned(),
      data,
      filename: filename.unwrap_or_else(|| "attachment".to_owned()),
    });
  }
  let (path, query) = raw_url.split_once('?').unwrap_or((raw_url, ""));
  let sess_seg = format!("/api/copilot/chat/{session_id}/attachments/");
  let ws_seg = format!("/api/copilot/chat/{workspace_id}/attachments/");
  let key = if let Some((_, rest)) = path.split_once(&sess_seg).or_else(|| path.split_once(&ws_seg)) {
    rest.to_owned()
  } else if let Some(rest) = path.strip_prefix(&format!("{user_id}/{workspace_id}/")) {
    rest.to_owned()
  } else if !path.contains('/') {
    path.to_owned()
  } else {
    return None;
  };
  if !is_safe_attachment_key(&key) {
    return None;
  }
  let filename = filename
    .or_else(|| {
      url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "fileName" || k == "filename")
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.is_empty())
    })
    .unwrap_or_else(|| "attachment".to_owned());
  Some(AttachmentSource::StorageKey { key, filename })
}

/// Settings of every upstream Copilot HTTP client.
pub(super) fn upstream_client_builder() -> reqwest::ClientBuilder {
  Client::builder()
    .redirect(Policy::none())
    .no_proxy()
    .connect_timeout(Duration::from_secs(10))
    .timeout(Duration::from_secs(120))
}

/// Returns the shared upstream client, or a client pinned to the verified
/// addresses of a BYOK endpoint.
pub(super) async fn build_upstream_http_client(
  runtime: &CopilotRuntime,
  target: &StreamTarget,
) -> Result<Client, DomainError> {
  if target.using_byok
    && let Some(ref byok_ep) = target.byok_endpoint
    && let Some(verified) = runtime
      .effective_byok_policy()
      .await?
      .admit_and_resolve(&target.provider, byok_ep)
      .await?
  {
    return upstream_client_builder()
      .resolve_to_addrs(&verified.host, &verified.addrs)
      .build()
      .map_err(|_| DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
  }
  Ok(runtime.upstream_client().clone())
}

#[cfg(test)]
pub(super) fn parse_sse_line_bounded(
  raw_line: &[u8],
  protocol: UpstreamProtocol,
  provider: &str,
  api_key: &str,
) -> Result<Option<(Option<String>, bool)>, DomainError> {
  if raw_line.len() > super::PROVIDER_MAX_SSE_LINE_BYTES {
    return Err(DomainError::Internal("copilot_failed_to_generate_text".to_owned()));
  }
  let line = String::from_utf8_lossy(raw_line);
  let Some(data) = line.trim().strip_prefix("data:").map(str::trim) else {
    return Ok(None);
  };
  let parsed = super::parse_sse_data(protocol, data);
  if let Some(err_msg) = parsed.error {
    let sanitized = super::sanitize_byok_error(&err_msg, Some(api_key));
    return Err(DomainError::Internal(format!(
      "copilot_provider_side_error:{provider}:stream:{sanitized}"
    )));
  }
  Ok(Some((parsed.delta, parsed.done)))
}

impl CopilotRuntime {
  pub async fn render_provider_messages(
    &self,
    user_id: &str,
    workspace_id: &str,
    prompt_name: &str,
    system_prompt: Option<&str>,
    history: &[CopilotMessage],
  ) -> Result<Vec<Value>, DomainError> {
    hydrate_upstream_messages(
      self,
      user_id,
      workspace_id,
      system_prompt.is_none().then_some(prompt_name),
      system_prompt,
      history,
      None,
      None,
    )
    .await
  }
}

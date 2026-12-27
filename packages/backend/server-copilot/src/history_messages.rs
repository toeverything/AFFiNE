use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use server_spi::{
  CopilotChatMessageRecord, CopilotHistoryOrder, CopilotStreamObjectRecord, CreateCopilotMessageSpiInput,
};
use sqlx::{Postgres, Row, Transaction};

use server_types::DomainError;

const MAX_MESSAGE_CONTENT_BYTES: usize = 256 * 1024;
const MAX_MESSAGE_PARAMS_BYTES: usize = 256 * 1024;
const MAX_MESSAGE_BLOBS_COUNT: usize = 10;
const MAX_MESSAGE_ATTACHMENT_URL_BYTES: usize = 2048;
const MAX_MESSAGE_BLOBS_TOTAL_BYTES: usize = 50 * 1024 * 1024;

pub(super) fn validate_compat_message_bounds(input: &CreateCopilotMessageSpiInput) -> Result<(), DomainError> {
  if input
    .content
    .as_ref()
    .is_some_and(|c| c.len() > MAX_MESSAGE_CONTENT_BYTES)
  {
    return Err(DomainError::Validation(
      "bad_request:Copilot message content exceeds maximum allowed length.".to_owned(),
    ));
  }
  if let Some(ref params) = input.params
    && serde_json::to_vec(params).is_ok_and(|b| b.len() > MAX_MESSAGE_PARAMS_BYTES)
  {
    return Err(DomainError::Validation(
      "bad_request:Copilot message params exceed maximum allowed size.".to_owned(),
    ));
  }
  if input.attachments.len().saturating_add(input.uploads.len()) > MAX_MESSAGE_BLOBS_COUNT {
    return Err(DomainError::Validation(
      "bad_request:Too many blobs in a single copilot message.".to_owned(),
    ));
  }
  for att in &input.attachments {
    if att.trim().is_empty() || att.len() > MAX_MESSAGE_ATTACHMENT_URL_BYTES || att.chars().any(char::is_control) {
      return Err(DomainError::Validation(
        "bad_request:Invalid copilot message attachment.".to_owned(),
      ));
    }
  }
  if input
    .uploads
    .iter()
    .fold(0usize, |acc, f| acc.saturating_add(f.bytes.len()))
    > MAX_MESSAGE_BLOBS_TOTAL_BYTES
  {
    return Err(DomainError::QuotaExceeded {
      kind: "blob_limit",
      message: "Blob size exceeds the maximum allowed limit.".to_owned(),
    });
  }
  Ok(())
}

pub(super) fn params_has_local_workspace_references(params: Option<&Value>) -> bool {
  params.and_then(Value::as_object).is_some_and(|obj| {
    ["scopeSelectors", "focusSelectors", "preferredSourceIds"]
      .iter()
      .any(|key| match obj.get(*key) {
        Some(Value::Array(arr)) => !arr.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Null) | None => false,
        Some(_) => true,
      })
  })
}

pub(super) type PromptPreloadRow = (String, String, Option<Value>, Option<Value>);

fn extract_attachment_urls(val: Option<Value>) -> Option<Vec<String>> {
  let Value::Array(arr) = val? else {
    return None;
  };
  let urls: Vec<String> = arr
    .into_iter()
    .filter_map(|item| match item {
      Value::String(s) if !s.is_empty() => Some(s),
      Value::Object(map) => map
        .get("url")
        .or_else(|| map.get("attachment"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned),
      _ => None,
    })
    .collect();
  if urls.is_empty() { None } else { Some(urls) }
}

fn extract_stream_objects(val: Option<Value>) -> Option<Vec<CopilotStreamObjectRecord>> {
  let Value::Array(arr) = val? else {
    return None;
  };
  let mut out = Vec::with_capacity(arr.len());
  for item in arr {
    let Some(obj) = item.as_object() else {
      continue;
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
      continue;
    };
    out.push(CopilotStreamObjectRecord {
      kind: kind.to_owned(),
      text_delta: obj.get("textDelta").and_then(Value::as_str).map(str::to_owned),
      tool_call_id: obj.get("toolCallId").and_then(Value::as_str).map(str::to_owned),
      tool_name: obj.get("toolName").and_then(Value::as_str).map(str::to_owned),
      args: obj.get("args").cloned(),
      result: obj.get("result").cloned(),
    });
  }
  if out.is_empty() { None } else { Some(out) }
}

pub async fn load_session_messages(
  tx: &mut Transaction<'_, Postgres>,
  session_id: &str,
  order: CopilotHistoryOrder,
) -> Result<Vec<CopilotChatMessageRecord>, DomainError> {
  let (mut map, _) = load_sessions_messages_batch(tx, &[session_id.to_owned()], order).await?;
  Ok(map.remove(session_id).unwrap_or_default())
}

pub(super) type SessionsMessagesBatch = (
  HashMap<String, Vec<CopilotChatMessageRecord>>,
  HashMap<String, Option<Value>>,
);

pub(super) async fn load_sessions_messages_batch(
  tx: &mut Transaction<'_, Postgres>,
  session_ids: &[String],
  order: CopilotHistoryOrder,
) -> Result<SessionsMessagesBatch, DomainError> {
  if session_ids.is_empty() {
    return Ok((HashMap::new(), HashMap::new()));
  }
  let sql = match order {
    CopilotHistoryOrder::Asc => {
      r#"SELECT session_id, id, role::text AS role, content, attachments, "streamObjects" AS stream_objects,
                params, scope_snapshot, created_at
         FROM ai_sessions_messages
         WHERE session_id = ANY($1)
         ORDER BY session_id, created_at ASC, id ASC"#
    }
    CopilotHistoryOrder::Desc => {
      r#"SELECT session_id, id, role::text AS role, content, attachments, "streamObjects" AS stream_objects,
                params, scope_snapshot, created_at
         FROM ai_sessions_messages
         WHERE session_id = ANY($1)
         ORDER BY session_id, created_at DESC, id DESC"#
    }
  };
  let rows = sqlx::query(sql)
    .bind(session_ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("batch load copilot history messages: {err}")))?;

  let mut grouped: HashMap<String, Vec<CopilotChatMessageRecord>> = HashMap::with_capacity(session_ids.len());
  let mut first_params: HashMap<String, Option<Value>> = HashMap::with_capacity(session_ids.len());
  for row in rows {
    let sid: String = row.get("session_id");
    let params: Option<Value> = row.get("params");
    match order {
      CopilotHistoryOrder::Asc => {
        first_params.entry(sid.clone()).or_insert_with(|| params.clone());
      }
      CopilotHistoryOrder::Desc => {
        first_params.insert(sid.clone(), params.clone());
      }
    }
    let role: String = row.get("role");
    let content: String = row.get("content");
    let attachments = extract_attachment_urls(row.get("attachments"));
    if (content.is_empty() || (role == "user" && content.trim().is_empty())) && attachments.is_none() {
      continue;
    }
    grouped.entry(sid).or_default().push(CopilotChatMessageRecord {
      id: Some(row.get("id")),
      role,
      content,
      attachments,
      params,
      scope_snapshot: row.get("scope_snapshot"),
      stream_objects: extract_stream_objects(row.get("stream_objects")),
      created_at: row.get("created_at"),
    });
  }
  Ok((grouped, first_params))
}

pub(super) fn project_prompt_preload(
  created_at: DateTime<Utc>,
  entries: &[PromptPreloadRow],
) -> Vec<CopilotChatMessageRecord> {
  let len = entries.len();
  let mut out = Vec::with_capacity(len);
  for (idx, (role, content, raw_attachments, params)) in entries.iter().enumerate() {
    let attachments = extract_attachment_urls(raw_attachments.clone());
    if content.is_empty() && attachments.is_none() {
      continue;
    }
    let offset_ms = (len + idx + 1) as i64;
    out.push(CopilotChatMessageRecord {
      id: None,
      role: role.clone(),
      content: content.clone(),
      attachments,
      params: params.clone(),
      scope_snapshot: None,
      stream_objects: None,
      created_at: created_at - Duration::milliseconds(offset_ms),
    });
  }
  out
}

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use server_types::DomainError;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopilotMessageRole {
  System,
  User,
  Assistant,
}

impl CopilotMessageRole {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::System => "system",
      Self::User => "user",
      Self::Assistant => "assistant",
    }
  }

  pub fn parse(value: &str) -> Result<Self, DomainError> {
    match value {
      "system" => Ok(Self::System),
      "user" => Ok(Self::User),
      "assistant" => Ok(Self::Assistant),
      _ => Err(DomainError::Validation(format!("unsupported copilot role: {value}"))),
    }
  }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopilotSession {
  pub id: String,
  pub user_id: String,
  pub workspace_id: String,
  pub doc_id: Option<String>,
  pub prompt_name: String,
  pub prompt_action: Option<String>,
  pub pinned: bool,
  pub title: Option<String>,
  pub parent_session_id: Option<String>,
  pub message_cost: i32,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopilotMessage {
  pub id: String,
  pub session_id: String,
  pub role: CopilotMessageRole,
  pub content: String,
  pub attachments: Option<Value>,
  pub params: Option<Value>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub scope_snapshot: Option<Value>,
  pub created_at: DateTime<Utc>,
  pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionInput {
  pub user_id: String,
  pub workspace_id: String,
  pub doc_id: Option<String>,
  pub prompt_name: String,
  pub prompt_action: Option<String>,
  #[serde(default)]
  pub pinned: bool,
  pub title: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSessionsFilter {
  pub user_id: String,
  pub workspace_id: String,
  pub doc_id: Option<String>,
  pub pinned: Option<bool>,
  pub include_actions: bool,
  #[serde(default)]
  pub offset: i64,
  pub limit: Option<i64>,
}

pub(super) fn session_from_row(row: &sqlx::postgres::PgRow) -> CopilotSession {
  CopilotSession {
    id: row.get("id"),
    user_id: row.get("user_id"),
    workspace_id: row.get("workspace_id"),
    doc_id: row.get("doc_id"),
    prompt_name: row.get("prompt_name"),
    prompt_action: row.get("prompt_action"),
    pinned: row.get("pinned"),
    title: row.get("title"),
    parent_session_id: row.get("parent_session_id"),
    message_cost: row.get("message_cost"),
    created_at: row.get("created_at"),
    updated_at: row.get("updated_at"),
  }
}

pub fn message_from_row(row: &sqlx::postgres::PgRow) -> Result<CopilotMessage, DomainError> {
  let role = CopilotMessageRole::parse(row.get::<String, _>("role").as_str())?;
  Ok(CopilotMessage {
    id: row.get("id"),
    session_id: row.get("session_id"),
    role,
    content: row.get("content"),
    attachments: row.get("attachments"),
    params: row.get("params"),
    scope_snapshot: row.try_get("scope_snapshot").ok().flatten(),
    created_at: row.get("created_at"),
    updated_at: row.get("updated_at"),
  })
}

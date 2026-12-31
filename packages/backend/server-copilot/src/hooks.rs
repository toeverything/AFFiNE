use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use server_spi::{CopilotQuotaRecord, CopilotRouteOptionsRecord};
use server_types::{DeploymentMode, DomainError};
use sqlx::{Postgres, Transaction};

use super::{CopilotRuntime, StreamRouteRequest, StreamTarget, ToolExecContext};

#[derive(Clone, Default)]
pub struct CopilotHooks {
  pub routing: Option<Arc<dyn OfficialRouting>>,
  pub quota: Option<Arc<dyn QuotaReservation>>,
  pub retrieval: Option<Arc<dyn ScopedRetrieval>>,
}

pub enum PromptSource {
  UseBuiltinCatalog,
  ExternalSystemPrompt(String),
}

#[async_trait]
pub trait OfficialRouting: Send + Sync {
  async fn resolve(
    &self,
    runtime: &CopilotRuntime,
    workspace_id: &str,
    user_id: &str,
    request: StreamRouteRequest<'_>,
  ) -> Result<StreamTarget, DomainError>;

  fn prompt_source(&self, name: &str) -> Result<PromptSource, DomainError>;

  async fn options(
    &self,
    runtime: &CopilotRuntime,
    user_id: &str,
    deployment: DeploymentMode,
    copilot_enabled: bool,
    prompt_name: &str,
  ) -> Result<Option<CopilotRouteOptionsRecord>, DomainError>;

  fn prompt_action(&self, name: &str) -> Option<Option<String>>;

  fn action_prompt(&self, _action_id: &str) -> Option<&'static str> {
    None
  }
  fn action_schema(&self, _action_id: &str) -> Option<Value> {
    None
  }
  fn project_action(&self, _action_id: &str, _output: &str) -> Option<Result<(Value, String), DomainError>> {
    None
  }
}

pub struct ReserveTurn<'a> {
  pub workspace_id: &'a str,
  pub user_id: &'a str,
  pub target: &'a StreamTarget,
  pub now: DateTime<Utc>,
}

pub struct RecordSubmission<'a> {
  pub workspace_id: &'a str,
  pub user_id: &'a str,
  pub session_id: &'a str,
  pub message_id: &'a str,
  pub now: DateTime<Utc>,
}

#[async_trait]
pub trait QuotaReservation: Send + Sync {
  async fn reserve(
    &self,
    runtime: &CopilotRuntime,
    tx: &mut Transaction<'_, Postgres>,
    input: ReserveTurn<'_>,
  ) -> Result<(), DomainError>;

  async fn record_submission(
    &self,
    runtime: &CopilotRuntime,
    tx: &mut Transaction<'_, Postgres>,
    input: RecordSubmission<'_>,
  ) -> Result<i32, DomainError>;

  async fn on_session_deleted(&self, tx: &mut Transaction<'_, Postgres>, session_id: &str) -> Result<(), DomainError>;

  async fn quota(&self, runtime: &CopilotRuntime, user_id: &str) -> Result<CopilotQuotaRecord, DomainError>;
}

#[async_trait]
pub trait ScopedRetrieval: Send + Sync {
  async fn search(
    &self,
    runtime: &CopilotRuntime,
    scope: &ToolExecContext<'_>,
    scoped_doc_ids: Option<&[String]>,
    query: &str,
    limit: i64,
  ) -> Vec<DocumentPassage>;

  async fn artifact(&self, runtime: &CopilotRuntime, scope: &ToolExecContext<'_>, name: &str, args: &Value) -> Value;

  async fn profiles_changed(&self, runtime: &CopilotRuntime, workspace_id: &str);
}

pub struct DocumentPassage {
  pub doc_id: String,
  pub title: String,
  pub text: String,
}

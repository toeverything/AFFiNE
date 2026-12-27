use std::sync::Arc;

use async_trait::async_trait;
use server_spi::{
  CleanupCopilotSessionsSpiInput, CopilotAttachmentObject, CopilotHistoryRecord, CopilotQuotaRecord,
  CopilotRouteOptionsRecord, CopilotRuntimeSpi, CopilotScopeMode, CopilotSessionSummaryRecord, CopilotStreamSpiInput,
  CreateCopilotMessageSpiInput, CreateCopilotSessionSpiInput, DownloadCopilotAttachmentSpiInput,
  ForkCopilotSessionSpiInput, ListCopilotChatsSpiInput, ListCopilotHistoriesSpiInput, ListCopilotSessionsSpiInput,
  PaginatedCopilotHistoriesRecord, PreparedCopilotSseStream, UpdateCopilotSessionSpiInput,
  UploadCopilotAttachmentSpiInput,
};
use server_types::{DeploymentMode, DomainError};

use super::{CopilotService, StreamMode};

#[async_trait]
impl CopilotRuntimeSpi for CopilotService {
  fn is_enabled(&self) -> bool {
    self.is_runtime_bound()
  }

  async fn is_effectively_enabled(&self, app_config_copilot_enabled: bool) -> bool {
    self.is_enabled() && (self.ignores_app_config_enabled() || app_config_copilot_enabled)
  }

  async fn route_options(
    &self,
    user_id: &str,
    deployment: DeploymentMode,
    app_config_copilot_enabled: bool,
    prompt_name: &str,
  ) -> Result<Option<CopilotRouteOptionsRecord>, DomainError> {
    let effective_enabled = self.ignores_app_config_enabled() || app_config_copilot_enabled;
    self
      .bound_runtime()?
      .route_options_v2(user_id, deployment, effective_enabled, prompt_name)
      .await
  }

  async fn get_quota(&self, user_id: &str) -> Result<CopilotQuotaRecord, DomainError> {
    let runtime = self.bound_runtime()?;
    match &runtime.hooks.quota {
      Some(quota) => quota.quota(runtime, user_id).await,
      None => Ok(CopilotQuotaRecord { limit: None, used: 0 }),
    }
  }

  async fn validate_workspace_collection(
    &self,
    user_id: &str,
    workspace_id: &str,
    doc_id: Option<&str>,
    action_override: Option<&str>,
  ) -> Result<CopilotScopeMode, DomainError> {
    self
      .bound_runtime()?
      .validate_workspace_collection_v2(user_id, workspace_id, doc_id, action_override)
      .await
  }

  async fn create_session(&self, input: CreateCopilotSessionSpiInput) -> Result<String, DomainError> {
    self.bound_runtime()?.create_session_v2(input).await
  }

  async fn create_session_with_history(
    &self,
    input: CreateCopilotSessionSpiInput,
  ) -> Result<CopilotHistoryRecord, DomainError> {
    self.bound_runtime()?.create_session_with_history_v2(input).await
  }

  async fn update_session(&self, input: UpdateCopilotSessionSpiInput) -> Result<String, DomainError> {
    self.bound_runtime()?.update_session_v2(input).await
  }

  async fn fork_session(&self, input: ForkCopilotSessionSpiInput) -> Result<String, DomainError> {
    self.bound_runtime()?.fork_session_v2(input).await
  }

  async fn cleanup_sessions(&self, input: CleanupCopilotSessionsSpiInput) -> Result<Vec<String>, DomainError> {
    self.bound_runtime()?.cleanup_sessions_v2(input).await
  }

  async fn get_session(
    &self,
    user_id: &str,
    workspace_id: Option<&str>,
    session_id: &str,
  ) -> Result<CopilotSessionSummaryRecord, DomainError> {
    self
      .bound_runtime()?
      .get_session_v2(user_id, workspace_id, session_id)
      .await
  }

  async fn list_sessions(
    &self,
    input: ListCopilotSessionsSpiInput,
  ) -> Result<Vec<CopilotSessionSummaryRecord>, DomainError> {
    self.bound_runtime()?.list_sessions_v2(input).await
  }

  async fn list_histories(
    &self,
    input: ListCopilotHistoriesSpiInput,
  ) -> Result<Vec<CopilotHistoryRecord>, DomainError> {
    self.bound_runtime()?.list_histories_v2(input).await
  }

  async fn list_chats_paginated(
    &self,
    input: ListCopilotChatsSpiInput,
  ) -> Result<PaginatedCopilotHistoriesRecord, DomainError> {
    self.bound_runtime()?.list_chats_paginated_v2(input).await
  }

  async fn create_message(&self, input: CreateCopilotMessageSpiInput) -> Result<String, DomainError> {
    self.bound_runtime()?.create_compat_message(input).await
  }

  async fn upload_session_attachment(&self, input: UploadCopilotAttachmentSpiInput) -> Result<String, DomainError> {
    self.bound_runtime()?.upload_session_attachment_v2(input).await
  }

  async fn download_session_attachment(
    &self,
    input: DownloadCopilotAttachmentSpiInput,
  ) -> Result<CopilotAttachmentObject, DomainError> {
    self.bound_runtime()?.download_session_attachment_v2(input).await
  }

  async fn prepare_chat_stream(&self, input: CopilotStreamSpiInput) -> Result<PreparedCopilotSseStream, DomainError> {
    Arc::clone(self.bound_runtime()?)
      .prepare_sse_stream_v2(input, StreamMode::Text)
      .await
  }

  async fn prepare_object_stream(&self, input: CopilotStreamSpiInput) -> Result<PreparedCopilotSseStream, DomainError> {
    Arc::clone(self.bound_runtime()?)
      .prepare_sse_stream_v2(input, StreamMode::Object)
      .await
  }

  async fn prepare_action_stream(&self, input: CopilotStreamSpiInput) -> Result<PreparedCopilotSseStream, DomainError> {
    Arc::clone(self.bound_runtime()?)
      .prepare_sse_stream_v2(input, StreamMode::Action)
      .await
  }

  async fn prepare_images_stream(&self, input: CopilotStreamSpiInput) -> Result<PreparedCopilotSseStream, DomainError> {
    Arc::clone(self.bound_runtime()?)
      .prepare_sse_stream_v2(input, StreamMode::Images)
      .await
  }
}

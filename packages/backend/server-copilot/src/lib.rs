//! Copilot session and BYOK execution for the AFFiNE server.

mod access_scope;
mod action_runner;
mod action_stream;
mod attachments;
mod auto_title;
mod byok;
mod byok_catalog;
mod byok_ops;
mod byok_policy_store;
mod byok_probe;
mod byok_probe_http;
mod byok_profiles;
mod byok_spi;
mod byok_validate;
mod cleanup;
mod crypto;
mod delegated_exec;
mod extension;
mod footnotes;
mod history;
mod history_messages;
mod hooks;
mod image_gen;
mod image_stream;
mod image_stream_helpers;
mod prompt_catalog;
mod prompts;
mod protocol;
mod protocol_build;
mod protocol_messages;
mod provider_fal;
mod provider_gemini;
mod realtime_delegated;
mod realtime_spi;
mod service;
mod session;
mod session_ops;
mod session_types;
mod slides_projection;
mod spi_impl;
mod ssrf;
mod stream;
mod stream_route;
mod submission;
mod tool_exec;
mod tool_loop;
mod tool_scope;
mod turn_persist;
mod turn_scope;
mod upstream_stream;

pub use cleanup::{DailyCleanupReport, spawn_copilot_cleanup};
pub use extension::CommunityCopilot;
pub use hooks::{
  CopilotHooks, DocumentPassage, OfficialRouting, PromptSource, QuotaReservation, RecordSubmission, ReserveTurn,
  ScopedRetrieval,
};
pub use prompt_catalog::summarize_utf16;
pub use service::CopilotService;
pub use stream::StreamTarget;
pub use stream_route::{
  SelectedWorkspaceModel, StreamCapability, StreamRouteRequest, reasoning_query_enabled, resolve_stream_target,
  select_workspace_model,
};
pub use tool_exec::{MAX_TOOL_RESULT_CHARS, ToolExecContext, escape_ilike, sanitize_tool_error};

use std::sync::{Arc, OnceLock};

use server_db::ServerDb;
use zeroize::Zeroizing;

pub use auto_title::backfill_untitled_sessions_once;
pub use byok::{
  ByokCapability, ByokLocalLease, ByokLocalLeaseProviderInput, ByokModelDeclaration, ByokProfileDefinition,
  CreateByokLocalLeaseInput, ResolvedByokProvider,
};
pub use byok_spi::ByokService;
pub use crypto::sanitize_byok_error;
pub use footnotes::{
  AttachmentFootnote, CitationFootnoteFormatter, DocFootnote, append_all_footnotes, collect_attachment_footnotes,
  collect_document_footnotes, format_attachment_footnotes, format_document_footnotes,
};
pub use provider_fal::{
  FAL_DEFAULT_BASE_URL, FalGeneratedImage, FalImageRequest, FalImageResponse, build_fal_image_body,
  build_fal_image_url, generate_fal_images, parse_fal_image_response,
};
pub use provider_gemini::{
  GEMINI_DEFAULT_BASE_URL, GeminiContentPart, GeminiSseEvent, GeminiStreamOutput, GeminiStreamRequest, GeminiTurn,
  build_gemini_stream_body, build_gemini_stream_url, parse_gemini_sse_data, stream_gemini_generate_content,
};
pub use realtime_spi::DelegatedEditorService;
pub use session_types::{CopilotMessage, CopilotMessageRole, CopilotSession, CreateSessionInput, ListSessionsFilter};
pub use ssrf::{ByokCustomEndpointMode, ByokEndpoint, ByokPolicy, ByokPolicyConfig, is_public};
pub use stream::{CopilotStreamEvent, stream_upstream_completion};
pub use upstream_stream::{
  PROVIDER_MAX_RESPONSE_BYTES, PROVIDER_MAX_SSE_LINE_BYTES, build_ssrf_pinned_client, collect_bounded_sse_stream,
  read_bounded_error_text,
};

pub use access_scope::assert_workspace_ai_access;
use access_scope::{CachedRedisConn, CopilotLockManager};
use action_runner::{ActionRunContext, insert_action_run_in_tx, run_action_stream_task};
use attachments::{
  IMAGE_TRANSCODE_SEM, attachment_storage_key, load_target_user_attachments, normalize_image_to_webp,
  session_attachment_url, sniff_mime_type,
};
use byok_catalog::{
  byok_catalog, definition_fingerprint, definition_from_dto, definition_to_dto, reconcile_validation,
  validation_from_json, validation_to_json,
};
use byok_probe::execute_probe;
use byok_profiles::{ProfileRow, parse_definition, require_non_empty};
use byok_validate::{parse_declared_capability, validate_byok_profile};
pub use crypto::token_hash;
use crypto::{decrypt_secret, derive_cipher_with_keyring, encrypt_secret, local_aad, server_aad};
use history::history_from_row;
use history_messages::{
  load_session_messages, load_sessions_messages_batch, params_has_local_workspace_references, project_prompt_preload,
  validate_compat_message_bounds,
};
use image_gen::{ImageSourceInput, generate_and_store_image, preflight_image_turn_attachments, run_image_stream_task};
use image_stream::run_v2_upstream_stream;
use image_stream_helpers::{
  AttachmentSource, MAX_ATTACHMENT_HYDRATE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE, MAX_REQUEST_ATTACHMENT_BYTES,
  build_upstream_http_client, extract_attachment_source, hydrate_upstream_messages, upstream_client_builder,
};
use prompt_catalog::{
  action_result_json_schema, extract_action_structured_result, render_action_messages, render_builtin_prompt,
  render_image_prompt,
};
use prompts::check_session_prompt_compatibility;
#[cfg(test)]
use protocol::parse_sse_data;
use protocol::{
  UpstreamToolCall, build_upstream_request, build_upstream_request_with_schema, build_upstream_request_with_tools,
  resolve_protocol,
};
use server_blob::BlobStorageBackend;
pub use session_types::message_from_row;
use session_types::session_from_row;
use slides_projection::project_slides_outline_markdown;
use stream::{KNOWN_ACTION_IDS, StreamMode, collect_action_text};
use submission::{CompatSubmission, CompatSubmissionStore};
use tool_loop::V2StreamParams;
use tool_scope::SessionLookup;
use turn_scope::TurnScope;

use server_spi::{CopilotPolicySpi, QuotaGate};
use server_types::{DeploymentMode, DomainError};

#[derive(Clone)]
pub struct CopilotRuntime {
  db: Arc<OnceLock<ServerDb>>,
  blobs: Arc<OnceLock<Arc<dyn BlobStorageBackend>>>,
  workspace_blobs: Arc<OnceLock<Arc<dyn BlobStorageBackend>>>,
  delegated_spi: Arc<OnceLock<std::sync::Weak<DelegatedEditorService>>>,
  redis: Arc<OnceLock<redis::Client>>,
  locks: CopilotLockManager,
  submissions: CompatSubmissionStore,
  policy: Arc<dyn CopilotPolicySpi>,
  quota_gate: Arc<dyn QuotaGate>,
  root_secret: Arc<Zeroizing<String>>,
  byok_keyring: Option<Arc<Zeroizing<String>>>,
  deployment: DeploymentMode,
  hooks: CopilotHooks,
  base_byok_policy_cfg: ByokPolicyConfig,
  byok_policy: ByokPolicy,
  upstream_client: reqwest::Client,
}

impl std::fmt::Debug for CopilotRuntime {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("CopilotRuntime")
      .field("db_bound", &self.db.get().is_some())
      .field("byok_keyring_configured", &self.byok_keyring.is_some())
      .field("byok_policy", &self.byok_policy)
      .finish()
  }
}

impl CopilotRuntime {
  pub fn new(
    policy: Arc<dyn CopilotPolicySpi>,
    quota_gate: Arc<dyn QuotaGate>,
    root_secret: impl Into<String>,
    deployment: DeploymentMode,
    hooks: CopilotHooks,
  ) -> Result<Self, DomainError> {
    let secret = root_secret.into();
    if secret.trim().is_empty() {
      return Err(DomainError::Validation(
        "copilot root secret must not be empty".to_string(),
      ));
    }
    let base_byok_policy_cfg = ByokPolicyConfig::default();
    let byok_policy = ByokPolicy::from_deployment(deployment, &base_byok_policy_cfg);
    Ok(Self {
      db: Arc::new(OnceLock::new()),
      blobs: Arc::new(OnceLock::new()),
      workspace_blobs: Arc::new(OnceLock::new()),
      delegated_spi: Arc::new(OnceLock::new()),
      redis: Arc::new(OnceLock::new()),
      locks: CopilotLockManager::default(),
      submissions: CompatSubmissionStore::default(),
      policy,
      quota_gate,
      root_secret: Arc::new(Zeroizing::new(secret)),
      byok_keyring: None,
      deployment,
      hooks,
      base_byok_policy_cfg,
      byok_policy,
      upstream_client: upstream_client_builder()
        .build()
        .map_err(|err| DomainError::Internal(format!("build copilot upstream client: {err}")))?,
    })
  }

  pub fn quota_gate_arc(&self) -> Arc<dyn QuotaGate> {
    Arc::clone(&self.quota_gate)
  }

  pub fn deployment(&self) -> DeploymentMode {
    self.deployment
  }

  pub fn with_byok_policy_config(mut self, cfg: ByokPolicyConfig) -> Self {
    self.byok_policy = ByokPolicy::from_deployment(self.deployment, &cfg).with_overrides_from(&self.byok_policy);
    self.base_byok_policy_cfg = cfg;
    self
  }

  pub fn with_byok_policy(mut self, policy: ByokPolicy) -> Self {
    self.base_byok_policy_cfg = policy.to_config();
    self.byok_policy = policy;
    self
  }

  pub fn with_byok_keyring(mut self, keyring: Option<Zeroizing<String>>) -> Self {
    self.byok_keyring = keyring.filter(|k| !k.trim().is_empty()).map(Arc::new);
    self
  }

  pub fn validate_byok_keyring(keyring: &str) -> Result<(), DomainError> {
    derive_cipher_with_keyring(b"byok-keyring-validation", Some(keyring)).map(|_| ())
  }

  fn base_byok_policy_cfg(&self) -> &ByokPolicyConfig {
    &self.base_byok_policy_cfg
  }

  pub fn with_db(self, db: ServerDb) -> Result<Self, DomainError> {
    self.bind_db(db)?;
    Ok(self)
  }

  pub fn bind_db(&self, db: ServerDb) -> Result<(), DomainError> {
    self
      .db
      .set(db)
      .map_err(|_| DomainError::PreconditionFailed("copilot runtime database already bound".to_string()))
  }

  pub fn bind_blobs(&self, blobs: Arc<dyn BlobStorageBackend>) -> Result<(), DomainError> {
    self
      .blobs
      .set(blobs)
      .map_err(|_| DomainError::PreconditionFailed("copilot runtime blobs already bound".to_string()))
  }

  pub fn bind_workspace_blobs(&self, blobs: Arc<dyn BlobStorageBackend>) {
    let _ = self.workspace_blobs.set(blobs);
  }

  pub fn bind_delegated_spi(&self, spi: Arc<DelegatedEditorService>) {
    let _ = self.delegated_spi.set(Arc::downgrade(&spi));
  }

  pub fn bind_redis(&self, redis: Option<redis::Client>) {
    if let Some(client) = redis {
      let _ = self.redis.set(client);
    }
  }

  pub fn db(&self) -> Result<&ServerDb, DomainError> {
    self
      .db
      .get()
      .ok_or_else(|| DomainError::PreconditionFailed("copilot runtime database not bound".to_string()))
  }

  pub fn blobs(&self) -> Result<&Arc<dyn BlobStorageBackend>, DomainError> {
    self
      .blobs
      .get()
      .ok_or_else(|| DomainError::PreconditionFailed("copilot runtime blobs not bound".to_string()))
  }

  pub fn workspace_blobs(&self) -> Result<&Arc<dyn BlobStorageBackend>, DomainError> {
    self.workspace_blobs.get().map_or_else(|| self.blobs(), Ok)
  }

  fn delegated_spi(&self) -> Option<Arc<DelegatedEditorService>> {
    self.delegated_spi.get().and_then(std::sync::Weak::upgrade)
  }

  pub fn redis(&self) -> Option<&redis::Client> {
    self.redis.get()
  }

  fn locks(&self) -> &CopilotLockManager {
    &self.locks
  }

  fn submissions(&self) -> &CompatSubmissionStore {
    &self.submissions
  }

  pub fn policy(&self) -> &dyn CopilotPolicySpi {
    self.policy.as_ref()
  }

  pub fn quota_gate(&self) -> &dyn QuotaGate {
    self.quota_gate.as_ref()
  }

  fn root_secret(&self) -> &[u8] {
    self.root_secret.as_bytes()
  }

  fn byok_cipher(&self) -> Result<crypto::CredentialEnvelopeKey, DomainError> {
    derive_cipher_with_keyring(self.root_secret(), self.byok_keyring.as_deref().map(|k| k.as_str()))
  }

  pub fn byok_policy(&self) -> &ByokPolicy {
    &self.byok_policy
  }

  pub fn upstream_client(&self) -> &reqwest::Client {
    &self.upstream_client
  }
}

#[cfg(test)]
#[path = "tests/shared.rs"]
mod tests;

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
  pub use super::{
    action_stream::effective_stream_prompt_name,
    attachments::attachment_storage_key,
    auto_title::maybe_generate_auto_title,
    crypto::{CredentialEnvelopeKey, server_aad},
    history_messages::load_session_messages,
    image_stream_helpers::{
      hydrate_upstream_messages, preflight_target_user_attachments, validate_attachment_mime_for_protocol,
    },
    prompt_catalog::render_builtin_prompt_at,
    prompt_catalog::{render_builtin_prompt, summarize_utf16},
    protocol::{TokenUsage, UpstreamProtocol, UpstreamToolCall, parse_sse_data},
    protocol_build::{build_upstream_request_with_schema, build_upstream_request_with_tools, resolve_protocol},
    ssrf::validate_endpoint_url_syntax,
    stream::StreamMode,
    submission::CompatSubmission,
    tool_exec::execute_copilot_tool,
    tool_loop::{TextStreamCalloutState, copilot_tool_definitions, merge_stream_objects, merge_tool_calls},
    tool_scope::{SessionLookup, resolve_tool_scope, resolve_tool_scope_sync},
  };

  pub fn decrypt_byok_credential(
    runtime: &super::CopilotRuntime,
    envelope: &str,
    aad: &[u8],
  ) -> Result<Vec<u8>, super::DomainError> {
    runtime.byok_cipher()?.decrypt(envelope, aad)
  }
}

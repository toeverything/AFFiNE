//! Pure canonical Service Provider Interfaces (SPI) for AFFiNE server editions.
//!
//! Defines the exact trait boundaries between the open-source community core
//! and commercial extensions, along with [`CommunityExtension`].

pub mod billing;
pub mod byok;
pub mod calendar;
pub mod cloud_admin;
pub mod collaboration;
pub mod copilot;
pub mod disposition;
pub mod doc_analytics;
pub mod embedding;
pub mod license;
pub mod mail;
pub mod mcp;
pub mod transcript;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub use billing::{
  AdminPaymentAttemptRecord, AdminPaymentCaseRecord, AdminPaymentLookupSpiInput, AdminPaymentResolutionRecord,
  AdminPaymentSourceRecord, BillingAppStorePurchaseInput, BillingAppStorePurchaseResult, BillingCheckoutInput,
  BillingCheckoutResult, BillingGroupRecord, BillingInvoiceRecord, BillingPriceRecord, BillingSourceRecord, BillingSpi,
  BillingSubscriptionList, BillingSubscriptionRecord, CommunityBillingSpi, ReconcileAdminPaymentSpiInput,
};
pub use byok::{
  ByokCapabilityDto, ByokCatalogDto, ByokCatalogModelDto, ByokCatalogProviderDto, ByokEndpointDto, ByokLocalLeaseDto,
  ByokModelDeclarationDto, ByokModelProbeCheckDto, ByokModelProbeDto, ByokPolicyDto, ByokProbeCheckSpiInput,
  ByokProbeResultDto, ByokProbeStatusDto, ByokProfileDefinitionDto, ByokProfileDto, ByokProfileOrderSpiInput,
  ByokSettingsDto, ByokSpi, ByokUsagePointDto, ByokValidationDto, CommunityByokSpi,
  CreateByokLocalLeaseProviderSpiInput, CreateByokLocalLeaseSpiInput, CreateByokProfileSpiInput,
  ProbeByokDraftSpiInput, ProbeByokProfileSpiInput, ReorderByokProfilesSpiInput, ReplaceByokProfileSpiInput,
  RotateByokCredentialSpiInput,
};
pub use calendar::CalendarProviderSpi;
use chrono::{DateTime, Utc};
pub use cloud_admin::CloudAdminSpi;
pub use collaboration::{DocGrantSpi, MemberRoleRecord, MemberRoleSpi};
pub use copilot::{
  CleanupCopilotSessionsSpiInput, CommunityCopilotPolicySpi, CommunityCopilotRuntime, CopilotAttachmentObject,
  CopilotChatMessageRecord, CopilotHistoryOrder, CopilotHistoryRecord, CopilotPolicySpi, CopilotQuotaRecord,
  CopilotRouteOptionsRecord, CopilotRouteTargetRecord, CopilotRuntimeSpi, CopilotScopeMode,
  CopilotSessionSummaryRecord, CopilotSseFrame, CopilotSseStream, CopilotStreamObjectRecord, CopilotStreamSpiInput,
  CreateCopilotMessageSpiInput, CreateCopilotSessionSpiInput, DownloadCopilotAttachmentSpiInput,
  ForkCopilotSessionSpiInput, ListCopilotChatsSpiInput, ListCopilotHistoriesSpiInput, ListCopilotSessionsSpiInput,
  PaginatedCopilotHistoriesRecord, PreparedCopilotSseStream, UpdateCopilotSessionSpiInput,
  UploadCopilotAttachmentSpiInput, UploadedCopilotFile,
};
pub use disposition::DomainDispositionHandler;
pub use doc_analytics::DocAnalyticsSpi;
pub use embedding::{
  AddWorkspaceArtifactInput, BoxedWorkspaceArtifactLock, CommunityCopilotEmbeddingSpi, CopilotEmbeddingSpi,
  EmbeddingPagination, VectorDocSearchHit, WorkspaceArtifactLock, WorkspaceArtifactPage, WorkspaceArtifactRecord,
  WorkspaceIgnoredDocPage, WorkspaceIgnoredDocRecord,
};
pub use license::LicenseSpi;
pub use mail::{MailContent, MailTemplateSpi};
pub use server_types::BillingSubject;
use server_types::{AccessGrant, DomainError};
use sqlx::{Postgres, Transaction};
pub use transcript::{
  AudioSliceManifestItemRecord, AudioSlicePayload, AudioSliceUpload, CommunityCopilotTranscriptSpi,
  CopilotTranscriptSpi, MAX_TRANSCRIPT_SLICE_BYTES, MAX_TRANSCRIPT_SLICE_COUNT, MeetingActionItemRecord,
  MeetingSummaryV2Record, NormalizedTranscriptSegmentRecord, SubmitTranscriptTaskSpiInput, TranscriptItemRecord,
  TranscriptJobStatus, TranscriptQualityRecord, TranscriptSourceAudioInputRecord, TranscriptSourceAudioRecord,
  TranscriptTaskRecord,
};

/// Refusal text for the operations that only the commercial edition performs.
pub const PRO_EDITION_REQUIRED_MESSAGE: &str = "请联系我们获得 Pro 镜像访问权限";

pub fn pro_edition_required() -> DomainError {
  DomainError::Forbidden(PRO_EDITION_REQUIRED_MESSAGE.to_owned())
}

#[async_trait::async_trait]
pub trait QuotaGate: Send + Sync + 'static {
  async fn resolve_workspace_grant(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError>;

  /// Gets the grant assigned to the workspace for BYOK access checks.
  async fn resolve_workspace_byok_grant(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    self.resolve_workspace_grant(tx, workspace_id, now).await
  }

  async fn resolve_user_grant(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _user_id: &str,
    _now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    Ok(AccessGrant::community())
  }

  async fn check_seat_admission(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    current_active_seats: i32,
    adding_seats: i32,
    now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError>;

  /// Whether members can hold the workspace `Admin` role under `grant`.
  /// Otherwise an existing `Admin` acts as a `Member`.
  fn grants_workspace_admin(&self, _grant: &AccessGrant) -> bool {
    false
  }
}

pub trait SessionPolicyHook: Send + Sync + 'static {
  fn on_session_created<'a>(
    &'a self,
    tx: &'a mut Transaction<'_, Postgres>,
    user_id: &'a str,
    session_id: &'a str,
    now: DateTime<Utc>,
  ) -> Pin<Box<dyn Future<Output = Result<(), DomainError>> + Send + 'a>>;
}

/// Request network source metadata passed to [`RateLimitPolicy`] for
/// rolling-window rate limiting by extensions.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RequestSource {
  pub trusted: bool,
  pub ip: Option<String>,
  pub asn: Option<u32>,
}

/// Deferred side effect executed after the caller rolls back a rejected
/// rate-limited transaction and releases its pooled database connection.
pub type PostRollbackEffect = Pin<Box<dyn Future<Output = Result<(), DomainError>> + Send>>;

/// Structured rate-limit rejection carrying an optional post-rollback side
/// effect (such as out-of-transaction invite abuse quarantine persistence).
pub struct RateLimitRejection {
  pub error: DomainError,
  pub post_rollback: Option<PostRollbackEffect>,
}

impl std::fmt::Debug for RateLimitRejection {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RateLimitRejection")
      .field("error", &self.error)
      .field("has_post_rollback", &self.post_rollback.is_some())
      .finish()
  }
}

impl RateLimitRejection {
  pub fn new(error: DomainError) -> Self {
    Self {
      error,
      post_rollback: None,
    }
  }

  pub fn with_post_rollback(error: DomainError, post_rollback: PostRollbackEffect) -> Self {
    Self {
      error,
      post_rollback: Some(post_rollback),
    }
  }

  /// Runs any deferred side effect after the caller has rolled back its outer
  /// transaction, then returns the original [`DomainError`].
  pub async fn apply_post_rollback(self) -> Result<DomainError, DomainError> {
    if let Some(effect) = self.post_rollback {
      effect.await?;
    }
    Ok(self.error)
  }
}

impl From<DomainError> for RateLimitRejection {
  fn from(error: DomainError) -> Self {
    Self::new(error)
  }
}

#[async_trait::async_trait]
pub trait RateLimitPolicy: Send + Sync + 'static {
  async fn check_auth_mail(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    mail_name: &str,
    normalized_email: &str,
    recipient_user_id: Option<&str>,
    source: Option<&RequestSource>,
    now: DateTime<Utc>,
  ) -> Result<(), DomainError>;

  async fn check_workspace_invite(
    &self,
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: &str,
    inviter_id: &str,
    target_emails: &[&str],
    source: Option<&RequestSource>,
    now: DateTime<Utc>,
  ) -> Result<(), RateLimitRejection>;

  async fn check_workspace_invite_link(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    _inviter_id: &str,
    _source: Option<&RequestSource>,
    _now: DateTime<Utc>,
  ) -> Result<(), RateLimitRejection> {
    Ok(())
  }
}

#[async_trait::async_trait]
pub trait CopilotRealtimeSpi: Send + Sync + 'static {
  async fn get_transcript_task(
    &self,
    _user_id: &str,
    _workspace_id: &str,
    _blob_id: Option<&str>,
    _task_id: Option<&str>,
  ) -> Result<serde_json::Value, DomainError> {
    Err(DomainError::Forbidden("Copilot transcription is unavailable.".into()))
  }

  async fn retry_transcript_task(
    &self,
    _user_id: &str,
    _workspace_id: &str,
    _task_id: &str,
  ) -> Result<serde_json::Value, DomainError> {
    Err(DomainError::Forbidden("Copilot transcription is unavailable.".into()))
  }

  async fn authorize_transcript_task(
    &self,
    _user_id: &str,
    _workspace_id: &str,
    _task_id: &str,
  ) -> Result<(), DomainError> {
    Err(DomainError::Forbidden("Copilot transcription is unavailable.".into()))
  }

  async fn get_embedding_progress(
    &self,
    _user_id: &str,
    _workspace_id: &str,
  ) -> Result<serde_json::Value, DomainError> {
    Err(DomainError::Forbidden("Copilot embedding is unavailable.".into()))
  }

  async fn authorize_embedding_progress(&self, _user_id: &str, _workspace_id: &str) -> Result<(), DomainError> {
    Err(DomainError::Forbidden("Copilot embedding is unavailable.".into()))
  }

  async fn delegated_editor_upsert(
    &self,
    user_id: &str,
    connection_id: &str,
    input: serde_json::Value,
  ) -> Result<serde_json::Value, DomainError>;

  async fn delegated_editor_release(
    &self,
    user_id: &str,
    input: serde_json::Value,
  ) -> Result<serde_json::Value, DomainError>;

  async fn delegated_tool_respond(
    &self,
    user_id: &str,
    input: serde_json::Value,
  ) -> Result<serde_json::Value, DomainError>;

  fn on_remote_delegated_lease_upserted(&self, _payload: serde_json::Value) {}

  fn on_remote_delegated_lease_released(&self, _payload: serde_json::Value) {}

  fn on_remote_delegated_tool_responded(&self, _payload: serde_json::Value) {}

  fn on_connection_disconnected(&self, _connection_id: &str) {}
}

pub trait ServerExtension: Send + Sync + 'static {
  fn edition_name(&self) -> &'static str;
  /// Whether this edition allows starting in [`server_types::DeploymentMode::Cloud`].
  /// The community edition returns `false`; commercial editions override this to `true`.
  fn allows_cloud_deployment(&self) -> bool {
    false
  }
  /// Whether this edition advertises `ServerFeature::SelfhostedPro` in self-hosted
  /// mode and bypasses the community OSS commercial-license downgrade guard.
  fn is_selfhosted_pro(&self) -> bool {
    false
  }
  /// Whether this self-hosted instance runs in a statically configured
  /// air-gapped offline or embedded license mode that must make zero outbound
  /// network calls.
  fn is_airgapped_selfhosted(&self) -> bool {
    false
  }
  fn quota_gate(&self) -> Arc<dyn QuotaGate>;
  fn session_policy(&self) -> Arc<dyn SessionPolicyHook>;
  fn copilot_policy(&self) -> Arc<dyn CopilotPolicySpi>;
  fn uses_community_copilot(&self) -> bool {
    false
  }
  fn copilot_runtime(&self) -> Arc<dyn CopilotRuntimeSpi> {
    Arc::new(CommunityCopilotRuntime)
  }
  fn byok_spi(&self) -> Arc<dyn ByokSpi> {
    Arc::new(CommunityByokSpi)
  }
  fn copilot_embedding_spi(&self) -> Arc<dyn CopilotEmbeddingSpi> {
    Arc::new(CommunityCopilotEmbeddingSpi)
  }
  fn copilot_transcript_spi(&self) -> Arc<dyn CopilotTranscriptSpi> {
    Arc::new(CommunityCopilotTranscriptSpi)
  }
  fn copilot_realtime_spi(&self) -> Option<Arc<dyn CopilotRealtimeSpi>> {
    None
  }
  fn mcp_write_tools(&self) -> Option<Arc<dyn mcp::McpWriteTools>> {
    None
  }
  fn available_user_features(&self) -> &'static [&'static str] {
    &["administrator"]
  }
  fn rate_limit_policy(&self) -> Arc<dyn RateLimitPolicy> {
    Arc::new(CommunityRateLimitPolicy)
  }
  fn billing_spi(&self) -> Arc<dyn BillingSpi> {
    Arc::new(CommunityBillingSpi)
  }
  fn license_spi(&self) -> Option<Arc<dyn LicenseSpi>> {
    None
  }
  fn cloud_admin_spi(&self) -> Option<Arc<dyn CloudAdminSpi>> {
    None
  }
  fn doc_analytics_spi(&self) -> Option<Arc<dyn DocAnalyticsSpi>> {
    None
  }
  fn doc_grant_spi(&self) -> Option<Arc<dyn DocGrantSpi>> {
    None
  }
  fn member_role_spi(&self) -> Option<Arc<dyn MemberRoleSpi>> {
    None
  }
  fn mail_template_spi(&self) -> Option<Arc<dyn MailTemplateSpi>> {
    None
  }
  fn calendar_provider_spi(&self) -> Option<Arc<dyn CalendarProviderSpi>> {
    None
  }
  fn extra_router(&self) -> Option<axum::Router> {
    None
  }
}

/// Community quota gate with the fixed [`AccessGrant::community`] grant.
#[derive(Clone, Copy, Debug, Default)]
pub struct CommunityQuotaGate;

impl CommunityQuotaGate {
  pub fn new() -> Self {
    Self
  }
}

#[async_trait::async_trait]
impl QuotaGate for CommunityQuotaGate {
  async fn resolve_workspace_grant(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    _now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    Ok(AccessGrant::community())
  }

  async fn check_seat_admission(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    current_active_seats: i32,
    adding_seats: i32,
    _now: DateTime<Utc>,
  ) -> Result<AccessGrant, DomainError> {
    if current_active_seats < 0 || adding_seats < 0 {
      return Err(DomainError::Validation("seat counts must be non-negative".into()));
    }
    let grant = AccessGrant::community();
    let projected = current_active_seats
      .checked_add(adding_seats)
      .ok_or_else(|| DomainError::Validation("seat count overflow".into()))?;
    if projected > grant.limits.seat_limit {
      return Err(DomainError::QuotaExceeded {
        kind: "seat_limit",
        message: format!(
          "workspace seat limit exceeded: {projected} > {}",
          grant.limits.seat_limit
        ),
      });
    }
    Ok(grant)
  }
}

/// Default community session policy hook (no extra session restrictions).
#[derive(Clone, Copy, Debug, Default)]
pub struct CommunitySessionPolicyHook;

impl SessionPolicyHook for CommunitySessionPolicyHook {
  fn on_session_created<'a>(
    &'a self,
    _tx: &'a mut Transaction<'_, Postgres>,
    _user_id: &'a str,
    _session_id: &'a str,
    _now: DateTime<Utc>,
  ) -> Pin<Box<dyn Future<Output = Result<(), DomainError>> + Send + 'a>> {
    Box::pin(async { Ok(()) })
  }
}

/// Default community rate-limit policy (allows all requests).
#[derive(Clone, Copy, Debug, Default)]
pub struct CommunityRateLimitPolicy;

#[async_trait::async_trait]
impl RateLimitPolicy for CommunityRateLimitPolicy {
  async fn check_auth_mail(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _mail_name: &str,
    _normalized_email: &str,
    _recipient_user_id: Option<&str>,
    _source: Option<&RequestSource>,
    _now: DateTime<Utc>,
  ) -> Result<(), DomainError> {
    Ok(())
  }

  async fn check_workspace_invite(
    &self,
    _tx: &mut Transaction<'_, Postgres>,
    _workspace_id: &str,
    _inviter_id: &str,
    _target_emails: &[&str],
    _source: Option<&RequestSource>,
    _now: DateTime<Utc>,
  ) -> Result<(), RateLimitRejection> {
    Ok(())
  }
}

/// Open-source community edition [`ServerExtension`] implementation.
#[derive(Clone)]
pub struct CommunityExtension {
  quota_gate: Arc<dyn QuotaGate>,
  session_policy: Arc<dyn SessionPolicyHook>,
  copilot_policy: Arc<dyn CopilotPolicySpi>,
  rate_limit_policy: Arc<dyn RateLimitPolicy>,
}

impl std::fmt::Debug for CommunityExtension {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("CommunityExtension")
      .field("edition", &self.edition_name())
      .finish()
  }
}

impl Default for CommunityExtension {
  fn default() -> Self {
    Self::new()
  }
}

impl CommunityExtension {
  pub fn new() -> Self {
    Self {
      quota_gate: Arc::new(CommunityQuotaGate::new()),
      session_policy: Arc::new(CommunitySessionPolicyHook),
      copilot_policy: Arc::new(CommunityCopilotPolicySpi),
      rate_limit_policy: Arc::new(CommunityRateLimitPolicy),
    }
  }
}

impl ServerExtension for CommunityExtension {
  fn uses_community_copilot(&self) -> bool {
    true
  }
  fn edition_name(&self) -> &'static str {
    "community"
  }

  fn quota_gate(&self) -> Arc<dyn QuotaGate> {
    Arc::clone(&self.quota_gate)
  }

  fn session_policy(&self) -> Arc<dyn SessionPolicyHook> {
    Arc::clone(&self.session_policy)
  }

  fn copilot_policy(&self) -> Arc<dyn CopilotPolicySpi> {
    Arc::clone(&self.copilot_policy)
  }

  fn rate_limit_policy(&self) -> Arc<dyn RateLimitPolicy> {
    Arc::clone(&self.rate_limit_policy)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use server_types::{LicenseTier, Limits, Rights};

  #[tokio::test]
  async fn community_extension_edition_and_defaults() {
    let ext = CommunityExtension::new();
    assert_eq!(ext.edition_name(), "community");
    assert!(!ext.allows_cloud_deployment());
    assert!(!ext.is_selfhosted_pro());
    assert!(ext.extra_router().is_none());
    assert!(ext.license_spi().is_none());
    assert!(ext.cloud_admin_spi().is_none());
    assert!(ext.doc_analytics_spi().is_none());
    assert!(ext.doc_grant_spi().is_none());
    assert!(ext.member_role_spi().is_none());
    assert!(ext.mail_template_spi().is_none());
    assert!(ext.calendar_provider_spi().is_none());
    let runtime = ext.copilot_runtime();
    assert!(!runtime.is_enabled());
    assert!(!runtime.is_effectively_enabled(true).await);
    assert!(matches!(
      runtime.assert_enabled(true).await,
      Err(DomainError::Forbidden(msg)) if msg == "Copilot is disabled."
    ));
  }

  #[tokio::test]
  async fn community_copilot_policy_checks_byok_readonly_and_non_commercial_server_copilot() {
    let policy = CommunityCopilotPolicySpi;
    let active_default = AccessGrant::community();
    assert!(matches!(
      policy.check_copilot_allowed(&active_default, false).await,
      Err(DomainError::Forbidden(_))
    ));
    assert!(policy.check_copilot_allowed(&active_default, true).await.is_ok());

    let no_byok = AccessGrant {
      rights: Rights {
        copilot_byok: false,
        ..active_default.rights
      },
      ..active_default.clone()
    };
    assert!(matches!(
      policy.check_copilot_allowed(&no_byok, true).await,
      Err(DomainError::Forbidden(_))
    ));

    // A non-commercial grant that claims unlimited server copilot still gets BYOK only.
    for tier in [
      LicenseTier::SelfhostDefault,
      LicenseTier::SelfhostTeam,
      LicenseTier::SelfhostEnterprise,
    ] {
      let over_claimed = AccessGrant {
        tier,
        rights: Rights {
          commercial: false,
          copilot_byok: true,
          unlimited_copilot: true,
        },
        ..active_default.clone()
      };
      assert!(
        matches!(
          policy.check_copilot_allowed(&over_claimed, false).await,
          Err(DomainError::Forbidden(_))
        ),
        "{tier:?}"
      );
      assert!(
        policy.check_copilot_allowed(&over_claimed, true).await.is_ok(),
        "{tier:?}"
      );
    }

    let readonly = AccessGrant {
      tier: LicenseTier::SelfhostDefault,
      billing_subject: BillingSubject::Owner,
      seat_quantity: Some(0),
      expires_at: None,
      limits: Limits {
        blob_limit_bytes: 0,
        storage_quota_bytes: 0,
        seat_limit: 0,
        seat_quota_bytes: None,
        history_period_seconds: 0,
        copilot_action_limit: Some(0),
      },
      rights: Rights {
        commercial: false,
        copilot_byok: false,
        unlimited_copilot: false,
      },
      diagnostics: vec!["readonly".into()],
    };
    assert!(matches!(
      policy.check_copilot_allowed(&readonly, false).await,
      Err(DomainError::QuotaExceeded { kind: "copilot", .. })
    ));
  }
}

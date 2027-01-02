use std::sync::Arc;

use server_spi::{
  BillingSpi, ByokSpi, CalendarProviderSpi, CloudAdminSpi, CopilotEmbeddingSpi, CopilotPolicySpi, CopilotRealtimeSpi,
  CopilotRuntimeSpi, CopilotTranscriptSpi, DocAnalyticsSpi, DocGrantSpi, LicenseSpi, MailTemplateSpi, MemberRoleSpi,
  QuotaGate, RateLimitPolicy, ServerExtension, SessionPolicyHook, mcp::McpWriteTools,
};
use server_types::DomainError;

use super::{ByokService, CopilotRuntime, CopilotService, DelegatedEditorService};

pub struct CommunityCopilot {
  base: Arc<dyn ServerExtension>,
  copilot: Arc<CopilotService>,
  byok: Arc<ByokService>,
  realtime: Arc<DelegatedEditorService>,
}

impl CommunityCopilot {
  pub fn new(
    base: Arc<dyn ServerExtension>,
    runtime: Arc<CopilotRuntime>,
    event_bus: Arc<dyn server_domain::events::EventBusPublisher>,
  ) -> Result<Self, DomainError> {
    let ignore_app_config_enabled =
      runtime.deployment() == server_types::DeploymentMode::Selfhosted && !base.is_selfhosted_pro();
    let copilot =
      Arc::new(CopilotService::new(Arc::clone(&runtime)).with_ignore_app_config_enabled(ignore_app_config_enabled));
    let byok = Arc::new(ByokService::new());
    byok.bind_runtime(Arc::clone(&runtime))?;
    let realtime = Arc::new(DelegatedEditorService::new());
    realtime.bind(Arc::clone(&runtime), Some(event_bus))?;
    runtime.bind_delegated_spi(Arc::clone(&realtime));
    Ok(Self {
      base,
      copilot,
      byok,
      realtime,
    })
  }
}

impl ServerExtension for CommunityCopilot {
  fn edition_name(&self) -> &'static str {
    self.base.edition_name()
  }
  fn allows_cloud_deployment(&self) -> bool {
    self.base.allows_cloud_deployment()
  }
  fn is_selfhosted_pro(&self) -> bool {
    self.base.is_selfhosted_pro()
  }
  fn uses_community_copilot(&self) -> bool {
    self.base.uses_community_copilot()
  }
  fn quota_gate(&self) -> Arc<dyn QuotaGate> {
    self.base.quota_gate()
  }
  fn rate_limit_policy(&self) -> Arc<dyn RateLimitPolicy> {
    self.base.rate_limit_policy()
  }
  fn billing_spi(&self) -> Arc<dyn BillingSpi> {
    self.base.billing_spi()
  }
  fn session_policy(&self) -> Arc<dyn SessionPolicyHook> {
    self.base.session_policy()
  }
  fn copilot_policy(&self) -> Arc<dyn CopilotPolicySpi> {
    self.base.copilot_policy()
  }

  fn copilot_runtime(&self) -> Arc<dyn CopilotRuntimeSpi> {
    self.copilot.clone()
  }
  fn byok_spi(&self) -> Arc<dyn ByokSpi> {
    self.byok.clone()
  }
  fn copilot_realtime_spi(&self) -> Option<Arc<dyn CopilotRealtimeSpi>> {
    Some(self.realtime.clone())
  }
  fn copilot_embedding_spi(&self) -> Arc<dyn CopilotEmbeddingSpi> {
    self.base.copilot_embedding_spi()
  }
  fn copilot_transcript_spi(&self) -> Arc<dyn CopilotTranscriptSpi> {
    self.base.copilot_transcript_spi()
  }
  fn mcp_write_tools(&self) -> Option<Arc<dyn McpWriteTools>> {
    self.base.mcp_write_tools()
  }
  fn available_user_features(&self) -> &'static [&'static str] {
    self.base.available_user_features()
  }
  fn license_spi(&self) -> Option<Arc<dyn LicenseSpi>> {
    self.base.license_spi()
  }
  fn cloud_admin_spi(&self) -> Option<Arc<dyn CloudAdminSpi>> {
    self.base.cloud_admin_spi()
  }
  fn doc_analytics_spi(&self) -> Option<Arc<dyn DocAnalyticsSpi>> {
    self.base.doc_analytics_spi()
  }
  fn doc_grant_spi(&self) -> Option<Arc<dyn DocGrantSpi>> {
    self.base.doc_grant_spi()
  }
  fn member_role_spi(&self) -> Option<Arc<dyn MemberRoleSpi>> {
    self.base.member_role_spi()
  }
  fn mail_template_spi(&self) -> Option<Arc<dyn MailTemplateSpi>> {
    self.base.mail_template_spi()
  }
  fn calendar_provider_spi(&self) -> Option<Arc<dyn CalendarProviderSpi>> {
    self.base.calendar_provider_spi()
  }
  fn extra_router(&self) -> Option<axum::Router> {
    self.base.extra_router()
  }
}

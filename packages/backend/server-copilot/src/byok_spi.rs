use std::sync::{Arc, OnceLock};

use chrono::{DateTime, TimeZone, Utc};

use super::{
  ByokLocalLeaseProviderInput, CopilotRuntime, CreateByokLocalLeaseInput, byok_catalog, definition_from_dto,
};
use server_spi::{
  ByokLocalLeaseDto, ByokProbeResultDto, ByokProfileDto, ByokSettingsDto, ByokSpi, ByokUsagePointDto,
  CreateByokLocalLeaseSpiInput, CreateByokProfileSpiInput, ProbeByokDraftSpiInput, ProbeByokProfileSpiInput,
  ReorderByokProfilesSpiInput, ReplaceByokProfileSpiInput, RotateByokCredentialSpiInput,
};
use server_types::DomainError;

const BYOK_ENTITLEMENT_ERROR: &str = "BYOK requires a Pro, Team, Believer, or AI entitlement.";

#[derive(Clone, Default)]
pub struct ByokService {
  runtime: Arc<OnceLock<Arc<CopilotRuntime>>>,
}

impl std::fmt::Debug for ByokService {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ByokService")
      .field("runtime_bound", &self.runtime.get().is_some())
      .finish()
  }
}

impl ByokService {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn bind_runtime(&self, runtime: Arc<CopilotRuntime>) -> Result<(), DomainError> {
    self
      .runtime
      .set(runtime)
      .map_err(|_| DomainError::PreconditionFailed("BYOK runtime already bound".to_string()))
  }

  fn runtime(&self) -> Result<&Arc<CopilotRuntime>, DomainError> {
    self
      .runtime
      .get()
      .ok_or_else(|| DomainError::Forbidden("copilot_disabled".to_string()))
  }

  async fn require_server_byok(
    &self,
    workspace_id: &str,
    actor_user_id: &str,
  ) -> Result<&Arc<CopilotRuntime>, DomainError> {
    let runtime = self.runtime()?;
    let now = Utc::now();
    runtime
      .assert_workspace_byok_permission(workspace_id, actor_user_id, false, now)
      .await?;
    let (server_entitled, _) = runtime.evaluate_byok_entitlements(workspace_id, None, now).await?;
    if !server_entitled {
      return Err(DomainError::Forbidden(BYOK_ENTITLEMENT_ERROR.to_string()));
    }
    Ok(runtime)
  }
}

#[async_trait::async_trait]
impl ByokSpi for ByokService {
  fn is_enabled(&self) -> bool {
    self.runtime.get().is_some()
  }

  async fn get_settings(&self, actor_user_id: &str, workspace_id: &str) -> Result<ByokSettingsDto, DomainError> {
    let runtime = self.runtime()?;
    let now = Utc::now();
    runtime
      .assert_workspace_byok_permission(workspace_id, actor_user_id, false, now)
      .await?;
    let (server_entitled, local_entitled) = runtime
      .evaluate_byok_entitlements(workspace_id, Some(actor_user_id), now)
      .await?;
    let profiles = if server_entitled {
      runtime.list_byok_profiles(workspace_id).await?
    } else {
      Vec::new()
    };
    let byok_policy = runtime.effective_byok_policy().await?;
    Ok(ByokSettingsDto {
      workspace_id: workspace_id.to_owned(),
      entitled: server_entitled || local_entitled,
      server_entitled,
      local_entitled,
      profiles,
      policy: byok_policy.project(),
      catalog: byok_catalog(byok_policy.allowed_providers()),
    })
  }

  async fn get_usage(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
  ) -> Result<Vec<ByokUsagePointDto>, DomainError> {
    let runtime = self.runtime()?;
    runtime
      .assert_workspace_byok_permission(workspace_id, actor_user_id, false, Utc::now())
      .await?;
    runtime.aggregate_byok_usage(workspace_id, from, to).await
  }

  async fn create_profile(&self, input: CreateByokProfileSpiInput) -> Result<ByokProfileDto, DomainError> {
    let runtime = self
      .require_server_byok(&input.workspace_id, &input.actor_user_id)
      .await?;
    if input.description_omitted {
      return Err(DomainError::Validation(
        "description must be explicitly provided (string or null)".to_string(),
      ));
    }
    runtime.create_byok_profile(input).await
  }

  async fn replace_profile(&self, input: ReplaceByokProfileSpiInput) -> Result<ByokProfileDto, DomainError> {
    let runtime = self
      .require_server_byok(&input.workspace_id, &input.actor_user_id)
      .await?;
    if input.description_omitted {
      return Err(DomainError::Validation(
        "description must be explicitly provided (string or null)".to_string(),
      ));
    }
    runtime.replace_byok_profile(input).await
  }

  async fn rotate_credential(&self, input: RotateByokCredentialSpiInput) -> Result<ByokProfileDto, DomainError> {
    self
      .require_server_byok(&input.workspace_id, &input.actor_user_id)
      .await?
      .rotate_byok_credential(input)
      .await
  }

  async fn delete_profile(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    profile_id: &str,
  ) -> Result<bool, DomainError> {
    self
      .require_server_byok(workspace_id, actor_user_id)
      .await?
      .delete_byok_profile(workspace_id, profile_id)
      .await
  }

  async fn reorder_profiles(&self, input: ReorderByokProfilesSpiInput) -> Result<Vec<ByokProfileDto>, DomainError> {
    self
      .require_server_byok(&input.workspace_id, &input.actor_user_id)
      .await?
      .reorder_byok_profiles(input)
      .await
  }

  async fn probe_profile(
    &self,
    actor_user_id: &str,
    input: ProbeByokProfileSpiInput,
  ) -> Result<ByokProbeResultDto, DomainError> {
    self
      .require_server_byok(&input.workspace_id, actor_user_id)
      .await?
      .probe_byok_profile(input)
      .await
  }

  async fn probe_draft(
    &self,
    actor_user_id: &str,
    input: ProbeByokDraftSpiInput,
  ) -> Result<ByokProbeResultDto, DomainError> {
    let runtime = self.runtime()?;
    let now = Utc::now();
    runtime
      .assert_workspace_byok_permission(&input.workspace_id, actor_user_id, false, now)
      .await?;
    let has_profile_id = input.profile_id.as_deref().is_some_and(|s| !s.is_empty());
    let (server, local) = runtime
      .evaluate_byok_entitlements(&input.workspace_id, (!has_profile_id).then_some(actor_user_id), now)
      .await?;
    let entitled = if has_profile_id { server } else { server || local };
    if !entitled {
      return Err(DomainError::Forbidden(BYOK_ENTITLEMENT_ERROR.to_string()));
    }
    runtime.probe_byok_draft(input).await
  }

  async fn create_local_lease(&self, input: CreateByokLocalLeaseSpiInput) -> Result<ByokLocalLeaseDto, DomainError> {
    let runtime = self.runtime()?;
    let now = Utc::now();
    runtime
      .assert_workspace_byok_permission(&input.workspace_id, &input.user_id, true, now)
      .await?;
    let (_, local_entitled) = runtime
      .evaluate_byok_entitlements(&input.workspace_id, Some(&input.user_id), now)
      .await?;
    if !local_entitled {
      return Err(DomainError::Forbidden(BYOK_ENTITLEMENT_ERROR.to_string()));
    }
    if input.providers.len() > 16 {
      return Err(DomainError::Validation(
        "too many BYOK local lease providers".to_string(),
      ));
    }
    if input.providers.iter().any(|p| p.description_omitted) {
      return Err(DomainError::Validation(
        "description must be explicitly provided (string or null)".to_string(),
      ));
    }
    let providers = input
      .providers
      .into_iter()
      .map(|p| {
        Ok(ByokLocalLeaseProviderInput {
          provider: p.provider,
          name: p.name,
          description: p.description,
          credential: p.credential,
          definition: definition_from_dto(p.definition)?,
          enabled: p.enabled,
        })
      })
      .collect::<Result<Vec<_>, DomainError>>()?;
    let lease = runtime
      .create_byok_local_lease(
        CreateByokLocalLeaseInput {
          workspace_id: input.workspace_id,
          user_id: input.user_id,
          providers,
        },
        now,
      )
      .await?;
    let expires_at = Utc
      .timestamp_millis_opt(lease.expires_at_ms)
      .single()
      .ok_or_else(|| DomainError::Internal("invalid BYOK local lease expiry timestamp".to_string()))?;
    Ok(ByokLocalLeaseDto {
      lease_id: lease.lease_id,
      expires_at,
    })
  }
}

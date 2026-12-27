use server_spi::CopilotRouteOptionsRecord;
use server_types::{DeploymentMode, DomainError};

use super::CopilotRuntime;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ResolvedPromptMeta {
  pub name: String,
  pub action: Option<String>,
}

impl CopilotRuntime {
  pub(super) fn lookup_prompt_meta(&self, prompt_name: &str) -> Result<Option<ResolvedPromptMeta>, DomainError> {
    if let Some(action) = super::prompt_catalog::builtin_prompt_action(prompt_name) {
      return Ok(Some(ResolvedPromptMeta {
        name: prompt_name.to_owned(),
        action: action.map(str::to_owned),
      }));
    }
    if let Some(action) = self
      .hooks
      .routing
      .as_ref()
      .and_then(|routing| routing.prompt_action(prompt_name))
    {
      return Ok(Some(ResolvedPromptMeta {
        name: prompt_name.to_owned(),
        action,
      }));
    }
    Ok(None)
  }

  pub fn provider_system_prompt(
    &self,
    target: &super::StreamTarget,
    name: &str,
  ) -> Result<Option<String>, DomainError> {
    if target.using_byok {
      return Ok(None);
    }
    self.official_system_prompt(name).map(Some)
  }

  pub fn official_system_prompt(&self, prompt_name: &str) -> Result<String, DomainError> {
    self
      .hooks
      .routing
      .as_ref()
      .ok_or_else(|| DomainError::Validation("copilot_prompt_invalid".into()))?
      .system_prompt(prompt_name)
  }

  pub(super) async fn route_options_v2(
    &self,
    user_id: &str,
    deployment: DeploymentMode,
    app_config_copilot_enabled: bool,
    prompt_name: &str,
  ) -> Result<Option<CopilotRouteOptionsRecord>, DomainError> {
    if let Some(routing) = &self.hooks.routing {
      return routing
        .options(self, user_id, deployment, app_config_copilot_enabled, prompt_name)
        .await;
    }
    Ok(
      (prompt_name == "Chat With AFFiNE AI").then(|| CopilotRouteOptionsRecord {
        route_id: "chat".to_owned(),
        default_target_id: None,
        choices: Vec::new(),
      }),
    )
  }
}

pub(super) fn check_session_prompt_compatibility(
  doc_id: Option<&str>,
  pinned: bool,
  prompt: &ResolvedPromptMeta,
) -> Result<(), DomainError> {
  let is_action = prompt.action.as_deref().is_some_and(|a| !a.trim().is_empty());
  if is_action && (pinned || doc_id.is_none()) {
    return Err(DomainError::Validation("copilot_prompt_invalid".to_owned()));
  }
  Ok(())
}

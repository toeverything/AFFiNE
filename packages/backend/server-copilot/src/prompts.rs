use server_spi::CopilotRouteOptionsRecord;
use server_types::{DeploymentMode, DomainError};

use super::{CopilotRuntime, PromptSource, StreamMode, StreamTarget};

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

  pub fn provider_system_prompt(&self, target: &StreamTarget, name: &str) -> Result<Option<String>, DomainError> {
    match self.provider_prompt_source(target, name)? {
      PromptSource::UseBuiltinCatalog => Ok(None),
      PromptSource::ExternalSystemPrompt(system) => Ok(Some(system)),
    }
  }

  pub(super) fn stream_text_prompt<'a>(
    &self,
    mode: StreamMode,
    target: &StreamTarget,
    name: &'a str,
    is_legacy_action: bool,
  ) -> Result<(Option<&'a str>, Option<String>), DomainError> {
    if matches!(mode, StreamMode::Images | StreamMode::Action) {
      return Ok((None, None));
    }

    match self.provider_prompt_source(target, name)? {
      PromptSource::UseBuiltinCatalog => {
        if !super::prompt_catalog::has_builtin_prompt(name) {
          return Err(DomainError::Validation("copilot_prompt_invalid".into()));
        }
        Ok((Some(name), None))
      }
      PromptSource::ExternalSystemPrompt(system) => Ok((is_legacy_action.then_some(name), Some(system))),
    }
  }

  fn provider_prompt_source(&self, target: &StreamTarget, prompt_name: &str) -> Result<PromptSource, DomainError> {
    if target.using_byok {
      return Ok(PromptSource::UseBuiltinCatalog);
    }
    self
      .hooks
      .routing
      .as_ref()
      .ok_or_else(|| DomainError::Validation("copilot_prompt_invalid".into()))?
      .prompt_source(prompt_name)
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

use server_db::WorkloadTier;
use zeroize::Zeroizing;

use super::{
  ByokModelDeclaration, CopilotRuntime, ProfileRow, StreamTarget, decrypt_secret, parse_definition, server_aad,
};
use server_types::DomainError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamCapability {
  TextChat,
  Image,
}

impl StreamCapability {
  fn matches(self, decl: &ByokModelDeclaration) -> bool {
    match self {
      Self::TextChat => decl.supports_text_chat(),
      Self::Image => decl.supports_image_generation(),
    }
  }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StreamRouteRequest<'a> {
  pub lease_id: Option<&'a str>,
  pub profile_id: Option<&'a str>,
  pub route_target_id: Option<&'a str>,
  pub requested_model: Option<&'a str>,
  pub prompt_name: Option<&'a str>,
  pub executed_prompt_name: Option<&'a str>,
  pub capability: Option<StreamCapability>,
  pub reasoning_requested: bool,
}

pub fn reasoning_query_enabled(value: &str) -> bool {
  value.eq_ignore_ascii_case("true") || value == "1" || value.eq_ignore_ascii_case("yes")
}

fn parse_route_target(route_target_id: Option<&str>) -> (Option<&str>, Option<&str>) {
  let Some(raw) = route_target_id.map(str::trim).filter(|s| !s.is_empty()) else {
    return (None, None);
  };
  let Some(stripped) = raw.strip_prefix("byok:") else {
    // Non-`byok:` values identify a managed route target, not a BYOK profile.
    return (None, None);
  };
  if let Some((prof, model)) = stripped.split_once(':') {
    let p = prof.trim();
    let m = model.trim();
    ((!p.is_empty()).then_some(p), (!m.is_empty()).then_some(m))
  } else {
    ((!stripped.is_empty()).then_some(stripped), None)
  }
}

async fn resolve_server_byok_target(
  runtime: &CopilotRuntime,
  workspace_id: &str,
  profile_id: Option<&str>,
  requested_model: Option<&str>,
  capability: StreamCapability,
) -> Result<Option<StreamTarget>, DomainError> {
  let Ok(db) = runtime.db() else {
    return Ok(None);
  };
  let mut tiered = db
    .begin_tiered(WorkloadTier::InteractiveRead)
    .await
    .map_err(|err| DomainError::Internal(format!("begin load server BYOK profiles: {err}")))?;
  let resolved = select_workspace_model(runtime, tiered.tx_mut(), workspace_id, profile_id, |_, model| {
    capability.matches(model) && requested_model.is_none_or(|req| model.model_id == req)
  })
  .await?;
  let _ = tiered.rollback().await;
  Ok(resolved.map(|selection| selection.target))
}

pub struct SelectedWorkspaceModel {
  pub target: StreamTarget,
  pub policy: super::ByokPolicy,
}

pub async fn select_workspace_model(
  runtime: &CopilotRuntime,
  tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  workspace_id: &str,
  profile_id: Option<&str>,
  matches_model: impl Fn(&str, &ByokModelDeclaration) -> bool,
) -> Result<Option<SelectedWorkspaceModel>, DomainError> {
  let rows = sqlx::query_as::<_, ProfileRow>(
    "SELECT id, workspace_id, provider, name, description, encrypted_api_key, \
            definition, sort_order, enabled, revision, credential_generation, validation \
     FROM ai_workspace_byok_configs \
     WHERE workspace_id = $1 AND enabled = true \
     ORDER BY sort_order ASC, created_at ASC",
  )
  .bind(workspace_id)
  .fetch_all(&mut **tx)
  .await
  .map_err(|err| DomainError::Internal(format!("load server BYOK profiles: {err}")))?;
  let policy = runtime.effective_byok_policy_in_tx(tx).await?;

  let cipher = runtime.byok_cipher()?;

  for row in rows {
    if let Some(pid) = profile_id
      && row.id != pid
    {
      continue;
    }
    let Ok(definition) = parse_definition(row.definition) else {
      continue;
    };
    if !policy.allows(&row.provider, &definition.endpoint) {
      continue;
    }
    let matched_model = definition
      .models
      .iter()
      .find(|m| !m.model_id.trim().is_empty() && matches_model(&row.provider, m))
      .map(|m| m.model_id.clone());
    let Some(model) = matched_model else {
      continue;
    };
    let aad = server_aad(
      &row.workspace_id,
      &row.id,
      &row.provider,
      definition.endpoint_identity(),
    );
    let secret = match decrypt_secret(&cipher, &row.encrypted_api_key, &aad) {
      Ok(bytes) => bytes,
      Err(err) => {
        tracing::warn!(
          workspace_id = %row.workspace_id,
          profile_id = %row.id,
          error = %err,
          "skipping undecryptable server BYOK profile"
        );
        continue;
      }
    };
    let Ok(api_key_str) = String::from_utf8(secret) else {
      tracing::warn!(
        workspace_id = %row.workspace_id,
        profile_id = %row.id,
        "skipping server BYOK profile with non-UTF-8 credential"
      );
      continue;
    };
    let api_key = Zeroizing::new(api_key_str);
    let base_url = policy
      .provider_base_url_override(&row.provider)
      .map(str::to_string)
      .unwrap_or(definition.endpoint.resolve_base_url(&row.provider)?);
    return Ok(Some(SelectedWorkspaceModel {
      target: StreamTarget {
        base_url,
        byok_endpoint: Some(definition.endpoint),
        api_key,
        provider: row.provider,
        model,
        using_byok: true,
        provider_source: "byok_server",
        requires_unlimited_copilot: false,
        prompt_reasoning_effort: None,
      },
      policy,
    }));
  }

  Ok(None)
}

pub async fn resolve_stream_target(
  runtime: &CopilotRuntime,
  workspace_id: &str,
  user_id: &str,
  route: StreamRouteRequest<'_>,
) -> Result<StreamTarget, DomainError> {
  let mut target = resolve_stream_target_route(runtime, workspace_id, user_id, route).await?;
  if target.using_byok && !route.reasoning_requested {
    target.prompt_reasoning_effort = route
      .executed_prompt_name
      .or(route.prompt_name)
      .and_then(super::prompt_catalog::builtin_reasoning_effort);
  }
  Ok(target)
}

async fn resolve_stream_target_route(
  runtime: &CopilotRuntime,
  workspace_id: &str,
  user_id: &str,
  route: StreamRouteRequest<'_>,
) -> Result<StreamTarget, DomainError> {
  let capability = route.capability.unwrap_or(StreamCapability::TextChat);
  let (route_profile_id, route_model) = parse_route_target(route.route_target_id);
  let effective_profile_id = route
    .profile_id
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .or(route_profile_id);
  let effective_model = route
    .requested_model
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .or(route_model);

  if let Some(lease_id) = route.lease_id.map(str::trim).filter(|s| !s.is_empty()) {
    let providers = runtime
      .resolve_byok_local_lease(workspace_id, user_id, lease_id)
      .await?;
    let selected = providers
      .into_iter()
      .find(|p| {
        p.definition
          .models
          .iter()
          .any(|d| capability.matches(d) && effective_model.is_none_or(|m| d.model_id == m))
      })
      .ok_or_else(|| DomainError::Validation("no matching BYOK provider in local lease".to_string()))?;
    let policy = runtime.effective_byok_policy().await?;
    let base_url = policy
      .provider_base_url_override(&selected.provider)
      .map(str::to_string)
      .unwrap_or(selected.definition.endpoint.resolve_base_url(&selected.provider)?);
    let model = effective_model
      .map(str::to_string)
      .or_else(|| {
        selected
          .definition
          .models
          .iter()
          .find(|d| capability.matches(d) && !d.model_id.trim().is_empty())
          .map(|d| d.model_id.clone())
      })
      .ok_or_else(|| DomainError::Validation("BYOK model is required".to_string()))?;
    return Ok(StreamTarget {
      base_url,
      byok_endpoint: Some(selected.definition.endpoint),
      api_key: selected.credential,
      provider: selected.provider,
      model,
      using_byok: true,
      provider_source: "byok_local",
      requires_unlimited_copilot: false,
      prompt_reasoning_effort: None,
    });
  }

  let explicit_server_byok = effective_profile_id.is_some();
  if explicit_server_byok {
    return resolve_server_byok_target(runtime, workspace_id, effective_profile_id, effective_model, capability)
      .await?
      .ok_or_else(|| DomainError::Validation("no matching BYOK profile found".to_string()));
  }

  let explicit_route = route.route_target_id.map(str::trim).filter(|id| !id.is_empty());
  if let Some(id) = explicit_route {
    if id.starts_with("byok:") {
      return Err(DomainError::Validation("no matching BYOK profile found".into()));
    }
    return resolve_official(runtime, workspace_id, user_id, route).await;
  }

  let server_byok_entitled = runtime
    .has_server_byok_execution_entitlement(workspace_id, Some(user_id), chrono::Utc::now())
    .await;
  if server_byok_entitled
    && let Some(server_byok) =
      resolve_server_byok_target(runtime, workspace_id, None, effective_model, capability).await?
  {
    return Ok(server_byok);
  }

  resolve_official(runtime, workspace_id, user_id, route).await
}

async fn resolve_official(
  runtime: &CopilotRuntime,
  workspace_id: &str,
  user_id: &str,
  route: StreamRouteRequest<'_>,
) -> Result<StreamTarget, DomainError> {
  let routing = runtime.hooks.routing.as_ref().ok_or_else(|| {
    if route.route_target_id.is_some() {
      DomainError::Validation("managed_target_unavailable".into())
    } else {
      DomainError::PreconditionFailed("no matching BYOK profile found".into())
    }
  })?;
  routing.resolve(runtime, workspace_id, user_id, route).await
}

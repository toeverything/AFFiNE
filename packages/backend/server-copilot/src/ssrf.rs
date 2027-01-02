use std::{
  collections::BTreeSet,
  net::{IpAddr, SocketAddr},
  time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::net::lookup_host;
use url::Url;

use server_spi::ByokPolicyDto;
use server_types::{DeploymentMode, DomainError};

const DNS_RESOLUTION_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_BYOK_PROVIDERS: [&str; 4] = ["openai", "anthropic", "gemini", "fal"];
pub(super) const MAX_BYOK_ENDPOINT_URL_LEN: usize = 2048;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ByokCustomEndpointMode {
  Unavailable,
  Disabled,
  Enabled,
}

impl ByokCustomEndpointMode {
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Unavailable => "unavailable",
      Self::Disabled => "disabled",
      Self::Enabled => "enabled",
    }
  }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ByokPolicyConfig {
  pub enabled: bool,
  pub allowed_providers: Vec<String>,
  pub allow_custom_endpoint: bool,
  pub allow_private_endpoint: bool,
}

impl Default for ByokPolicyConfig {
  fn default() -> Self {
    Self {
      enabled: true,
      allowed_providers: DEFAULT_BYOK_PROVIDERS.iter().map(|s| (*s).to_string()).collect(),
      allow_custom_endpoint: false,
      allow_private_endpoint: false,
    }
  }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ByokPolicy {
  enabled: bool,
  allowed_providers: BTreeSet<String>,
  custom_endpoint_mode: ByokCustomEndpointMode,
  allow_private_endpoint: bool,
  provider_base_url_overrides: std::collections::BTreeMap<String, String>,
}

impl ByokPolicy {
  pub fn from_deployment(deployment: DeploymentMode, config: &ByokPolicyConfig) -> Self {
    let custom_endpoint_mode = match deployment {
      DeploymentMode::Cloud => ByokCustomEndpointMode::Unavailable,
      DeploymentMode::Selfhosted if config.allow_custom_endpoint => ByokCustomEndpointMode::Enabled,
      DeploymentMode::Selfhosted => ByokCustomEndpointMode::Disabled,
    };
    Self {
      enabled: config.enabled,
      allowed_providers: config.allowed_providers.iter().cloned().collect(),
      custom_endpoint_mode,
      allow_private_endpoint: custom_endpoint_mode == ByokCustomEndpointMode::Enabled && config.allow_private_endpoint,
      provider_base_url_overrides: std::collections::BTreeMap::new(),
    }
  }

  #[doc(hidden)]
  pub fn with_provider_base_url_override(mut self, provider: impl Into<String>, base_url: impl Into<String>) -> Self {
    let base_url = base_url.into();
    let parsed = Url::parse(base_url.trim()).expect("provider base URL override must be a valid URL");
    let is_loopback =
      parsed.scheme() == "http" && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    assert!(
      is_loopback,
      "provider base URL override only permits loopback http://127.0.0.1, http://localhost, or http://[::1]"
    );
    self.provider_base_url_overrides.insert(provider.into(), base_url);
    self
  }

  pub(super) fn provider_base_url_override(&self, provider: &str) -> Option<&str> {
    self.provider_base_url_overrides.get(provider).map(String::as_str)
  }

  pub(super) fn to_config(&self) -> ByokPolicyConfig {
    ByokPolicyConfig {
      enabled: self.enabled,
      allowed_providers: self.allowed_providers.iter().cloned().collect(),
      allow_custom_endpoint: self.custom_endpoint_mode == ByokCustomEndpointMode::Enabled,
      allow_private_endpoint: self.allow_private_endpoint,
    }
  }

  pub(super) fn with_overrides_from(mut self, other: &Self) -> Self {
    self.provider_base_url_overrides = other.provider_base_url_overrides.clone();
    self
  }

  pub fn allow_private_endpoint(&self) -> bool {
    self.allow_private_endpoint
  }

  /// Derives a `SafeFetchPolicy` for an upstream provider request strictly from
  /// `ByokPolicy` (never by inspecting `http://` on the URL).
  pub fn safe_fetch_policy_for_target(
    &self,
    provider: &str,
    base_url: &str,
    using_byok: bool,
  ) -> server_domain::safe_fetch::SafeFetchPolicy {
    let mut policy = server_domain::safe_fetch::SafeFetchPolicy::default();
    if let Some(override_url) = self.provider_base_url_override(provider)
      && let Ok(parsed) = Url::parse(override_url)
    {
      policy.allow_http = true;
      policy.allow_private_origins.push(parsed.origin());
      return policy;
    }
    if using_byok
      && self.allow_private_endpoint
      && let Ok(parsed) = Url::parse(base_url)
    {
      policy.allow_http = parsed.scheme() == "http";
      policy.allow_private_origins.push(parsed.origin());
    }
    policy
  }

  pub fn project(&self) -> ByokPolicyDto {
    ByokPolicyDto {
      enabled: self.enabled,
      allowed_providers: self.allowed_providers.iter().cloned().collect(),
      custom_endpoint_mode: self.custom_endpoint_mode.as_str().to_string(),
      private_endpoint_supported: self.allow_private_endpoint,
    }
  }

  pub fn allowed_providers(&self) -> &BTreeSet<String> {
    &self.allowed_providers
  }

  pub fn allows(&self, provider: &str, endpoint: &ByokEndpoint) -> bool {
    self.enabled
      && self.allowed_providers.contains(provider)
      && match endpoint {
        ByokEndpoint::ProviderDefault => true,
        ByokEndpoint::OpenAiCompatible { .. } => {
          provider == "openai" && self.custom_endpoint_mode == ByokCustomEndpointMode::Enabled
        }
      }
  }

  pub async fn admit_for_save(&self, provider: &str, endpoint: &ByokEndpoint) -> Result<(), DomainError> {
    if !self.allows(provider, endpoint) {
      return Err(DomainError::Forbidden("BYOK target is unavailable".to_string()));
    }
    let ByokEndpoint::OpenAiCompatible { url, .. } = endpoint else {
      return Ok(());
    };
    if self.allow_private_endpoint {
      validate_endpoint_url_syntax(url, true)?;
      return Ok(());
    }
    let _ = validate_and_resolve_endpoint_url(url, false).await?;
    Ok(())
  }

  pub(super) async fn admit_and_resolve(
    &self,
    provider: &str,
    endpoint: &ByokEndpoint,
  ) -> Result<Option<VerifiedEndpoint>, DomainError> {
    if !self.allows(provider, endpoint) {
      return Err(DomainError::Forbidden("BYOK target is unavailable".to_string()));
    }
    let ByokEndpoint::OpenAiCompatible { url, .. } = endpoint else {
      return Ok(None);
    };
    let verified = validate_and_resolve_endpoint_url(url, self.allow_private_endpoint).await?;
    Ok(Some(verified))
  }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ByokEndpoint {
  ProviderDefault,
  OpenAiCompatible {
    url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dialect: Option<String>,
  },
}

impl ByokEndpoint {
  pub fn endpoint_identity(&self) -> &str {
    match self {
      Self::ProviderDefault => "default",
      Self::OpenAiCompatible { url, .. } => url.as_str(),
    }
  }

  pub fn resolve_base_url(&self, provider: &str) -> Result<String, DomainError> {
    match self {
      Self::OpenAiCompatible { url, .. } => Ok(url.clone()),
      Self::ProviderDefault => match provider {
        "openai" => Ok("https://api.openai.com".to_string()),
        "anthropic" => Ok("https://api.anthropic.com".to_string()),
        "gemini" => Ok("https://generativelanguage.googleapis.com".to_string()),
        "fal" => Ok("https://fal.run".to_string()),
        _ => Err(DomainError::Validation(format!(
          "unsupported BYOK provider: {provider}"
        ))),
      },
    }
  }

  pub fn canonicalize(self) -> Result<Self, DomainError> {
    match self {
      Self::ProviderDefault => Ok(Self::ProviderDefault),
      Self::OpenAiCompatible { url, dialect } => {
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_BYOK_ENDPOINT_URL_LEN {
          return Err(DomainError::Validation(
            "openai_compatible endpoint url must be non-empty and at most 2048 characters".to_string(),
          ));
        }
        let parsed = Url::parse(trimmed).map_err(|_| DomainError::Validation("invalid BYOK endpoint".to_string()))?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
          return Err(DomainError::Validation(
            "BYOK endpoint must not embed credentials".to_string(),
          ));
        }
        if !matches!(parsed.scheme(), "http" | "https")
          || parsed.host_str().is_none()
          || parsed.query().is_some()
          || parsed.fragment().is_some()
        {
          return Err(DomainError::Validation("invalid BYOK endpoint".to_string()));
        }
        let normalized = parsed.as_str().trim_end_matches('/').to_string();
        let dialect = match dialect {
          None => Some("chat_completions".to_string()),
          Some(raw) => {
            let trimmed = raw.trim();
            if matches!(trimmed, "responses" | "chat_completions") {
              Some(trimmed.to_string())
            } else {
              return Err(DomainError::Validation("invalid BYOK dialect".to_string()));
            }
          }
        };
        Ok(Self::OpenAiCompatible {
          url: normalized,
          dialect,
        })
      }
    }
  }
}

pub(super) struct VerifiedEndpoint {
  pub host: String,
  pub addrs: Vec<SocketAddr>,
}

pub fn validate_endpoint_url_syntax(endpoint: &str, allow_private: bool) -> Result<(String, u16), DomainError> {
  let parsed = Url::parse(endpoint.trim()).map_err(|_| DomainError::Validation("invalid BYOK endpoint".to_string()))?;
  if !parsed.username().is_empty() || parsed.password().is_some() {
    return Err(DomainError::Validation(
      "BYOK endpoint must not embed credentials".to_string(),
    ));
  }
  match parsed.scheme() {
    "https" => {}
    "http" if allow_private => {}
    _ => {
      return Err(DomainError::Validation("BYOK endpoint must use https".to_string()));
    }
  }

  if parsed.query().is_some() || parsed.fragment().is_some() {
    return Err(DomainError::Validation("invalid BYOK endpoint".to_string()));
  }
  let Some(raw_host) = parsed.host_str() else {
    return Err(DomainError::Validation("invalid BYOK endpoint".to_string()));
  };
  let host = raw_host
    .trim_matches(|c| c == '[' || c == ']')
    .trim_end_matches('.')
    .to_ascii_lowercase();
  if host.is_empty() {
    return Err(DomainError::Validation("invalid BYOK endpoint".to_string()));
  }
  if !allow_private
    && (host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal"))
  {
    return Err(DomainError::Forbidden(
      "private BYOK endpoints are disabled".to_string(),
    ));
  }
  Ok((host, parsed.port_or_known_default().unwrap_or(443)))
}

pub(super) async fn validate_and_resolve_endpoint_url(
  endpoint: &str,
  allow_private: bool,
) -> Result<VerifiedEndpoint, DomainError> {
  let (host, port) = validate_endpoint_url_syntax(endpoint, allow_private)?;
  let addrs: Vec<SocketAddr> = tokio::time::timeout(DNS_RESOLUTION_TIMEOUT, lookup_host((host.as_str(), port)))
    .await
    .map_err(|_| DomainError::Validation("BYOK endpoint DNS resolution timed out".to_string()))?
    .map_err(|_| DomainError::Validation("BYOK endpoint DNS resolution failed".to_string()))?
    .collect();
  if addrs.is_empty() {
    return Err(DomainError::Validation(
      "BYOK endpoint DNS resolution failed".to_string(),
    ));
  }
  if !allow_private && addrs.iter().any(|addr| !is_public(addr.ip())) {
    return Err(DomainError::Forbidden(
      "private BYOK endpoints are disabled".to_string(),
    ));
  }

  Ok(VerifiedEndpoint { host, addrs })
}

pub fn is_public(address: IpAddr) -> bool {
  !server_domain::safe_fetch::is_blocked_ip(address)
}

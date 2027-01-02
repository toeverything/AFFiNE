use std::fmt;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use server_db::WorkloadTier;
use sha2::Sha256;
use sqlx::Row;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
  ByokEndpoint, CopilotRuntime, assert_workspace_ai_access, decrypt_secret, encrypt_secret, local_aad, token_hash,
  validate_byok_profile,
};
use server_types::DomainError;

const LOCAL_LEASE_PURPOSE: &str = "copilot_byok_local_lease";
const LOCAL_LEASE_ACTIVE_PURPOSE: &str = "copilot_byok_local_lease:active";
const LOCAL_LEASE_TTL_MS: f64 = 10.0 * 60.0 * 1000.0;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ByokCapability {
  #[serde(default)]
  pub input: Vec<String>,
  #[serde(default)]
  pub output: Vec<String>,
  #[serde(default)]
  pub features: Vec<String>,
  #[serde(default)]
  pub attachment_kinds: Vec<String>,
  #[serde(default)]
  pub attachment_sources: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ByokModelDeclaration {
  pub model_id: String,
  #[serde(default = "default_true")]
  pub enabled: bool,
  #[serde(default)]
  pub capabilities: Vec<ByokCapability>,
}

impl ByokModelDeclaration {
  pub fn supports_text_chat(&self) -> bool {
    self.enabled
      && self
        .capabilities
        .iter()
        .any(|c| c.input.iter().any(|i| i == "text") && c.output.iter().any(|o| o == "text"))
  }

  pub fn supports_image_generation(&self) -> bool {
    self.enabled && self.capabilities.iter().any(|c| c.output.iter().any(|o| o == "image"))
  }

  pub fn supports_audio(&self) -> bool {
    self.enabled && self.capabilities.iter().any(|c| c.input.iter().any(|i| i == "audio"))
  }

  pub fn supports_embedding(&self) -> bool {
    self.enabled
      && self
        .capabilities
        .iter()
        .any(|c| c.output.iter().any(|o| o == "embedding") || c.features.iter().any(|f| f == "embedding"))
  }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ByokProfileDefinition {
  pub endpoint: ByokEndpoint,
  #[serde(default)]
  pub models: Vec<ByokModelDeclaration>,
}

impl ByokProfileDefinition {
  pub fn endpoint_identity(&self) -> &str {
    self.endpoint.endpoint_identity()
  }

  pub fn default_model_id(&self) -> Option<&str> {
    self
      .models
      .iter()
      .find(|m| m.supports_text_chat() && !m.model_id.trim().is_empty())
      .map(|m| m.model_id.as_str())
  }
}

fn default_true() -> bool {
  true
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ByokLocalLeaseProviderInput {
  pub provider: String,
  pub name: String,
  #[serde(default)]
  pub description: Option<String>,
  pub credential: String,
  pub definition: ByokProfileDefinition,
  #[serde(default = "default_true")]
  pub enabled: bool,
}

impl fmt::Debug for ByokLocalLeaseProviderInput {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("ByokLocalLeaseProviderInput")
      .field("provider", &self.provider)
      .field("name", &self.name)
      .field("description", &self.description)
      .field("credential", &"[REDACTED]")
      .field("definition", &self.definition)
      .field("enabled", &self.enabled)
      .finish()
  }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateByokLocalLeaseInput {
  pub workspace_id: String,
  pub user_id: String,
  pub providers: Vec<ByokLocalLeaseProviderInput>,
}

impl fmt::Debug for CreateByokLocalLeaseInput {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("CreateByokLocalLeaseInput")
      .field("workspace_id", &self.workspace_id)
      .field("user_id", &self.user_id)
      .field("providers", &self.providers)
      .finish()
  }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ByokLocalLease {
  pub lease_id: String,
  pub expires_at_ms: i64,
}

#[derive(Clone)]
pub struct ResolvedByokProvider {
  pub provider: String,
  pub name: String,
  pub definition: ByokProfileDefinition,
  pub credential: Zeroizing<String>,
}

impl fmt::Debug for ResolvedByokProvider {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("ResolvedByokProvider")
      .field("provider", &self.provider)
      .field("name", &self.name)
      .field("definition", &self.definition)
      .field("credential", &"[REDACTED]")
      .finish()
  }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalLeasePayload {
  workspace_id: String,
  user_id: String,
  providers: Vec<LocalLeaseProvider>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalLeaseProvider {
  provider: String,
  name: String,
  description: Option<String>,
  encrypted_credential: String,
  definition: ByokProfileDefinition,
  enabled: bool,
}

impl CopilotRuntime {
  pub async fn create_byok_local_lease(
    &self,
    input: CreateByokLocalLeaseInput,
    now: DateTime<Utc>,
  ) -> Result<ByokLocalLease, DomainError> {
    if input.workspace_id.trim().is_empty() || input.user_id.trim().is_empty() {
      return Err(DomainError::Validation(
        "workspace_id and user_id must not be empty".to_string(),
      ));
    }
    if input.providers.is_empty() {
      return Err(DomainError::Validation("providers is required".to_string()));
    }
    if input.providers.len() > 16 {
      return Err(DomainError::Validation(
        "too many BYOK local lease providers".to_string(),
      ));
    }

    // 1. Validate shape and effective ByokPolicy BEFORE any DB lock or DNS call
    let byok_policy = self.effective_byok_policy().await?;
    let mut normalized = Vec::with_capacity(input.providers.len());
    for item in input.providers {
      if item.provider.trim().is_empty() || item.name.trim().is_empty() || item.credential.trim().is_empty() {
        return Err(DomainError::Validation(
          "BYOK provider fields and credential must not be empty".to_string(),
        ));
      }
      super::byok_profiles::validate_byok_text_bounds(
        Some(&item.name),
        item.description.as_deref(),
        Some(&item.credential),
      )?;
      let endpoint = item.definition.endpoint.canonicalize()?;
      let mut definition = ByokProfileDefinition {
        endpoint,
        models: item.definition.models,
      };
      validate_byok_profile(&item.provider, &mut definition)?;
      if !byok_policy.allows(&item.provider, &definition.endpoint) {
        return Err(DomainError::Forbidden("BYOK target is unavailable".to_string()));
      }
      normalized.push((
        item.provider,
        item.name,
        item.description,
        item.credential,
        definition,
        item.enabled,
      ));
    }

    // 2. Verify workspace membership, AI enablement, and BYOK local entitlement BEFORE DNS resolution
    {
      let mut check_tx = self
        .db()?
        .begin_tiered(WorkloadTier::InteractiveRead)
        .await
        .map_err(|err| DomainError::Internal(format!("begin BYOK auth check: {err}")))?;
      assert_workspace_ai_access(check_tx.tx_mut(), &input.workspace_id, &input.user_id).await?;
      check_tx
        .commit()
        .await
        .map_err(|err| DomainError::Internal(format!("commit BYOK auth check: {err}")))?;
      let (_, local_entitled) = self
        .evaluate_byok_entitlements(&input.workspace_id, Some(&input.user_id), now)
        .await?;
      if !local_entitled {
        return Err(DomainError::Forbidden(
          "workspace license does not include copilot BYOK entitlement".to_string(),
        ));
      }
    }

    // 3. Perform DNS/SSRF admission for custom endpoints outside any DB transaction
    // When private endpoints are allowed, syntax/policy validation suffices without live DNS.
    if !byok_policy.allow_private_endpoint() {
      for (provider, _, _, _, definition, _) in &normalized {
        let _ = byok_policy.admit_and_resolve(provider, &definition.endpoint).await?;
      }
    }

    // 4. Encrypt credentials with v0.27.5-compatible HKDF, byok:v1: envelope, and \0-delimited AAD
    let lease_id = Uuid::new_v4().to_string();
    let cipher = self.byok_cipher()?;
    let mut fp = <Hmac<Sha256> as Mac>::new_from_slice(self.root_secret())
      .map_err(|_| DomainError::Internal("credential fingerprint init failed".to_string()))?;
    fp.update(input.workspace_id.as_bytes());
    fp.update(&[0]);
    fp.update(input.user_id.as_bytes());

    let mut stored_providers = Vec::with_capacity(normalized.len());
    for (index, (provider, name, description, credential, definition, enabled)) in normalized.into_iter().enumerate() {
      let def_bytes = serde_json::to_vec(&definition)
        .map_err(|err| DomainError::Internal(format!("serialize BYOK definition: {err}")))?;
      fp.update(&[0]);
      fp.update(provider.as_bytes());
      fp.update(&[0]);
      fp.update(credential.as_bytes());
      fp.update(&[0]);
      fp.update(&def_bytes);

      let aad = local_aad(
        &input.workspace_id,
        &input.user_id,
        &lease_id,
        index,
        &provider,
        definition.endpoint_identity(),
      );
      let encrypted_credential = encrypt_secret(&cipher, credential.as_bytes(), &aad)?;
      stored_providers.push(LocalLeaseProvider {
        provider,
        name,
        description,
        encrypted_credential,
        definition,
        enabled,
      });
    }

    let active_key = hex::encode(fp.finalize().into_bytes());
    let active_hash = token_hash(&active_key);
    let payload = serde_json::to_value(LocalLeasePayload {
      workspace_id: input.workspace_id.clone(),
      user_id: input.user_id.clone(),
      providers: stored_providers,
    })
    .map_err(|err| DomainError::Internal(format!("encode BYOK lease payload: {err}")))?;

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin BYOK lease transaction: {err}")))?;
    let user_lock_key = format!("{LOCAL_LEASE_PURPOSE}:{}", input.user_id);
    let mut lock_keys = [active_key.as_str(), user_lock_key.as_str()];
    lock_keys.sort_unstable();
    for (idx, key) in lock_keys.iter().enumerate() {
      if idx > 0 && lock_keys[idx - 1] == *key {
        continue;
      }
      sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(*key)
        .execute(&mut **tiered.tx_mut())
        .await
        .map_err(|err| DomainError::Internal(format!("lock BYOK local lease: {err}")))?;
    }

    if let Some(existing_lease_id) = sqlx::query_scalar::<_, String>(
      "SELECT payload->>'leaseId' FROM runtime_states \
       WHERE purpose = $1 AND token_hash = $2 AND consumed_at IS NULL AND expires_at > clock_timestamp() FOR UPDATE",
    )
    .bind(LOCAL_LEASE_ACTIVE_PURPOSE)
    .bind(&active_hash)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("read active BYOK lease: {err}")))?
      && let Some(expires_at_ms) = sqlx::query_scalar::<_, i64>(
        "SELECT (EXTRACT(EPOCH FROM expires_at) * 1000)::BIGINT FROM runtime_states \
         WHERE purpose = $1 AND token_hash = $2 AND consumed_at IS NULL AND expires_at > clock_timestamp() FOR UPDATE",
      )
      .bind(LOCAL_LEASE_PURPOSE)
      .bind(token_hash(&existing_lease_id))
      .fetch_optional(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("read active BYOK lease expiry: {err}")))?
    {
      tiered
        .commit()
        .await
        .map_err(|err| DomainError::Internal(format!("commit BYOK lease reuse: {err}")))?;
      return Ok(ByokLocalLease {
        lease_id: existing_lease_id,
        expires_at_ms,
      });
    }

    sqlx::query("DELETE FROM runtime_states WHERE purpose = $1 AND token_hash = $2")
      .bind(LOCAL_LEASE_ACTIVE_PURPOSE)
      .bind(&active_hash)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("clear stale BYOK lease pointer: {err}")))?;

    let active_lease_count: i64 = sqlx::query_scalar(
      "SELECT COUNT(*)::bigint FROM runtime_states \
       WHERE purpose = $1 AND payload->>'userId' = $2 AND consumed_at IS NULL AND expires_at > clock_timestamp()",
    )
    .bind(LOCAL_LEASE_PURPOSE)
    .bind(&input.user_id)
    .fetch_one(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("count active BYOK local leases: {err}")))?;
    if active_lease_count >= 32 {
      return Err(DomainError::RateLimited(
        "too many active BYOK local leases".to_string(),
      ));
    }

    let expires_at_ms = sqlx::query_scalar::<_, i64>(
      "INSERT INTO runtime_states (purpose, token_hash, lookup_key, payload, expires_at) \
       VALUES ($1, $2, $3, $4, clock_timestamp() + ($5 * INTERVAL '1 millisecond')) \
       RETURNING (EXTRACT(EPOCH FROM expires_at) * 1000)::BIGINT",
    )
    .bind(LOCAL_LEASE_PURPOSE)
    .bind(token_hash(&lease_id))
    .bind(&active_key)
    .bind(payload)
    .bind(LOCAL_LEASE_TTL_MS)
    .fetch_one(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("insert BYOK local lease: {err}")))?;

    sqlx::query(
      "INSERT INTO runtime_states (purpose, token_hash, lookup_key, payload, expires_at) \
       VALUES ($1, $2, $3, jsonb_build_object('leaseId', $4::text), clock_timestamp() + ($5 * INTERVAL '1 millisecond'))",
    )
    .bind(LOCAL_LEASE_ACTIVE_PURPOSE)
    .bind(&active_hash)
    .bind(&active_key)
    .bind(&lease_id)
    .bind(LOCAL_LEASE_TTL_MS)
    .execute(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("insert BYOK lease pointer: {err}")))?;

    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit BYOK local lease: {err}")))?;
    Ok(ByokLocalLease {
      lease_id,
      expires_at_ms,
    })
  }

  pub async fn resolve_byok_local_lease(
    &self,
    workspace_id: &str,
    user_id: &str,
    lease_id: &str,
  ) -> Result<Vec<ResolvedByokProvider>, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin read BYOK local lease: {err}")))?;
    let row = sqlx::query(
      "SELECT payload FROM runtime_states \
       WHERE purpose = $1 AND token_hash = $2 AND consumed_at IS NULL AND expires_at > clock_timestamp()",
    )
    .bind(LOCAL_LEASE_PURPOSE)
    .bind(token_hash(lease_id))
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("read BYOK local lease: {err}")))?
    .ok_or_else(|| DomainError::Unauthorized("BYOK local lease expired or not found".to_string()))?;
    let byok_policy = self.effective_byok_policy_in_tx(tiered.tx_mut()).await?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit read BYOK local lease: {err}")))?;

    let payload: LocalLeasePayload = serde_json::from_value(row.get("payload"))
      .map_err(|_| DomainError::Internal("invalid BYOK lease payload".to_string()))?;
    if payload.workspace_id != workspace_id || payload.user_id != user_id {
      return Err(DomainError::Forbidden(
        "BYOK local lease does not belong to this workspace or user".to_string(),
      ));
    }

    let cipher = self.byok_cipher()?;
    let mut resolved = Vec::new();
    for (index, item) in payload.providers.into_iter().enumerate() {
      let aad = local_aad(
        workspace_id,
        user_id,
        lease_id,
        index,
        &item.provider,
        item.definition.endpoint_identity(),
      );
      let plaintext = decrypt_secret(&cipher, &item.encrypted_credential, &aad)?;
      if !item.enabled || !byok_policy.allows(&item.provider, &item.definition.endpoint) {
        continue;
      }
      let credential = String::from_utf8(plaintext)
        .map_err(|_| DomainError::Internal("invalid UTF-8 in BYOK credential".to_string()))?;
      resolved.push(ResolvedByokProvider {
        provider: item.provider,
        name: item.name,
        definition: item.definition,
        credential: Zeroizing::new(credential),
      });
    }
    Ok(resolved)
  }
}

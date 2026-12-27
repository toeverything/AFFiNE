//! Dynamic `copilot.byok` policy resolution from `app_configs` (both the parent
//! `copilot.byok` JSON object and individual leaf keys).

use server_db::WorkloadTier;
use sqlx::{Postgres, Transaction};

use super::{ByokPolicy, ByokPolicyConfig, CopilotRuntime};
use server_types::DomainError;

const BYOK_APP_CONFIG_IDS: [&str; 5] = [
  "copilot.byok",
  "copilot.byok.enabled",
  "copilot.byok.allowedProviders",
  "copilot.byok.allowCustomEndpoint",
  "copilot.byok.allowPrivateEndpoint",
];

fn apply_byok_config_row(cfg: &mut ByokPolicyConfig, id: &str, value: &serde_json::Value) {
  match id {
    "copilot.byok" => {
      if let Some(obj) = value.as_object() {
        if let Some(enabled) = obj.get("enabled").and_then(serde_json::Value::as_bool) {
          cfg.enabled = enabled;
        }
        if let Some(providers) = obj.get("allowedProviders").and_then(serde_json::Value::as_array) {
          cfg.allowed_providers = providers
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect();
        }
        if let Some(allow_custom) = obj.get("allowCustomEndpoint").and_then(serde_json::Value::as_bool) {
          cfg.allow_custom_endpoint = allow_custom;
        }
        if let Some(allow_private) = obj.get("allowPrivateEndpoint").and_then(serde_json::Value::as_bool) {
          cfg.allow_private_endpoint = allow_private;
        }
      }
    }
    "copilot.byok.enabled" => {
      if let Some(enabled) = value.as_bool() {
        cfg.enabled = enabled;
      }
    }
    "copilot.byok.allowedProviders" => {
      if let Some(providers) = value.as_array() {
        cfg.allowed_providers = providers
          .iter()
          .filter_map(serde_json::Value::as_str)
          .map(str::to_owned)
          .collect();
      }
    }
    "copilot.byok.allowCustomEndpoint" => {
      if let Some(allow_custom) = value.as_bool() {
        cfg.allow_custom_endpoint = allow_custom;
      }
    }
    "copilot.byok.allowPrivateEndpoint" => {
      if let Some(allow_private) = value.as_bool() {
        cfg.allow_private_endpoint = allow_private;
      }
    }
    _ => {}
  }
}

impl CopilotRuntime {
  pub(super) async fn effective_byok_policy_in_tx(
    &self,
    tx: &mut Transaction<'_, Postgres>,
  ) -> Result<ByokPolicy, DomainError> {
    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
      "SELECT id, value FROM app_configs \
       WHERE id = ANY($1::text[]) \
       ORDER BY updated_at ASC, id ASC",
    )
    .bind(&BYOK_APP_CONFIG_IDS[..])
    .fetch_all(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("load dynamic copilot.byok config: {err}")))?;

    let mut cfg = self.base_byok_policy_cfg().clone();
    for (id, value) in &rows {
      apply_byok_config_row(&mut cfg, id, value);
    }
    Ok(ByokPolicy::from_deployment(self.deployment(), &cfg).with_overrides_from(self.byok_policy()))
  }

  pub(super) async fn effective_byok_policy(&self) -> Result<ByokPolicy, DomainError> {
    let Ok(db) = self.db() else {
      return Ok(self.byok_policy().clone());
    };
    let mut tiered = db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin load dynamic copilot.byok config: {err}")))?;
    let policy = self.effective_byok_policy_in_tx(tiered.tx_mut()).await?;
    let _ = tiered.rollback().await;
    Ok(policy)
  }
}

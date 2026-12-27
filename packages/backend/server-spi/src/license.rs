//! Workspace and instance license SPI of the self-hosted commercial edition.

use chrono::{DateTime, Utc};
use server_types::DomainError;

/// Delivery and activation mode of an active self-hosted license.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum LicenseActivationMode {
  #[default]
  Online,
  Offline,
  Embedded,
}

/// Scope of an active self-hosted license.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum LicenseScopeKind {
  #[default]
  Workspace,
  Instance,
}

/// License installed on a workspace or across the whole instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstalledLicenseView {
  pub key: String,
  pub workspace_id: String,
  pub quantity: i32,
  pub recurring: String,
  pub variant: Option<String>,
  pub installed_at: DateTime<Utc>,
  pub validated_at: DateTime<Utc>,
  pub expired_at: Option<DateTime<Utc>>,
  pub activation_mode: LicenseActivationMode,
  pub scope_kind: LicenseScopeKind,
  pub organization: Option<String>,
  pub read_only: bool,
}

/// Content of a license file before installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LicensePreviewView {
  pub id: String,
  pub workspace_id: String,
  pub plan: String,
  pub recurring: String,
  pub quantity: i32,
  pub issued_at: DateTime<Utc>,
  pub expires_at: DateTime<Utc>,
  pub end_at: DateTime<Utc>,
  pub entity: String,
  pub issuer: String,
  pub valid: bool,
}

#[async_trait::async_trait]
pub trait LicenseSpi: Send + Sync + 'static {
  async fn get_license(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
  ) -> Result<Option<InstalledLicenseView>, DomainError>;

  async fn get_instance_license(&self, _actor_user_id: &str) -> Result<Option<InstalledLicenseView>, DomainError> {
    Ok(None)
  }

  /// Returns the currently active signed license payload (plain `v2` envelope
  /// JSON or base64-encoded legacy `v0` payload) without any secret
  /// `validateKey`, so official Pro clients can verify seat entitlement
  /// offline. Community editions return `Ok(None)`.
  async fn get_selfhost_license_proof(
    &self,
    _actor_user_id: &str,
    _workspace_id: Option<&str>,
  ) -> Result<Option<String>, DomainError> {
    Ok(None)
  }

  /// Returns `true` when this self-hosted instance is currently operating in
  /// an air-gapped offline or embedded license mode (checked authoritatively
  /// against shared database state when not statically configured; fail-closed
  /// on read error).
  async fn is_airgapped(&self) -> bool {
    false
  }

  async fn activate_license(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    license_key: &str,
  ) -> Result<InstalledLicenseView, DomainError>;

  async fn install_license(
    &self,
    actor_user_id: &str,
    workspace_id: &str,
    payload: &[u8],
  ) -> Result<InstalledLicenseView, DomainError>;

  async fn deactivate_license(&self, actor_user_id: &str, workspace_id: &str) -> Result<bool, DomainError>;

  async fn preview_license(&self, payload: &[u8]) -> Result<LicensePreviewView, DomainError>;

  async fn create_customer_portal(&self, actor_user_id: &str, workspace_id: &str) -> Result<String, DomainError>;
}

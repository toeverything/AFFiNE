//! Workspace license SPI of the self-hosted commercial edition.

use chrono::{DateTime, Utc};
use server_types::DomainError;

/// License installed on one workspace.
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

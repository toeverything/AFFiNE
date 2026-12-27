//! Self-hosted workspace license GraphQL types and resolvers.

use std::io::Read as _;
use std::sync::Arc;

use async_graphql::{Context, Enum, Result, SimpleObject, Upload};
use chrono::{DateTime, Utc};
use server_spi::license::{
  InstalledLicenseView, LicenseActivationMode as SpiLicenseActivationMode, LicensePreviewView,
  LicenseScopeKind as SpiLicenseScopeKind,
};
use server_spi::{LicenseSpi, pro_edition_required};
use server_types::{DeploymentMode, DomainError};

use super::{require_admin_user, require_authenticated_user};
use crate::AppState;
use crate::legacy_compat::errors::domain_error_to_graphql;

const MAX_LICENSE_FILE_BYTES: usize = 256 * 1024;

#[derive(Enum, Clone, Copy, Debug, Eq, PartialEq)]
#[graphql(name = "SubscriptionPlan")]
pub enum SubscriptionPlan {
  #[graphql(name = "AI")]
  Ai,
  #[graphql(name = "Enterprise")]
  Enterprise,
  #[graphql(name = "Free")]
  Free,
  #[graphql(name = "Pro")]
  Pro,
  #[graphql(name = "SelfHosted")]
  SelfHosted,
  #[graphql(name = "SelfHostedTeam")]
  SelfHostedTeam,
  #[graphql(name = "Team")]
  Team,
}

impl SubscriptionPlan {
  pub(crate) fn parse(s: &str) -> Self {
    match s.to_ascii_lowercase().as_str() {
      "enterprise" => Self::Enterprise,
      "selfhostedteam" | "selfhost_team" => Self::SelfHostedTeam,
      "team" => Self::Team,
      "pro" => Self::Pro,
      "ai" => Self::Ai,
      "free" => Self::Free,
      _ => Self::SelfHosted,
    }
  }

  pub(crate) fn as_str(self) -> &'static str {
    match self {
      Self::Free => "free",
      Self::Pro => "pro",
      Self::Ai => "ai",
      Self::Team => "team",
      Self::Enterprise => "enterprise",
      Self::SelfHosted => "selfhosted",
      Self::SelfHostedTeam => "selfhostedteam",
    }
  }
}

#[derive(Enum, Clone, Copy, Debug, Eq, PartialEq)]
#[graphql(name = "SubscriptionRecurring")]
pub enum SubscriptionRecurring {
  #[graphql(name = "Lifetime")]
  Lifetime,
  #[graphql(name = "Monthly")]
  Monthly,
  #[graphql(name = "Yearly")]
  Yearly,
}

impl SubscriptionRecurring {
  pub(crate) fn parse(s: &str) -> Self {
    if s.eq_ignore_ascii_case("monthly") {
      Self::Monthly
    } else if s.eq_ignore_ascii_case("yearly") {
      Self::Yearly
    } else {
      Self::Lifetime
    }
  }

  pub(crate) fn as_str(self) -> &'static str {
    match self {
      Self::Monthly => "monthly",
      Self::Yearly => "yearly",
      Self::Lifetime => "lifetime",
    }
  }
}

#[derive(Enum, Clone, Copy, Debug, Eq, PartialEq)]
#[graphql(name = "SubscriptionVariant")]
pub enum SubscriptionVariant {
  #[graphql(name = "Onetime")]
  Onetime,
}

impl SubscriptionVariant {
  pub(crate) fn parse(s: &str) -> Option<Self> {
    if s.eq_ignore_ascii_case("onetime") {
      Some(Self::Onetime)
    } else {
      None
    }
  }

  pub(crate) fn as_str(self) -> &'static str {
    match self {
      Self::Onetime => "onetime",
    }
  }
}

#[derive(Enum, Clone, Copy, Debug, Eq, PartialEq)]
#[graphql(name = "LicenseActivationMode")]
pub enum LicenseActivationMode {
  #[graphql(name = "Online")]
  Online,
  #[graphql(name = "Offline")]
  Offline,
  #[graphql(name = "Embedded")]
  Embedded,
}

impl From<SpiLicenseActivationMode> for LicenseActivationMode {
  fn from(mode: SpiLicenseActivationMode) -> Self {
    match mode {
      SpiLicenseActivationMode::Online => Self::Online,
      SpiLicenseActivationMode::Offline => Self::Offline,
      SpiLicenseActivationMode::Embedded => Self::Embedded,
    }
  }
}

#[derive(Enum, Clone, Copy, Debug, Eq, PartialEq)]
#[graphql(name = "LicenseScopeKind")]
pub enum LicenseScopeKind {
  #[graphql(name = "Workspace")]
  Workspace,
  #[graphql(name = "Instance")]
  Instance,
}

impl From<SpiLicenseScopeKind> for LicenseScopeKind {
  fn from(scope: SpiLicenseScopeKind) -> Self {
    match scope {
      SpiLicenseScopeKind::Workspace => Self::Workspace,
      SpiLicenseScopeKind::Instance => Self::Instance,
    }
  }
}

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "License")]
pub struct License {
  pub quantity: i32,
  pub recurring: SubscriptionRecurring,
  pub variant: Option<SubscriptionVariant>,
  pub installed_at: DateTime<Utc>,
  pub validated_at: DateTime<Utc>,
  pub expired_at: Option<DateTime<Utc>>,
  pub activation_mode: LicenseActivationMode,
  pub scope: LicenseScopeKind,
  pub organization: Option<String>,
  pub read_only: bool,
}

impl From<InstalledLicenseView> for License {
  fn from(v: InstalledLicenseView) -> Self {
    Self {
      quantity: v.quantity,
      recurring: SubscriptionRecurring::parse(&v.recurring),
      variant: v
        .variant
        .as_deref()
        .filter(|s| s.eq_ignore_ascii_case("onetime"))
        .map(|_| SubscriptionVariant::Onetime),
      installed_at: v.installed_at,
      validated_at: v.validated_at,
      expired_at: v.expired_at,
      activation_mode: v.activation_mode.into(),
      scope: v.scope_kind.into(),
      organization: v.organization,
      read_only: v.read_only,
    }
  }
}

#[derive(SimpleObject, Clone, Debug, Eq, PartialEq)]
#[graphql(name = "AdminLicensePreview")]
pub struct AdminLicensePreview {
  pub id: String,
  pub workspace_id: String,
  pub plan: SubscriptionPlan,
  pub recurring: SubscriptionRecurring,
  pub quantity: i32,
  pub issued_at: DateTime<Utc>,
  pub expires_at: DateTime<Utc>,
  pub end_at: DateTime<Utc>,
  pub entity: String,
  pub issuer: String,
  pub valid: bool,
}

impl From<LicensePreviewView> for AdminLicensePreview {
  fn from(v: LicensePreviewView) -> Self {
    Self {
      id: v.id,
      workspace_id: v.workspace_id,
      plan: SubscriptionPlan::parse(&v.plan),
      recurring: SubscriptionRecurring::parse(&v.recurring),
      quantity: v.quantity,
      issued_at: v.issued_at,
      expires_at: v.expires_at,
      end_at: v.end_at,
      entity: v.entity,
      issuer: v.issuer,
      valid: v.valid,
    }
  }
}

fn require_selfhosted(state: &AppState) -> Result<()> {
  if state.config.load().deployment_mode != DeploymentMode::Selfhosted {
    return Err(domain_error_to_graphql(&DomainError::Forbidden(
      "License management is only available in self-hosted mode".into(),
    )));
  }
  Ok(())
}

fn require_license_spi(state: &AppState) -> Result<Arc<dyn LicenseSpi>> {
  state
    .extension
    .license_spi()
    .ok_or_else(|| domain_error_to_graphql(&pro_edition_required()))
}

fn read_license_upload(ctx: &Context<'_>, license: Upload) -> Result<Vec<u8>> {
  let mut val = license
    .value(ctx)
    .map_err(|e| domain_error_to_graphql(&DomainError::Validation(format!("invalid license upload: {e}"))))?;
  let mut bytes = Vec::new();
  val
    .content
    .by_ref()
    .take((MAX_LICENSE_FILE_BYTES + 1) as u64)
    .read_to_end(&mut bytes)
    .map_err(|e| domain_error_to_graphql(&DomainError::Validation(format!("failed to read license: {e}"))))?;
  if bytes.is_empty() || bytes.len() > MAX_LICENSE_FILE_BYTES {
    return Err(domain_error_to_graphql(&DomainError::Validation(
      "invalid_license".into(),
    )));
  }
  Ok(bytes)
}

/// Returns `null` when the edition does not manage licenses.
pub(crate) async fn resolve_workspace_license(ctx: &Context<'_>, workspace_id: &str) -> Result<Option<License>> {
  let user = require_authenticated_user(ctx).await?;
  let state = ctx.data_unchecked::<Arc<AppState>>();
  require_selfhosted(state)?;
  let Some(licenses) = state.extension.license_spi() else {
    return Ok(None);
  };
  let license = licenses
    .get_license(&user.id, workspace_id)
    .await
    .map_err(|e| domain_error_to_graphql(&e))?;
  Ok(license.map(Into::into))
}

#[derive(Default)]
pub struct LicenseQuery;

#[async_graphql::Object]
impl LicenseQuery {
  async fn instance_license(&self, ctx: &Context<'_>) -> Result<Option<License>> {
    let user = require_authenticated_user(ctx).await?;
    let state = ctx.data_unchecked::<Arc<AppState>>();
    require_selfhosted(state)?;
    let Some(licenses) = state.extension.license_spi() else {
      return Ok(None);
    };
    let license = licenses
      .get_instance_license(&user.id)
      .await
      .map_err(|e| domain_error_to_graphql(&e))?;
    Ok(license.map(Into::into))
  }

  async fn selfhost_license_proof(&self, ctx: &Context<'_>, workspace_id: Option<String>) -> Result<Option<String>> {
    let user = require_authenticated_user(ctx).await?;
    let state = ctx.data_unchecked::<Arc<AppState>>();
    require_selfhosted(state)?;
    let Some(licenses) = state.extension.license_spi() else {
      return Ok(None);
    };
    licenses
      .get_selfhost_license_proof(&user.id, workspace_id.as_deref())
      .await
      .map_err(|e| domain_error_to_graphql(&e))
  }
}

#[derive(Default)]
pub struct LicenseMutation;

#[async_graphql::Object]
impl LicenseMutation {
  async fn activate_license(&self, ctx: &Context<'_>, workspace_id: String, license: String) -> Result<License> {
    let user = require_authenticated_user(ctx).await?;
    let state = ctx.data_unchecked::<Arc<AppState>>();
    require_selfhosted(state)?;
    let installed = require_license_spi(state)?
      .activate_license(&user.id, &workspace_id, &license)
      .await
      .map_err(|e| domain_error_to_graphql(&e))?;
    Ok(installed.into())
  }

  async fn deactivate_license(&self, ctx: &Context<'_>, workspace_id: String) -> Result<bool> {
    let user = require_authenticated_user(ctx).await?;
    let state = ctx.data_unchecked::<Arc<AppState>>();
    require_selfhosted(state)?;
    require_license_spi(state)?
      .deactivate_license(&user.id, &workspace_id)
      .await
      .map_err(|e| domain_error_to_graphql(&e))
  }

  async fn install_license(&self, ctx: &Context<'_>, workspace_id: String, license: Upload) -> Result<License> {
    let user = require_authenticated_user(ctx).await?;
    let state = ctx.data_unchecked::<Arc<AppState>>();
    require_selfhosted(state)?;
    let licenses = require_license_spi(state)?;
    let bytes = read_license_upload(ctx, license)?;
    let installed = licenses
      .install_license(&user.id, &workspace_id, &bytes)
      .await
      .map_err(|e| domain_error_to_graphql(&e))?;
    Ok(installed.into())
  }

  async fn preview_license(&self, ctx: &Context<'_>, license: Upload) -> Result<AdminLicensePreview> {
    require_admin_user(ctx).await?;
    let state = ctx.data_unchecked::<Arc<AppState>>();
    let licenses = require_license_spi(state)?;
    let bytes = read_license_upload(ctx, license)?;
    let preview = licenses
      .preview_license(&bytes)
      .await
      .map_err(|e| domain_error_to_graphql(&e))?;
    Ok(preview.into())
  }

  async fn create_selfhost_workspace_customer_portal(&self, ctx: &Context<'_>, workspace_id: String) -> Result<String> {
    let user = require_authenticated_user(ctx).await?;
    let state = ctx.data_unchecked::<Arc<AppState>>();
    require_selfhosted(state)?;
    require_license_spi(state)?
      .create_customer_portal(&user.id, &workspace_id)
      .await
      .map_err(|e| domain_error_to_graphql(&e))
  }
}
